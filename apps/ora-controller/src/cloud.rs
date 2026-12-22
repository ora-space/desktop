//! Cloud RPC adapter of [`CoordinationStore`]: every durable operation is one call on the Cloud
//! internal control contract, committed by Cloud in PostgreSQL. The adapter holds no authoritative
//! state. Its channel and lease epoch are runtime state a replacement instance rebuilds from Cloud,
//! and it never opens a local database or takes a file lease.
mod agents;
mod claim;
mod coordinate;
mod deliveries;
mod fault;
mod fleet;
mod force_stop;
mod lease;
mod mapping;
mod operations;
mod plugins;
mod reports;
mod runtime_control;
mod signals;
mod store;
mod substrate;

use crate::*;
use fault::Verdict;
use fleet::SandboxDeployment;
use ora_controller_proto::v1::{
    self as proto, control_signal_service_client::ControlSignalServiceClient,
    controller_lease_service_client::ControllerLeaseServiceClient,
    execution_service_client::ExecutionServiceClient,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use tonic::{
    metadata::{AsciiMetadataValue, MetadataValue},
    transport::Channel,
};

/// The metadata key carrying `controller_id`; the contract names no other identity for Controllers.
const HOLDER_METADATA: &str = "x-ora-controller-id";
/// The metadata key carrying this process's random instance, so two processes sharing one
/// `controller_id` do not share its Cloud lease.
const INSTANCE_METADATA: &str = "x-ora-controller-instance";

/// HTTP/2 PING cadence on the Cloud connection. `Watch` can stay silent for long stretches, and a
/// connection dropped silently by NAT or a middlebox would otherwise leave the stream looking live
/// and every call waiting out its deadline until the kernel gives up on TCP. PINGs are answered by
/// the gRPC peer itself, so they prove Cloud is serving even through a TCP-terminating proxy. Cloud
/// accepts PINGs every 5 seconds or more, also without active streams; its default policy would
/// answer this cadence with GOAWAY.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(/*secs*/ 30);
/// How long a PING may go unanswered before the connection is closed and the stream breaks.
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 10);

/// Coordination through Cloud's contract. Cheap to clone: every clone shares the channel and the
/// lease epoch, so the runtime, the Node session and the coordination loop all
/// write under the same fencing token.
pub struct CloudStore {
    inner: Arc<Inner>,
}

