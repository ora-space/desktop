//! Per-generation accounting at the plugin reader, before any shared queue.

mod control;

use ora_acp::{FrameCredit, Incoming};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

// 128 floors reserve 32 MiB. The pool accommodated a 24-route backlog plus
// one maximum frame. A stalled 10,240-update replay needs more than 8,192 slots.
pub(super) const MAX_ROUTES: usize = 128;
pub(super) const FULL: &str = "agent session reservation unavailable";
const FLOOR: Usage = Usage {
    count: 128,
    bytes: 256 * 1024,
};
const POOL: Usage = Usage {
    count: 49152,
    bytes: 56 * 1024 * 1024,
};
// Keep the full per-route allowance for history replay after a short consumer stall.
const ROUTE: Usage = Usage {
    count: 16384,
    bytes: 32 * 1024 * 1024,
};
const SETUP: Usage = Usage {
    count: 2048,
    bytes: 24 * 1024 * 1024,
};
const EARLY: Usage = Usage {
    count: 1024,
    bytes: 16 * 1024 * 1024,
};
const UNKNOWN_IDS: usize = 128;
pub(super) const FIFO_CAPACITY: usize = ROUTE.count + control::RESERVED;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Usage {
    count: usize,
    bytes: usize,
}

impl Usage {
    /// Both dimensions must fit in the same admission.
    fn fits(self, limit: Self) -> bool {
        self.count <= limit.count && self.bytes <= limit.bytes
    }
    /// Recompute the borrowed portion after any release, including out-of-order drops.
    fn borrowed(self) -> Self {
        Self {
            count: self.count.saturating_sub(FLOOR.count),
            bytes: self.bytes.saturating_sub(FLOOR.bytes),
        }
    }
}

impl std::ops::Add for Usage {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            count: self.count + other.count,
            bytes: self.bytes + other.bytes,
        }
    }
}
impl std::ops::Sub for Usage {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self {
            count: self.count - other.count,
            bytes: self.bytes - other.bytes,
        }
    }
}

#[derive(Debug, Default)]
struct Lane {
    usage: Usage,
    registered: bool,
    sealed: bool,
    retired: bool,
}

/// Both states discard late traffic. Only a missing setup prefix rules out
/// a new provider answer that explicitly reuses an old ID after a failed load.
#[derive(Debug, PartialEq, Eq)]
enum Invalidation {
    Retired,
    MissingPrefix,
}

#[derive(Debug, Default)]
struct Ledger {
    #[cfg(test)]
    test_route: Option<Usage>,
    ids: HashMap<String, u64>,
    invalid: HashMap<String, Invalidation>,
    lanes: HashMap<u64, Lane>,
    shared: Usage,
    early: Usage,
    setups: usize,
    failure: Option<tokio::sync::watch::Sender<()>>,
    control: control::Control,
}

impl Ledger {
    /// Reusing an ID must never let an old frame credit alter the new route.
    fn allocate(&mut self, id: &str) -> u64 {
        // The route registry outlives individual generations.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let key = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.ids.insert(id.to_owned(), key);
        self.lanes.insert(key, Lane::default());
        key
    }

    /// A closing route still owns its in-flight bytes until the last frame dies.
    fn retire(&mut self, id: &str) {
        if let Some(key) = self.ids.remove(id)
            && let Some(lane) = self.lanes.get_mut(&key)
        {
            lane.retired = true;
            if lane.usage.count == 0 {
                self.lanes.remove(&key);
            }
        }
    }
}

#[derive(Clone, Default, Debug)]
pub(super) struct Budget(Arc<Mutex<Ledger>>);

