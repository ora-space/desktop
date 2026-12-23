//! Saved logins to servers: what is stored about them and the rules for their credentials.

mod credential;
mod records;

pub use credential::{CredentialStore, CredentialStoreError};