impl Clone for CloudStore {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

struct Inner {
    id: ControllerId,
    /// The one static Node tenant clones are dispatched to; the contract keeps the target beside
    /// the input. A deployment that only drives Workspace sandboxes may have none.
    node: Option<NodeId>,
    /// Whether a handshake in this process proved that `node` is the Node behind its endpoint.
    /// It only ever turns true: the configuration cannot change without a restart, and a Node that
    /// disconnected later is still the right target for work that waits for it to return.
    node_verified: watch::Sender<bool>,
    /// How Workspace sandboxes are created and reached; `None` leaves Workspace operations to
    /// another Controller deployment.
    sandboxes: Option<Arc<SandboxDeployment>>,
    channel: Channel,
    command_hint: tokio::sync::Notify,
    work_hint: Arc<tokio::sync::Notify>,
    /// `controller_id` as request metadata: Cloud records it as the lease and submission holder.
    holder: AsciiMetadataValue,
    /// This process instance as request metadata: Cloud binds its lease to the pair, so a
    /// replacement process declaring the same `controller_id` cannot adopt a live holder's epoch.
    instance: AsciiMetadataValue,
    /// The epoch of the lease currently held, or `None` while ineligible to write.
    lease: Mutex<Option<i64>>,
    /// How often to claim while no `Watch` stream is live.
    claim_interval: Duration,
    /// The SHA-256 digests each running delivery's Node last reported, so a reconnect can refresh
    /// checksum-bound grants. Process memory only: digests are not credentials, and the grants
    /// issued for them are never kept here.
    upload_checksums: Mutex<HashMap<ExecutionId, BTreeMap<ObjectKey, Sha256Digest>>>,
}

impl CloudStore {
    /// Binds the adapter to the deployment's Cloud endpoint without contacting it. The channel
    /// connects lazily, so a refusal here costs nothing and an unreachable Cloud is an unavailable
    /// authority at call time rather than a start-up failure that would hide accepted work.
    pub fn open(config: &RuntimeConfig) -> Result<Self, Error> {
        let Persistence::Cloud {
            endpoint,
            claim_interval_ms,
            substrate,
        } = &config.persistence
        else {
            return Err(Error::Configuration(
                "cloud adapter requires persistence.kind = cloud".into(),
            ));
        };
        // Tenant clones need their one static Node; sandbox Nodes are found at run time, so a
        // deployment with a Substrate may leave `nodes` empty.
        let node = match (config.nodes.as_slice(), substrate) {
            ([node], _) => Some(node.node_id.clone()),
            ([], Some(_)) => None,
            _ => {
                return Err(Error::Configuration(
                    "cloud persistence dispatches tenant clones to exactly one configured Node, or to none when substrate is configured".into(),
                ));
            }
        };
        let sandboxes = substrate
            .as_ref()
            .map(|substrate| SandboxDeployment::new(substrate, config))
            .transpose()?
            .map(Arc::new);
        if *claim_interval_ms == 0 || config.controller_id.as_str().trim().is_empty() {
            return Err(Error::Configuration(
                "cloud persistence needs a nonzero claim_interval_ms and a controller_id".into(),
            ));
        }
        // gRPC ASCII metadata carries only printable ASCII; the header parser alone would admit
        // UTF-8 bytes that peers reject, so the identity is checked here once.
        let printable = |id: &str| {
            id.bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        };
        let holder = Some(config.controller_id.as_str())
            .filter(|id| printable(id))
            .and_then(|id| MetadataValue::try_from(id).ok())
            .ok_or_else(|| {
                Error::Configuration("controller_id must be printable ASCII to reach Cloud".into())
            })?;
        let instance = uuid::Uuid::new_v4().to_string();
        let instance = Some(instance.as_str())
            .filter(|value| printable(value))
            .and_then(|value| MetadataValue::try_from(value).ok())
            .ok_or_else(|| {
                Error::Configuration("controller instance must be printable ASCII".into())
            })?;
        let mut connection = tonic::transport::Endpoint::from_shared(endpoint.clone())
            .map_err(|error| Error::Configuration(format!("invalid cloud endpoint: {error}")))?
            .connect_timeout(fault::RPC_TIMEOUT)
            .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
            .keep_alive_timeout(KEEPALIVE_TIMEOUT)
            // Also while no call is active: the fallback without a stream needs a live connection.
            .keep_alive_while_idle(true);
        if let Some(files) = &config.management_tls {
            if !endpoint.starts_with("https://") {
                return Err(Error::Configuration(
                    "Cloud management TLS requires https://".into(),
                ));
            }
            let ca = std::fs::read(&files.ca_file)?;
            let certificate = std::fs::read(&files.certificate_file)?;
            let key = std::fs::read(&files.private_key_file)?;
            connection = connection
                .tls_config(
                    tonic::transport::ClientTlsConfig::new()
                        .ca_certificate(tonic::transport::Certificate::from_pem(ca))
                        .identity(tonic::transport::Identity::from_pem(certificate, key)),
                )
                .map_err(|e| Error::Configuration(e.to_string()))?;
        }
        let channel = connection.connect_lazy();
        Ok(Self {
            inner: Arc::new(Inner {
                id: config.controller_id.clone(),
                node,
                node_verified: watch::Sender::new(false),
                sandboxes,
                channel,
                command_hint: tokio::sync::Notify::new(),
                work_hint: Arc::default(),
                holder,
                instance,
                lease: Mutex::new(None),
                claim_interval: Duration::from_millis(*claim_interval_ms),
                upload_checksums: Mutex::default(),
            }),
        })
    }

    /// Names this Controller and process on every call. Cloud does not authenticate Controllers
    /// at this stage; the pair tells it who holds the lease and who presented a submission.
    fn request<T>(&self, message: T) -> tonic::Request<T> {
        let mut request = tonic::Request::new(message);
        request
            .metadata_mut()
            .insert(HOLDER_METADATA, self.inner.holder.clone());
        request
            .metadata_mut()
            .insert(INSTANCE_METADATA, self.inner.instance.clone());
        request
    }

    fn executions(&self) -> ExecutionServiceClient<Channel> {
        ExecutionServiceClient::new(self.inner.channel.clone())
    }

    fn leases(&self) -> ControllerLeaseServiceClient<Channel> {
        ControllerLeaseServiceClient::new(self.inner.channel.clone())
    }

    fn signals(&self) -> ControlSignalServiceClient<Channel> {
        ControlSignalServiceClient::new(self.inner.channel.clone())
    }

    /// The fencing token every write carries; without a held lease nothing may be written.
    fn epoch(&self) -> Result<i64, Error> {
        self.lease().ok_or(Error::StaleEligibility)
    }

