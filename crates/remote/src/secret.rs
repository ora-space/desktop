//! A password, passphrase or typed answer as a value that cannot leak through formatting.

use zeroize::Zeroizing;

/// One credential. `Debug` prints a placeholder and the memory is wiped on drop, so a secret
/// cannot reach a log line or outlive its use through an enclosing type.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// The raw value, for the answer channel to `ssh` and the operating system's secure store only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    /// Never renders the secret.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret(***)")
    }
}