impl Budget {
    /// Never hold this guard while sending, waiting, or dropping another credit.
    fn lock(&self) -> MutexGuard<'_, Ledger> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The provider chooses the session ID, so unknown arrivals are eligible
    /// for provisional storage only while at least one new request is pending.
    pub(super) fn begin_setup(&self) -> tokio::sync::watch::Receiver<()> {
        let mut s = self.lock();
        s.setups += 1;
        s.failure
            .get_or_insert_with(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }

    /// Release unclaimed reservations once no pending answer could bind them.
    pub(super) fn end_setup(&self) {
        let mut state = self.lock();
        state.setups -= 1;
        if state.setups == 0 {
            let unclaimed = state
                .ids
                .iter()
                .filter(|(_, key)| !state.lanes[key].registered)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            for id in unclaimed {
                state.retire(&id);
            }
            state.failure = None;
        }
    }

    /// Retire an unclaimed provider ID before starting asynchronous cleanup.
    /// An already attached owner has exclusive responsibility for release.
    pub(super) fn retire_unclaimed(&self, id: &str) -> Result<Option<u64>, ()> {
        let mut state = self.lock();
        if state
            .ids
            .get(id)
            .is_some_and(|key| state.lanes[key].registered)
        {
            return Err(());
        }
        let key = state.ids.get(id).copied();
        state.retire(id);
        state
            .invalid
            .entry(id.to_owned())
            .or_insert(Invalidation::Retired);
        Ok(key)
    }

    /// Override the per-route budget only on this test generation.
    #[cfg(test)]
    pub(crate) fn limit_route(&self, count: usize, bytes: usize) {
        self.lock().test_route = Some(Usage { count, bytes });
    }

    /// Reject an old setup prefix even if a new batch already began.
    pub(super) fn current(&self, key: u64) -> bool {
        self.lock()
            .lanes
            .get(&key)
            .is_some_and(|lane| !lane.retired && (lane.registered || !lane.sealed))
    }

    /// Transfer any early prefix atomically, including both count and bytes.
    pub(super) fn register(&self, id: &str, creating: bool) -> Result<Registration, &'static str> {
        let mut s = self.lock();
        if creating && s.invalid.get(id) == Some(&Invalidation::MissingPrefix) {
            return Err("agent setup prefix unavailable");
        }
        // Reclaiming an idle route cannot repair duplicate registration or
        // a failed prefix transfer. Refuse those before considering eviction.
        let current = s.ids.get(id).copied();
        let usage = if let Some(key) = current {
            let lane = &s.lanes[&key];
            if lane.registered {
                return Err("agent session already registered");
            }
            if lane.sealed {
                return Err("agent setup capacity exceeded");
            }
            lane.usage
        } else {
            Usage::default()
        };
        let shared = s.shared + usage.borrowed();
        if !shared.fits(POOL) {
            return Err("agent setup capacity exceeded");
        }
        if s.lanes.values().filter(|lane| lane.registered).count() >= MAX_ROUTES {
            return Err(FULL);
        }
        let key = current.unwrap_or_else(|| s.allocate(id));
        s.early = s.early - usage;
        s.shared = shared;
        s.lanes
            .get_mut(&key)
            .ok_or("agent route unavailable")?
            .registered = true;
        s.invalid.remove(id);
        Ok(Registration {
            budget: self.clone(),
            id: id.to_owned(),
            key,
        })
    }