    /// The lease cell holds no invariant a panic could break, so a poisoned lock is reused.
    fn lease(&self) -> Option<i64> {
        *self
            .inner
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_lease(&self, epoch: Option<i64>) {
        *self
            .inner
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = epoch;
    }

    /// Applies a verdict's side effects and turns it into the interface error. A stale verdict
    /// forgets the held lease so the claim loop re-acquires. `NotFound` reaches here only where a
    /// fact was required, which the interface defines as a conflict.
    fn settle(&self, verdict: Verdict) -> Error {
        match verdict {
            Verdict::Conflict(detail) => {
                // Keep Cloud's own verdict: without it every refusal reads as the same unnamed
                // conflict, and an operator cannot tell a stale target from a refused write.
                ora_logging::ora_warn!(detail = %detail, "Cloud refused the request with a conflict");
                Error::Conflict
            }
            Verdict::NotFound | Verdict::StaleRuntimeBinding => Error::Conflict,
            Verdict::Stale(detail) => {
                ora_logging::ora_warn!(detail = %detail, "Cloud lease is no longer current");
                self.set_lease(None);
                Error::StaleEligibility
            }
            Verdict::Unavailable(detail) => Error::Unavailable(detail.to_string()),
            Verdict::Unknown(detail) => Error::Unknown(detail.to_string()),
        }
    }

    /// Reads one recorded execution; `None` is an unknown identity.
    async fn record(
        &self,
        execution: &ExecutionId,
    ) -> Result<Option<proto::ExecutionRecord>, Error> {
        let call = async {
            let request = self.request(proto::GetDispatchRequest {
                execution_id: execution.as_str().into(),
            });
            self.executions().get_dispatch(request).await
        };
        match fault::read(call).await {
            Ok(response) => Ok(response.record),
            Err(Verdict::NotFound) => Ok(None),
            Err(verdict) => Err(self.settle(verdict)),
        }
    }

    /// The guard both fact writes share with the local adapter: the Node's fact must describe the
    /// dispatched spec and the command's request identity, and come from the dispatched Node. A
    /// ready checkout must also sit at the dispatched base commit, checked before Cloud sees it.
    async fn dispatched(
        &self,
        session: &NodeRuntimeIdentity,
        operation: &OperationId,
        execution: &ExecutionId,
        result: &CloneExecutionResult,
        request: Option<&Option<RequestId>>,
    ) -> Result<CloneRepositoryMessage, Error> {
        let command = self
            .original_dispatch(session, operation, execution)
            .await?;
        if !mapping::matches_dispatch(&command, result) {
            ora_logging::ora_error!(
                execution_id = %execution.as_str(),
                "clone result is not at the dispatched base commit; it is neither taken over nor acknowledged"
            );
            return Err(Error::Conflict);
        }
        let (node, spec) = match result {
            CloneExecutionResult::CloneReady(ready) => (&ready.node, &ready.spec),
            CloneExecutionResult::CloneFailed(failed) => (&failed.node, &failed.spec),
        };
        if node.node_id != session.node_id
            || *spec != command.payload.spec
            || request.is_some_and(|request| *request != command.request_id)
        {
            return Err(Error::Conflict);
        }
        Ok(command)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn config(controller_id: &str) -> RuntimeConfig {
        RuntimeConfig {
            management_tls: None,
            home_directory: "/nonexistent/controller".into(),
            persistence: Persistence::Cloud {
                endpoint: "http://127.0.0.1:1".into(),
                claim_interval_ms: 100,
                substrate: None,
            },
            protected_state_directories: Vec::new(),
            controller_id: ControllerId::new(controller_id),
            nodes: vec![NodeTarget {
                node_id: NodeId::new("node"),
                endpoint: NodeEndpoint::Ipc {
                    path: "/nonexistent/control.sock".into(),
                },
            }],
            session: SessionConfig {
                io_timeout_ms: 100,
                query_interval_ms: 10,
            },
            reconnect_ms: 10,
            timezone: "Asia/Shanghai".into(),
        }
    }

    /// Every call names this Controller, which Cloud records as the lease and submission holder.
    #[tokio::test]
    async fn every_request_names_the_controller() {
        let store = CloudStore::open(&config("owner")).unwrap();
        let request = store.request(());
        assert_eq!(request.metadata().get(HOLDER_METADATA).unwrap(), "owner");
    }

    /// An identity that cannot travel as metadata is a deployment error, found before any call.
    #[test]
    fn non_ascii_controller_ids_are_configuration_errors() {
        assert!(matches!(
            CloudStore::open(&config("控制器")),
            Err(Error::Configuration(_))
        ));
    }
}
