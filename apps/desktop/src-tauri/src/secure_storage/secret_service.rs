//! The Linux Secret Service, through `keyring`: one item per service and account.

use super::StoreError;

/// Opens the item for one account.
fn entry(service: &str, account: &str) -> Result<keyring::Entry, StoreError> {
    keyring::Entry::new(service, account).map_err(store_error)
}

/// Keeps the platform's explanation without anything that could be the secret.
fn store_error(error: keyring::Error) -> StoreError {
    StoreError(error.to_string())
}

/// Reads the stored value, or `None` when there is no item.
pub(crate) fn read(service: &str, account: &str) -> Result<Option<String>, StoreError> {
    match entry(service, account)?.get_password() {
        Ok(raw) => Ok(Some(raw)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(store_error(error)),
    }
}

/// Replaces the stored value.
pub(crate) fn write(service: &str, account: &str, value: &str) -> Result<(), StoreError> {
    entry(service, account)?
        .set_password(value)
        .map_err(store_error)
}

/// Removes the item; removing nothing is not an error.
pub(crate) fn delete(service: &str, account: &str) -> Result<(), StoreError> {
    match entry(service, account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(store_error(error)),
    }
}
