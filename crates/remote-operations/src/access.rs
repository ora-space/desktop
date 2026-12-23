//! What can be done on each server right now.

use std::sync::Arc;

use ora_domain::RemoteConnectionId;
use ora_remote::{ConnectionState, ConnectionStatus, HelperLink};
use ora_remote_protocol::Notification;
use tokio::sync::{broadcast, watch};

use crate::{RemoteOperations, lock};

/// Whether writes and commands are accepted for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// The connection is not up.
    Disconnected,
    /// The connection is up, but the earlier operations are still being looked up. Reads and
    /// searches work already.
    Checking,
    Ready,
}

/// The same with the stream to the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Access {
    Disconnected,
    Checking(HelperLink),
    Ready(HelperLink),
}

impl Access {
    pub(crate) fn availability(&self) -> Availability {
        match self {
            Self::Disconnected => Availability::Disconnected,
            Self::Checking(_) => Availability::Checking,
            Self::Ready(_) => Availability::Ready,
        }
    }
}

/// One connection.
pub(crate) struct Desk {
    access: watch::Sender<Access>,
}

impl RemoteOperations {
    /// Follows a connection until its last handle is gone. Call it once for every connection,
    /// before anybody can use it.
    pub fn attach(&self, id: &RemoteConnectionId, status: watch::Receiver<ConnectionStatus>) {
        let desk = self.desk(id);
        tokio::spawn(self.clone().follow(id.clone(), desk, status));
    }

    /// Whether writes and commands are accepted now.
    pub fn availability(&self, id: &RemoteConnectionId) -> Availability {
        self.desk(id).access.borrow().availability()
    }

    /// Resolves once the connection is up and its earlier operations are looked up. By then the
    /// outcomes that could be found are on record.
    pub async fn ready(&self, id: &RemoteConnectionId) {
        let mut access = self.desk(id).access.subscribe();
        // The sender lives as long as this value.
        let _ = access
            .wait_for(|access| matches!(access, Access::Ready(_)))
            .await;
    }

    pub(crate) fn access(&self, id: &RemoteConnectionId) -> Access {
        self.desk(id).access.borrow().clone()
    }

    /// Later changes of what can be done.
    pub(crate) fn watch_access(&self, id: &RemoteConnectionId) -> watch::Receiver<Access> {
        self.desk(id).access.subscribe()
    }

    fn desk(&self, id: &RemoteConnectionId) -> Arc<Desk> {
        let mut desks = lock(&self.0.desks);
        let desk = desks.entry(id.clone()).or_insert_with(|| {
            Arc::new(Desk {
                access: watch::Sender::new(Access::Disconnected),
            })
        });
        Arc::clone(desk)
    }

    /// Works through one login after the other.
    async fn follow(
        self,
        id: RemoteConnectionId,
        desk: Arc<Desk>,
        mut status: watch::Receiver<ConnectionStatus>,
    ) {
        loop {
            let connected = status
                .wait_for(|status| matches!(status.state, ConnectionState::Connected(_)))
                .await
                .map(|status| status.state.clone());
            let Ok(ConnectionState::Connected(link)) = connected else {
                break;
            };
            let is_over = async {
                let left = status.wait_for(|status| {
                    !matches!(&status.state, ConnectionState::Connected(now) if *now == link)
                });
                tokio::select! {
                    _ = left => {}
                    // The status follows a moment later.
                    _ = link.lost() => {}
                }
            };
            tokio::select! {
                () = is_over => {}
                () = self.serve(&id, &desk, &link) => {}
            }
            desk.access.send_replace(Access::Disconnected);
            // A stream that was just lost may still be shown as connected.
            let gone = status.wait_for(
                |status| !matches!(&status.state, ConnectionState::Connected(now) if *now == link),
            );
            if gone.await.is_err() {
                break;
            }
        }
        desk.access.send_replace(Access::Disconnected);
    }

    /// Everything that happens during one login. Ends only by being dropped.
    async fn serve(&self, _id: &RemoteConnectionId, desk: &Desk, link: &HelperLink) {
        // Listening starts first, so nothing that ends meanwhile is missed.
        let mut notifications = link.notifications();
        desk.access.send_replace(Access::Checking(link.clone()));
        desk.access.send_replace(Access::Ready(link.clone()));
        loop {
            match notifications.recv().await {
                Ok(Notification::CommandEnded(ended)) => {
                    // The next announcement must not wait for what follows from this one.
                    let (operations, link) = (self.clone(), link.clone());
                    tokio::spawn(async move { operations.observe(&link, &ended.report).await });
                }
                Ok(Notification::WaitingForTakeover | Notification::Unrecognized) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    }
}
