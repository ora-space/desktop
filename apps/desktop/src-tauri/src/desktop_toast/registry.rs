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

/// Callback slots keyed by toast tag; `T` is what a platform keeps alive with the toast.
pub(crate) struct CallbackRegistry<T> {
    entries: HashMap<String, (u64, T)>,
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
    pub(crate) fn register(&mut self, tag: &str, value: T) -> Option<Registration> {
        if !self.entries.contains_key(tag) && self.entries.len() >= MAX_CALLBACK_TOASTS {
            return None;
        }
        self.next_generation += 1;
        let generation = self.next_generation;
        self.entries.insert(tag.to_owned(), (generation, value));
        Some(Registration { generation })
    }

    /// Frees the slot when `registration` still owns it; returns whether it did. Clicked,
    /// dismissed and failed toasts all release, and only the current owner counts.
    pub(crate) fn release(&mut self, tag: &str, registration: Registration) -> bool {
        let owns = self
            .entries
            .get(tag)
            .is_some_and(|(generation, _)| *generation == registration.generation);
        if owns {
            self.entries.remove(tag);
        }
        owns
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