    /// Reject only the borrower that crosses its allowance. A seal travels in
    /// the same FIFO as the prefix and never consumes the last data slot.
    pub(super) fn admit(&self, value: Value, bytes: usize) -> Option<Incoming> {
        let method = value.get("method").and_then(Value::as_str);
        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || value.get("id").is_some()
            || method.is_none()
        {
            return self.exceptional(value, bytes);
        }
        if !matches!(
            method,
            Some("session/update" | crate::subagent_update::SUBAGENT_UPDATE_METHOD)
        ) {
            return None;
        }
        let Some(id) = value.pointer("/params/sessionId").and_then(Value::as_str) else {
            // Leave malformed frames to the peer's normal protocol handling.
            return self.exceptional(value, bytes);
        };
        let mut s = self.lock();
        let key = if let Some(key) = s.ids.get(id) {
            *key
        } else {
            if s.setups == 0
                || s.failure.as_ref().is_none_or(|tx| tx.receiver_count() == 0)
                || s.invalid.contains_key(id)
            {
                return None;
            }
            if s.ids
                .values()
                .filter(|key| !s.lanes[key].registered)
                .count()
                >= UNKNOWN_IDS
            {
                // Wake only callers registered at this boundary. Fresh creates
                // subscribe to a new sender and cannot inherit the failure.
                if let Some(tx) = s.failure.take() {
                    tx.send_replace(());
                }
                let unknown = s
                    .ids
                    .iter()
                    .filter(|(_, key)| !s.lanes[key].registered)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for seen in unknown {
                    s.retire(&seen);
                    s.invalid.insert(seen, Invalidation::MissingPrefix);
                }
                s.invalid.insert(id.to_owned(), Invalidation::MissingPrefix);
                return None;
            }
            s.allocate(id)
        };
        let lane = &s.lanes[&key];
        if lane.sealed {
            return None;
        }
        let charge = Usage { count: 1, bytes };
        let next = lane.usage + charge;
        if lane.registered {
            let shared = s.shared - lane.usage.borrowed() + next.borrowed();
            #[cfg(test)]
            let limit = s.test_route.unwrap_or(ROUTE);
            #[cfg(not(test))]
            let limit = ROUTE;
            if !next.fits(limit) || !shared.fits(POOL) {
                s.lanes.get_mut(&key)?.sealed = true;
                return Some(Incoming::Seal {
                    session: id.to_owned(),
                    route: key,
                });
            }
            s.shared = shared;
        } else {
            if !next.fits(EARLY) || !(s.early + charge).fits(SETUP) {
                s.lanes.get_mut(&key)?.sealed = true;
                s.invalid.insert(id.to_owned(), Invalidation::MissingPrefix);
                return Some(Incoming::Seal {
                    session: id.to_owned(),
                    route: key,
                });
            }
            s.early = s.early + charge;
        }
        s.lanes.get_mut(&key)?.usage = next;
        drop(s);
        Some(Incoming::Frame(
            value,
            Some(FrameCredit::new(
                key,
                Charge {
                    budget: self.clone(),
                    key,
                    charge,
                },
            )),
        ))
    }
}

pub(super) struct Registration {
    budget: Budget,
    id: String,
    pub(super) key: u64,
}
impl Registration {
    /// Recheck admission under the same ledger lock used by the reader.
    pub(super) fn park(&self, budget: &Budget) -> bool {
        if !Arc::ptr_eq(&self.budget.0, &budget.0) {
            return false;
        }
        let mut state = budget.lock();
        if state.ids.get(&self.id) != Some(&self.key)
            || state.control.busy(self.key)
            || state
                .lanes
                .get(&self.key)
                .is_none_or(|lane| lane.sealed || lane.usage.count != 0)
        {
            return false;
        }
        state.retire(&self.id);
        state.invalid.insert(self.id.clone(), Invalidation::Retired);
        true
    }
}

impl Drop for Registration {
    /// Late tail frames must not become setup data for another request.
    fn drop(&mut self) {
        let mut s = self.budget.lock();
        if s.ids.get(&self.id) == Some(&self.key) {
            s.retire(&self.id);
            s.invalid
                .insert(std::mem::take(&mut self.id), Invalidation::Retired);
        }
    }
}

