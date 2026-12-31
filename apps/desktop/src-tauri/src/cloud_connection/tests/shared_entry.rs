//! The secure-store entry is shared with other local clients of the same server, which may sign in
//! or out while Desktop runs; Desktop picks up their token instead of undoing their work.

use std::sync::Arc;
use std::time::Duration;

use ora_contracts::{CloudAccount, CloudSession};
use pretty_assertions::assert_eq;
use tokio::runtime::Handle;
use tokio::sync::Notify;

use super::fakes::{
    BrowserAction, FakeBrowser, MemorySetting, MemoryStore, RecordingObserver, ScriptedApi,
};
use super::{SERVER, TestService, alice, configured, eventually, harness};
use crate::cloud_connection::api::CallError;
use crate::cloud_connection::secret::SessionToken;
use crate::cloud_connection::secure_store::StoredSession;
use crate::cloud_connection::service::{CloudConnectionService, Ports, Timing};

/// Writes `token` for `account` into the entry, as another client signing in would.
fn store_token(store: &MemoryStore, token: &str, account: CloudAccount) {
    store.entries.lock().expect("entries").insert(
        SERVER.to_owned(),
        StoredSession {
            token: SessionToken::new(token.to_owned()),
            account,
        },
    );
}

/// The `me` calls made so far, as `token` strings.
fn checked_tokens(api: &ScriptedApi) -> Vec<String> {
    api.calls
        .lock()
        .expect("calls")
        .iter()
        .filter_map(|call| call.strip_prefix(&format!("me {SERVER} ")))
        .map(str::to_owned)
        .collect()
}

/// Waits until `count` checks have reached the server; an adopted token shows as signed in
/// before its own check is sent.
async fn until_checked(api: &ScriptedApi, count: usize) {
    for _ in 0..500 {
        if checked_tokens(api).len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("expected {count} checks, saw {:?}", checked_tokens(api));
}

/// Starts a service whose startup check of `ora_dt_old` waits for the returned gate, answering
/// with `first_answer`.
fn service_with_held_check(
    first_answer: Result<CloudAccount, CallError>,
) -> (TestService, MemoryStore, ScriptedApi, Arc<Notify>) {
    let gate = Arc::new(Notify::new());
    let store = MemoryStore::default();
    store_token(&store, "ora_dt_old", alice());
    let setting = MemorySetting::default();
    *setting.origin.lock().expect("origin") = Some(SERVER.to_owned());
    let api = ScriptedApi::new(alice());
    *api.me.lock().expect("me") = first_answer;
    *api.me_gate.lock().expect("gate") = Some(gate.clone());
    let service = CloudConnectionService::start(
        Ports {
            store: store.clone(),
            api: api.clone(),
            browser: FakeBrowser::new(BrowserAction::Record),
            setting,
            observer: RecordingObserver::default(),
        },
        Timing::default(),
        None,
        Handle::current(),
    );
    (service, store, api, gate)
}

/// Waits until the held startup check has taken its gate.
async fn until_check_is_held(api: &ScriptedApi) {
    for _ in 0..500 {
        if api.me_gate.lock().expect("gate").is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the startup check never reached the server");
}

/// While signed out, focusing the window re-reads the entry and adopts the token another client
/// stored, then checks it.
#[tokio::test(flavor = "multi_thread")]
async fn focus_while_signed_out_adopts_a_token_another_client_stored() {
    let h = harness(
        Some(SERVER),
        None,
        BrowserAction::Record,
        Timing {
            focus_check_interval: Duration::ZERO,
            ..Timing::default()
        },
    );
    eventually(
        &h.service,
        configured(CloudSession::SignedOut { failure: None }),
    )
    .await;
    store_token(&h.store, "ora_dt_other", alice());

    h.service.window_focused();

    eventually(
        &h.service,
        configured(CloudSession::SignedIn { account: alice() }),
    )
    .await;
    until_checked(&h.api, 1).await;
    assert_eq!(checked_tokens(&h.api), vec!["ora_dt_other".to_owned()]);
}

/// A rejected token is not deleted when the entry meanwhile holds another client's token; that
/// token is adopted and checked instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejection_adopts_a_newer_stored_token_instead_of_deleting_it() {
    let (service, store, api, gate) = service_with_held_check(Err(CallError::Rejected));
    until_check_is_held(&api).await;
    store_token(&store, "ora_dt_other", alice());
    *api.me.lock().expect("me") = Ok(alice());

    gate.notify_one();

    eventually(
        &service,
        configured(CloudSession::SignedIn { account: alice() }),
    )
    .await;
    until_checked(&api, 2).await;
    assert_eq!(
        (store.token(SERVER), checked_tokens(&api)),
        (
            Some("ora_dt_other".to_owned()),
            vec!["ora_dt_old".to_owned(), "ora_dt_other".to_owned()],
        )
    );
}

/// A changed display name is written back only into an entry that still holds the same token, so
/// another client's newer sign-in is never overwritten with the old token.
#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_account_never_overwrites_another_clients_token() {
    let renamed = CloudAccount {
        display_name: "Alice Liddell".to_owned(),
        ..alice()
    };
    let (service, store, api, gate) = service_with_held_check(Ok(renamed.clone()));
    until_check_is_held(&api).await;
    store_token(&store, "ora_dt_other", alice());

    gate.notify_one();

    eventually(
        &service,
        configured(CloudSession::SignedIn {
            account: renamed.clone(),
        }),
    )
    .await;
    // The adopted token is checked too, and only its entry takes the new name.
    for _ in 0..500 {
        if store.entries.lock().expect("entries")[SERVER].account == renamed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        (
            store.entries.lock().expect("entries")[SERVER].clone(),
            checked_tokens(&api),
        ),
        (
            StoredSession {
                token: SessionToken::new("ora_dt_other".to_owned()),
                account: renamed,
            },
            vec!["ora_dt_old".to_owned(), "ora_dt_other".to_owned()],
        )
    );
}
