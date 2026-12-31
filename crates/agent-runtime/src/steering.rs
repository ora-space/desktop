//! An owner stream survives provider retries. Its steering identity must not.
mod drive;
mod port;
pub(crate) use drive::Driver;
pub(crate) use port::Port;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Clone, Debug, Default)]
pub(crate) struct AttemptSlot(Arc<Mutex<Option<Uuid>>>);

/// Lives in the actor's attempt frame. Every exit, including a dropped future, revokes the hint.
pub(crate) struct Attempt {
    slot: AttemptSlot,
    token: Uuid,
}

impl AttemptSlot {
    pub(crate) fn open(&self, eligible: bool) -> Option<Attempt> {
        let token = eligible.then(Uuid::new_v4);
        *self.0.lock().ok()? = token;
        token.map(|token| Attempt {
            slot: self.clone(),
            token,
        })
    }

    pub(crate) fn current(&self) -> Option<Uuid> {
        *self.0.lock().ok()?
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Ok(mut active) = self.slot.0.lock()
            && *active == Some(self.token)
        {
            *active = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_invalidates_old_steering_target_even_before_its_frame_unwinds() {
        let owner = AttemptSlot::default();
        let actor = owner.clone();
        assert_eq!(owner.current(), None);
        let first = actor.open(true).unwrap();
        let retry = actor.open(true).unwrap();
        assert_ne!(first.token, retry.token);
        drop(first);
        assert_eq!(owner.current(), Some(retry.token));
        drop(retry);
        assert_eq!(owner.current(), None);
    }

    #[test]
    fn an_ineligible_replacement_never_inherits_a_steering_attempt() {
        let slot = AttemptSlot::default();
        let _old = slot.open(true).unwrap();
        assert!(slot.open(false).is_none());
        assert_eq!(slot.current(), None);
    }
}
