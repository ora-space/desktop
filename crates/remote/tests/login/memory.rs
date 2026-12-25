//! Stands in for the database and the secure store.

use std::sync::Mutex;

use ora_remote::{
    ConnectionRecords, HostKey, HostTrust, Introduction, LoginMethod, Profile, RecordError,
    Records, Secret, SshAddress, SshTarget,
};
use ora_remote_protocol::{ComputerId, ConnectionId, Epoch, Ready};

use crate::test_server::USER;

/// What would be in the database and the secure store.
#[derive(Default)]
pub struct Memory {
    pub state: Mutex<State>,
    pub refuses_deletion: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub key: Option<String>,
    pub secret: Option<String>,
    pub disabled: bool,
    pub epoch: Epoch,
}

impl Memory {
    pub fn state(&self) -> State {
        self.state.lock().expect("state").clone()
    }
}

impl Records for Memory {
    fn saved_credential(&self, _profile: &Profile) -> Option<Secret> {
        let state = self.state();
        state.secret.filter(|_| !state.disabled).map(Secret::new)
    }

    fn identified(&self, profile: &Profile, new_key: Option<&HostKey>) -> Result<(), RecordError> {
        let mut state = self.state.lock().expect("state");
        state.host = Some(profile.target.host().to_owned());
        state.port = profile.target.port();
        if let Some(key) = new_key {
            state.key = Some(key.to_text());
        }
        Ok(())
    }

    fn remember_credential(
        &self,
        _profile: &Profile,
        _key: &HostKey,
        secret: &Secret,
    ) -> Result<(), RecordError> {
        self.state.lock().expect("state").secret = Some(secret.expose().to_owned());
        Ok(())
    }

    fn discard_credential(&self) -> Result<(), RecordError> {
        let mut state = self.state.lock().expect("state");
        if self.refuses_deletion {
            state.disabled = true;
            return Err(RecordError("locked".to_owned()));
        }
        state.secret = None;
        Ok(())
    }
}

impl ConnectionRecords for Memory {
    fn profile(&self) -> Result<Profile, RecordError> {
        let state = self.state();
        let address = SshAddress::new(state.host.unwrap_or_default(), state.port);
        let target = address
            .and_then(|address| SshTarget::new("c1", address, USER, LoginMethod::Password))
            .map_err(|error| RecordError(error.to_string()))?;
        Ok(Profile {
            target,
            program: None,
            trust: state.key.map_or(HostTrust::Unconfirmed, |key| {
                HostTrust::Confirmed(HostKey::parse(&key).expect("stored key"))
            }),
        })
    }

    fn introduction(&self) -> Result<Introduction, RecordError> {
        Ok(Introduction {
            computer: ComputerId::new("computer").expect("id"),
            connection: ConnectionId::new("c1").expect("id"),
            known_epoch: self.state().epoch,
        })
    }

    fn opened(&self, ready: &Ready) -> Result<(), RecordError> {
        self.state.lock().expect("state").epoch = ready.epoch;
        Ok(())
    }
}
