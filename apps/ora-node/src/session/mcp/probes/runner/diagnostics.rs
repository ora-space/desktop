//! Node cannot log arbitrary server output: it can contain the session's resolved credentials.
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::time::{Instant, timeout_at};

#[derive(Default)]
pub(super) struct StderrEvidence {
    tail: Vec<u8>,
    truncated: bool,
}

impl StderrEvidence {
    /// Drain concurrently so noisy children cannot stall initialize. The caller owns the
    /// evidence across timeout cancellation, including when descendants keep the pipe open.
    pub(super) async fn observe<T>(
        &mut self,
        mut pipe: impl AsyncRead + Unpin,
        exchange: impl Future<Output = Result<(), T>>,
        deadline: Instant,
    ) -> Result<(), T> {
        let drain = async {
            let mut chunk = [0; 2048];
            while let Ok(n) = pipe.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                self.tail.extend_from_slice(&chunk[..n]);
                let excess = self
                    .tail
                    .len()
                    .saturating_sub(ora_utils::mcp::MAX_STDERR_BYTES);
                if excess > 0 {
                    self.truncated = true;
                    self.tail.drain(..excess);
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::pin!(drain, exchange);
        tokio::select! {
            biased;
            result = &mut exchange => {
                // An inherited pipe must never turn a healthy handshake into a timeout.
                if result.is_err() {
                    // The enclosing timeout polls us first. Finish by its deadline so
                    // late diagnostics cannot replace an already known protocol error.
                    let until = deadline.min(Instant::now() + Duration::from_millis(50));
                    let _ = timeout_at(until, drain).await;
                }
                result
            }
            () = &mut drain => exchange.await,
        }
    }

    /// Only closed categories may cross the boundary, even when a secret straddles chunks.
    pub(super) fn hint(&self) -> &'static str {
        if self.tail.is_empty() {
            return "empty";
        }
        let text = String::from_utf8_lossy(&self.tail).to_ascii_lowercase();
        for (pattern, hint) in [
            ("module_not_found", "module_not_found"),
            ("no module named", "module_not_found"),
            ("permission denied", "permission_denied"),
            ("eacces", "permission_denied"),
            ("enoent", "not_found"),
            ("no such file", "not_found"),
            ("econnrefused", "connection_refused"),
            ("address already in use", "address_in_use"),
        ] {
            if text.contains(pattern) {
                return hint;
            }
        }
        "unclassified"
    }

    /// Distinguish incomplete evidence from a short diagnostic.
    pub(super) fn truncated(&self) -> bool {
        self.truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use tokio::io::AsyncWriteExt;

    /// Exercise backpressure, a split diagnostic, unknown secrets and an inherited writer.
    #[tokio::test]
    async fn drains_noisy_children_and_only_returns_closed_hints() {
        let mut evidence = StderrEvidence::default();
        assert_eq!(evidence.hint(), "empty");
        let (reader, mut writer) = tokio::io::duplex(128);
        let exchange = async {
            writer.write_all(&[b'x'; 16384]).await.unwrap();
            writer.write_all(b"secret: EAC").await.unwrap();
            writer.write_all(b"CES /private").await.unwrap();
            Err("handshake")
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        timeout_at(deadline, evidence.observe(reader, exchange, deadline))
            .await
            .unwrap()
            .unwrap_err();
        assert!(evidence.truncated());
        assert_eq!(evidence.tail.len(), ora_utils::mcp::MAX_STDERR_BYTES);
        assert_eq!(evidence.hint(), "permission_denied");
    }

    /// Timing out a silent handshake retains safe evidence without a detached drain task.
    #[tokio::test]
    async fn timeout_keeps_evidence_without_echoing_text() {
        let mut evidence = StderrEvidence::default();
        let exchange = std::future::pending::<Result<(), ()>>();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                evidence.observe(
                    &b"secret-token"[..],
                    exchange,
                    Instant::now() + Duration::from_secs(1)
                )
            )
            .await
            .is_err()
        );
        assert_eq!(evidence.hint(), "unclassified");
        assert!(!evidence.truncated());
    }

    /// A descendant may hold stderr past the handshake deadline on either outcome.
    #[tokio::test(start_paused = true)]
    async fn inherited_stderr_never_changes_a_completed_exchange() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(8);
        let mut evidence = StderrEvidence::default();
        let (pipe, _writer) = tokio::io::duplex(16);
        let healthy = evidence
            .observe(pipe, async { Ok::<_, ()>(()) }, deadline)
            .await;
        assert_eq!((healthy, Instant::now()), (Ok(()), start));
        let (pipe, _writer) = tokio::io::duplex(16);
        let exchange = async {
            tokio::time::sleep_until(deadline - Duration::from_millis(20)).await;
            Err(ora_utils::mcp::ProbeError::ExitedPrematurely)
        };
        assert_eq!(
            timeout_at(deadline, evidence.observe(pipe, exchange, deadline))
                .await
                .expect("completed exchange"),
            Err(ora_utils::mcp::ProbeError::ExitedPrematurely)
        );
    }
}