#[derive(Debug)]
struct Charge {
    budget: Budget,
    key: u64,
    charge: Usage,
}
impl Drop for Charge {
    /// The Arc pins the original generation even across replacement.
    fn drop(&mut self) {
        let mut s = self.budget.lock();
        let Some(lane) = s.lanes.get_mut(&self.key) else {
            return;
        };
        let before = lane.usage;
        let after = before - self.charge;
        lane.usage = after;
        let retired = lane.retired;
        if lane.registered {
            s.shared = s.shared - before.borrowed() + after.borrowed();
        } else {
            s.early = s.early - self.charge;
        }
        if retired && after.count == 0 {
            s.lanes.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    /// The synthetic envelope has the same ownership field as the plugin reader sees.
    pub(super) fn update(id: &str) -> Value {
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":id}})
    }

    /// One lane can exhaust its bytes but cannot evict accepted work or consume another floor.
    #[test]
    fn sealed_lane_keeps_prefix_and_releases_once() {
        let budget = Budget::default();
        let hot = budget.register("hot", false).unwrap();
        let _neighbor = budget.register("neighbor", false).unwrap();
        let first = budget.admit(update("hot"), ROUTE.bytes / 2).unwrap();
        let second = budget.admit(update("hot"), ROUTE.bytes / 2).unwrap();
        assert_eq!(budget.lock().shared.bytes, ROUTE.bytes - FLOOR.bytes);
        assert!(
            matches!(budget.admit(update("hot"),1),Some(Incoming::Seal{route,..}) if route==hot.key)
        );
        drop(first);
        assert!(budget.admit(update("hot"), 1).is_none());
        assert!(matches!(
            budget.admit(update("neighbor"), 64),
            Some(Incoming::Frame(_, Some(_)))
        ));
        drop(hot);
        let attached = budget.register("hot", false).unwrap();
        let replacement = budget.admit(update("hot"), FLOOR.bytes + 1).unwrap();
        drop(second);
        assert_eq!(budget.lock().shared.bytes, 1);
        drop((attached, replacement));
        assert_eq!(budget.lock().shared, Usage::default());
    }

    /// A full shared pool cannot displace a separate registration's guarantee.
    #[test]
    fn empty_pool_still_protects_neighbors() {
        let budget = Budget::default();
        let mut held = Vec::new();
        let mut owners = Vec::new();
        for id in ["a", "b", "c", "d"] {
            owners.push(budget.register(id, false).unwrap());
            held.push(budget.admit(update(id), FLOOR.bytes).unwrap());
            held.push(budget.admit(update(id), POOL.bytes / 4).unwrap());
        }
        let _neighbor = budget.register("neighbor", false).unwrap();
        assert_eq!(budget.lock().shared.bytes, POOL.bytes);
        assert!(matches!(
            budget.admit(update("a"), 1),
            Some(Incoming::Seal { .. })
        ));
        assert!(matches!(
            budget.admit(update("neighbor"), FLOOR.bytes),
            Some(Incoming::Frame(_, Some(_)))
        ));
        drop(held);
        assert_eq!(budget.lock().shared, Usage::default());
    }

    /// Identity overflow fails the outstanding batch only, including a second concurrent create.
    #[test]
    fn identity_failure_does_not_poison_future_creates() {
        let budget = Budget::default();
        let a = budget.begin_setup();
        let b = budget.begin_setup();
        for i in 0..=UNKNOWN_IDS {
            drop(budget.admit(update(&format!("id-{i}")), 64));
        }
        assert!(a.has_changed().unwrap_or(true) && b.has_changed().unwrap_or(true));
        let next = budget.begin_setup();
        assert!(budget.admit(update("id-0"), 64).is_none());
        assert!(budget.admit(update("fresh"), 64).is_some());
        assert!(!next.has_changed().unwrap());
        budget.end_setup();
        budget.end_setup();
        budget.end_setup();
    }

    /// A provider can restart numbering from one, refuse load and reuse that ID.
    #[test]
    fn confirmed_replacement_may_reuse_a_retired_id() {
        let budget = Budget::default();
        let old = budget.register("one", false).unwrap();
        let key = old.key;
        drop(old);
        let _setup = budget.begin_setup();
        assert!(budget.admit(update("one"), 64).is_none());
        let fresh = budget.register("one", true).unwrap();
        assert_ne!(fresh.key, key);
        assert!(budget.admit(update("one"), 64).is_some());
        budget.end_setup();
    }

    /// Promote a valid prefix, reject a missing prefix, and ignore late tail notifications.
    #[test]
    fn setup_is_scoped_to_its_confirmed_id() {
        let budget = Budget::default();
        assert!(budget.admit(update("unknown"), 64).is_none());
        let _setup = budget.begin_setup();
        let good = budget.admit(update("good"), FLOOR.bytes + 1).unwrap();
        let bad = budget.admit(update("bad"), EARLY.bytes).unwrap();
        assert!(matches!(
            budget.admit(update("bad"), 1),
            Some(Incoming::Seal { .. })
        ));
        assert!(budget.register("bad", true).is_err());
        let route = budget.register("good", true).unwrap();
        assert_eq!(budget.lock().shared.bytes, 1);
        drop(route);
        assert!(budget.admit(update("good"), 1).is_none());
        budget.end_setup();
        drop((good, bad));
        let s = budget.lock();
        assert_eq!(
            (s.shared, s.early, s.lanes.len()),
            (Usage::default(), Usage::default(), 0)
        );
    }
}
