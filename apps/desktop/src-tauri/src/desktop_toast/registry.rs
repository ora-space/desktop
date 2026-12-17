//! Bounded bookkeeping for toasts that still hold click callbacks (desktop notification ADR D5).

use std::collections::HashMap;

/// Toasts that hold callbacks at the same time; a toast beyond this is shown without them.
pub(crate) const MAX_CALLBACK_TOASTS: usize = 32;

/// Proof that one toast owns the callback slot for its tag.
///
/// A replaced toast's late callback carries an older generation and must not release the
/// slot its replacement now holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Registration {
    generation: u64,
}

/// One toast's hold on its tag's slot.
struct Slot<T> {
    generation: u64,
    /// Never read: held so the toast, and with it its callbacks, lives as long as the slot.
    _kept_alive: T,
    /// The older toast this one replaces, kept until the newer one is shown: until then the
    /// older one is still on screen, and a failed show hands the slot back to it.
    displaced: Option<Box<Slot<T>>>,
}

/// Callback slots keyed by toast tag; `T` is what a platform keeps alive with the toast.
pub(crate) struct CallbackRegistry<T> {
    entries: HashMap<String, Slot<T>>,
    next_generation: u64,
}

impl<T> Default for CallbackRegistry<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next_generation: 0,
        }
    }
}

impl<T> CallbackRegistry<T> {
    /// Reserves the slot for `tag`. A toast with the same tag replaces the older one on screen,
    /// so it takes over that slot; a new tag beyond the bound gets no slot and is shown plain.
    /// The reservation stands once [`Self::confirm`] reports the toast shown, or is undone by
    /// [`Self::withdraw`].
    pub(crate) fn register(&mut self, tag: &str, value: T) -> Option<Registration> {
        if !self.entries.contains_key(tag) && self.entries.len() >= MAX_CALLBACK_TOASTS {
            return None;
        }
        self.next_generation += 1;
        let generation = self.next_generation;
        let displaced = self.entries.remove(tag).map(Box::new);
        self.entries.insert(
            tag.to_owned(),
            Slot {
                generation,
                _kept_alive: value,
                displaced,
            },
        );
        Some(Registration { generation })
    }

    /// The toast holding `registration` is on screen, so the toast it replaced is gone.
    pub(crate) fn confirm(&mut self, tag: &str, registration: Registration) {
        if let Some(slot) = self.entries.get_mut(tag)
            && slot.generation == registration.generation
        {
            slot.displaced = None;
        }
    }

    /// The toast holding `registration` was never shown: the toast it would have replaced is
    /// still on screen and gets its slot back, so a click on it still navigates.
    pub(crate) fn withdraw(&mut self, tag: &str, registration: Registration) {
        if !self.owns(tag, registration) {
            return;
        }
        if let Some(displaced) = self.entries.remove(tag).and_then(|slot| slot.displaced) {
            self.entries.insert(tag.to_owned(), *displaced);
        }
    }

    /// Frees the slot when `registration` still owns it; returns whether it did. Clicked,
    /// dismissed and failed toasts all release, and only the current owner counts.
    pub(crate) fn release(&mut self, tag: &str, registration: Registration) -> bool {
        let owns = self.owns(tag, registration);
        if owns {
            self.entries.remove(tag);
        }
        owns
    }

    /// Whether `registration` is the current holder of the slot for `tag`.
    fn owns(&self, tag: &str, registration: Registration) -> bool {
        self.entries
            .get(tag)
            .is_some_and(|slot| slot.generation == registration.generation)
    }

    /// Slots currently held.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::rc::Rc;

    #[test]
    fn a_tag_beyond_the_bound_gets_no_slot_until_one_is_released() {
        let mut registry = CallbackRegistry::default();
        let first = registry.register("tag-0", ()).expect("first slot");
        for index in 1..MAX_CALLBACK_TOASTS {
            registry
                .register(&format!("tag-{index}"), ())
                .expect("slot within the bound");
        }

        let over = registry.register("tag-over", ());
        let released = registry.release("tag-0", first);
        let after_release = registry.register("tag-over", ()).is_some();

        assert_eq!(
            (over, released, after_release, registry.len()),
            (None, true, true, MAX_CALLBACK_TOASTS)
        );
    }

    /// The number is written out on purpose: the ADR promises 32 clickable toasts, and a test
    /// that reads the constant would follow any change to it.
    #[test]
    fn exactly_32_toasts_hold_callbacks_at_the_same_time() {
        let mut registry = CallbackRegistry::default();

        let held = (0..40)
            .filter(|index| registry.register(&format!("tag-{index}"), ()).is_some())
            .count();

        assert_eq!(held, 32);
    }

    #[test]
    fn the_same_tag_takes_over_its_slot_even_at_the_bound() {
        let mut registry = CallbackRegistry::default();
        for index in 0..MAX_CALLBACK_TOASTS {
            registry
                .register(&format!("tag-{index}"), ())
                .expect("slot within the bound");
        }

        let replacement = registry.register("tag-3", ());

        assert_eq!(
            (replacement.is_some(), registry.len()),
            (true, MAX_CALLBACK_TOASTS)
        );
    }

    #[test]
    fn a_replacement_that_is_never_shown_hands_the_slot_back() {
        let mut registry = CallbackRegistry::default();
        let older = registry.register("tag", "older").expect("slot");
        registry.confirm("tag", older);
        let failed = registry.register("tag", "newer").expect("slot");

        registry.withdraw("tag", failed);
        let stale_after_withdraw = registry.release("tag", failed);
        let older_clicked = registry.release("tag", older);

        assert_eq!(
            (stale_after_withdraw, older_clicked, registry.len()),
            (false, true, 0)
        );
    }

    /// `Rc` counts show what the registry still keeps alive: a confirmed replacement must let the
    /// toast it replaced go, or every update of one target would pin another toast.
    #[test]
    fn a_confirmed_replacement_lets_go_of_the_toast_it_replaced() {
        let mut registry = CallbackRegistry::default();
        let older = Rc::new(());
        registry.register("tag", older.clone()).expect("slot");
        let newer = registry.register("tag", Rc::new(())).expect("slot");
        let before_shown = Rc::strong_count(&older);

        registry.confirm("tag", newer);

        assert_eq!((before_shown, Rc::strong_count(&older)), (2, 1));
    }

    /// A show that fails late must not take down the toast that replaced it meanwhile.
    #[test]
    fn a_stale_withdrawal_leaves_the_newer_toasts_slot() {
        let mut registry = CallbackRegistry::default();
        let stale = registry.register("tag", "older").expect("slot");
        let newer = registry.register("tag", "newer").expect("slot");
        registry.confirm("tag", newer);

        registry.withdraw("tag", stale);

        assert_eq!((registry.len(), registry.release("tag", newer)), (1, true));
    }

    #[test]
    fn a_replaced_toast_cannot_release_its_replacements_slot() {
        let mut registry = CallbackRegistry::default();
        let older = registry.register("tag", "older").expect("slot");
        let newer = registry.register("tag", "newer").expect("slot");

        let stale = registry.release("tag", older);
        let held = registry.len();
        let current = registry.release("tag", newer);
        let twice = registry.release("tag", newer);

        assert_eq!(
            (stale, held, current, twice, registry.len()),
            (false, 1, true, false, 0)
        );
    }
}
