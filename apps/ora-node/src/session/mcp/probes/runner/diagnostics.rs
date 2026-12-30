//! Node cannot log arbitrary server output: it can contain the session's resolved credentials.
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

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
                    let _ = tokio::time::timeout(Duration::from_millis(50), drain).await;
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
        tokio::time::timeout(Duration::from_secs(2), evidence.observe(reader, exchange))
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
                evidence.observe(&b"secret-token"[..], exchange)
            )
            .await
            .is_err()
        );
        assert_eq!(evidence.hint(), "unclassified");
        assert!(!evidence.truncated());
    }
}
