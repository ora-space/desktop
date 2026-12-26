//! When the next update check runs.
//!
//! Every installation checks about once an hour at a time of its own. A fixed wall-clock
//! schedule would send every client to the server in the same second and, after a release, to
//! the download store at the same moment; drawing each interval afresh spreads a batch of
//! computers that started together across the hour within a few rounds. The due instant is kept
//! in wall-clock time and compared on a short tick, because a monotonic timer may stop while
//! Windows sleeps and would then miss the check that fell due meanwhile.
//!
//! A check that the update server queued sets the next due time to the server's retry time
//! instead of the hourly interval, so a long wait is not cut short by the periodic check and a
//! queued client does not keep asking every hour.

use super::engine::CheckOutcome;
use std::time::{Duration, SystemTime};

/// How often the service compares the clock with the next due check. It bounds how late a check
/// can start after it fell due, and how soon a missed one is noticed after waking up.
pub(super) const TICK_INTERVAL: Duration = Duration::from_secs(60);

/// The first check waits at least this long, so it does not compete with startup work.
const STARTUP_DELAY: Duration = Duration::from_secs(60);
/// The first check is then spread over this much more, so computers that start together (a
/// morning sign-in, a lab rebooted at once) do not check together.
const STARTUP_SPREAD: Duration = Duration::from_secs(4 * 60);
/// The mean interval between the end of one check and the start of the next.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// The next interval is drawn uniformly from this share of `CHECK_INTERVAL` (48–72 minutes).
const INTERVAL_MIN_FACTOR: f64 = 0.8;
const INTERVAL_FACTOR_SPREAD: f64 = 0.4;
/// A due check found later than this was missed while the computer slept or the process was
/// suspended, rather than delayed by the tick itself.
const MISSED_AFTER: Duration = Duration::from_secs(2 * 60);
/// A missed check is spread over this much time after waking, so a fleet that wakes together
/// (a VPN coming back, the end of a power cut) does not check together.
const CATCH_UP_SPREAD: Duration = Duration::from_secs(5 * 60);

/// What a tick should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TickDecision {
    /// A check is due now.
    Check,
    /// Nothing is due yet, or a check is already running.
    Wait,
}

/// The wall-clock due time of the next check, periodic or a queued retry.
///
/// `unit` arguments are uniform random numbers in `[0, 1)`; the caller supplies them so the
/// arithmetic stays deterministic under test.
#[derive(Debug)]
pub(super) struct CheckTimer {
    next_due: SystemTime,
    /// When `next_due` was chosen; a clock earlier than this was set back.
    chosen_at: SystemTime,
    running: usize,
}

impl CheckTimer {
    /// Schedules the first check one to five minutes after `now`.
    pub(super) fn starting_at(now: SystemTime, unit: f64) -> Self {
        Self {
            next_due: now + STARTUP_DELAY + STARTUP_SPREAD.mul_f64(unit),
            chosen_at: now,
            running: 0,
        }
    }

    /// Moves the next check to `due`, remembering when it was chosen.
    fn schedule(&mut self, now: SystemTime, due: SystemTime) {
        self.next_due = due;
        self.chosen_at = now;
    }

    /// The instant of the next check.
    #[cfg(test)]
    pub(super) fn next_due(&self) -> SystemTime {
        self.next_due
    }

    /// Decides at a tick whether to start the periodic check.
    ///
    /// A check found overdue by more than `MISSED_AFTER` was slept through; it is moved to a
    /// random point in the next few minutes instead of running at once. A clock earlier than
    /// when the due time was chosen was set back, so a fresh interval is drawn from `now` rather
    /// than waiting out the jump.
    pub(super) fn tick(&mut self, now: SystemTime, unit: f64) -> TickDecision {
        if self.running > 0 {
            return TickDecision::Wait;
        }
        if now + MISSED_AFTER < self.chosen_at {
            self.schedule(now, now + next_interval(unit));
            return TickDecision::Wait;
        }
        match self.next_due.duration_since(now) {
            Ok(ahead) if !ahead.is_zero() => TickDecision::Wait,
            Ok(_) => TickDecision::Check,
            Err(overdue) if overdue.duration() > MISSED_AFTER => {
                self.schedule(now, now + CATCH_UP_SPREAD.mul_f64(unit));
                TickDecision::Wait
            }
            Err(_) => TickDecision::Check,
        }
    }

    /// Marks a check of any origin as running, so a tick does not queue another one behind it.
    pub(super) fn begin(&mut self) {
        self.running += 1;
    }

    /// Chooses the next check when a check of any origin ends, successful or not.
    ///
    /// A queued check is retried at the server's time, however far beyond the hourly interval;
    /// any other outcome restarts the interval. A failure does not shorten the interval: after a
    /// server outage every client comes back at its own pace instead of all at once.
    pub(super) fn finish(&mut self, now: SystemTime, unit: f64, outcome: CheckOutcome) {
        self.running = self.running.saturating_sub(1);
        let due = match outcome {
            CheckOutcome::Queued { retry_at } => retry_at,
            CheckOutcome::Settled => now + next_interval(unit),
        };
        self.schedule(now, due);
    }
}

/// Draws the interval to the next periodic check.
fn next_interval(unit: f64) -> Duration {
    CHECK_INTERVAL.mul_f64(INTERVAL_MIN_FACTOR + INTERVAL_FACTOR_SPREAD * unit)
}

/// Returns a uniform random number in `[0, 1)` from the operating system's generator.
///
/// The value only spreads timing, so a failing generator falls back to the middle of the range
/// instead of failing a check.
pub(super) fn random_unit() -> f64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0.5;
    }
    // The top 53 bits fill an f64 mantissa exactly, so every value is equally likely.
    (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const MINUTE: Duration = Duration::from_secs(60);

    fn epoch() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    /// The first check falls one to five minutes after start.
    #[test]
    fn first_check_is_spread_over_the_first_minutes() {
        let start = epoch();
        assert_eq!(
            [0.0, 0.5, 1.0].map(|unit| CheckTimer::starting_at(start, unit).next_due()),
            [start + MINUTE, start + 3 * MINUTE, start + 5 * MINUTE],
        );
    }

    /// A tick before the due time waits; the first tick at or after it checks.
    #[test]
    fn a_tick_checks_once_the_due_time_has_come() {
        let start = epoch();
        let mut timer = CheckTimer::starting_at(start, 0.0);
        assert_eq!(
            [
                timer.tick(start + Duration::from_secs(59), 0.5),
                timer.tick(start + MINUTE, 0.5),
                timer.tick(start + MINUTE + Duration::from_secs(90), 0.5),
            ],
            [TickDecision::Wait, TickDecision::Check, TickDecision::Check],
        );
    }

    /// Every settled check, of any origin and success, draws 48 to 72 minutes from its end.
    #[test]
    fn a_finished_check_draws_the_next_interval_from_its_end() {
        let end = epoch();
        let next_after = |unit| {
            let mut timer = CheckTimer::starting_at(end, 0.0);
            timer.begin();
            timer.finish(end, unit, CheckOutcome::Settled);
            timer.next_due()
        };
        assert_eq!(
            [next_after(0.0), next_after(0.5), next_after(1.0)],
            [end + 48 * MINUTE, end + 60 * MINUTE, end + 72 * MINUTE],
        );
    }

    /// While any check runs, a due tick does not start another one behind it.
    #[test]
    fn a_running_check_holds_back_the_tick() {
        let start = epoch();
        let mut timer = CheckTimer::starting_at(start, 0.0);
        timer.begin();
        let during = timer.tick(start + 2 * MINUTE, 0.5);
        timer.finish(start + 3 * MINUTE, 0.5, CheckOutcome::Settled);
        assert_eq!(
            (during, timer.next_due()),
            (TickDecision::Wait, start + 63 * MINUTE),
        );
    }

    /// A check slept through moves to a random point in the next five minutes instead of all
    /// clients that wake together checking at once.
    #[test]
    fn a_missed_check_is_spread_after_waking() {
        let start = epoch();
        let mut timer = CheckTimer::starting_at(start, 0.0);
        let woke = start + 8 * 60 * MINUTE;
        let decision = timer.tick(woke, 0.4);
        assert_eq!(
            (
                decision,
                timer.next_due(),
                timer.tick(woke + 2 * MINUTE, 0.9)
            ),
            (TickDecision::Wait, woke + 2 * MINUTE, TickDecision::Check),
        );
    }

    /// A clock set back by hours does not postpone checks by the same amount.
    #[test]
    fn a_clock_set_back_draws_a_fresh_interval() {
        let start = epoch();
        let mut timer = CheckTimer::starting_at(start, 0.0);
        let rewound = start - 24 * 60 * MINUTE;
        let decision = timer.tick(rewound, 0.5);
        assert_eq!(
            (decision, timer.next_due()),
            (TickDecision::Wait, rewound + 60 * MINUTE),
        );
    }

    /// Runs the ticks of `minutes` minutes from `from` and returns when a check started; each
    /// check ends at once with the next outcome from `outcomes`.
    fn checks_during(
        timer: &mut CheckTimer,
        from: SystemTime,
        minutes: u32,
        outcomes: &mut Vec<CheckOutcome>,
    ) -> Vec<SystemTime> {
        let mut checked = Vec::new();
        for minute in 0..=minutes {
            let now = from + MINUTE * minute;
            if timer.tick(now, 0.5) == TickDecision::Check {
                timer.begin();
                checked.push(now);
                let outcome = if outcomes.is_empty() {
                    CheckOutcome::Settled
                } else {
                    outcomes.remove(0)
                };
                timer.finish(now, 0.5, outcome);
            }
        }
        checked
    }

    /// A queue of six hours holds every periodic check back: the next check is the retry, once.
    #[test]
    fn a_queued_check_is_retried_at_the_servers_time_only() {
        let start = epoch();
        let mut timer = CheckTimer::starting_at(start, 0.0);
        timer.begin();
        let retry_at = start + 6 * 60 * MINUTE;
        timer.finish(start, 0.5, CheckOutcome::Queued { retry_at });
        let checked = checks_during(&mut timer, start, 6 * 60 + 47, &mut Vec::new());
        assert_eq!(checked, vec![retry_at]);
    }

    /// A retry that is not queued again resumes the interval; one queued again moves to its new
    /// retry time.
    #[test]
    fn a_retry_resumes_the_interval_or_moves_to_the_new_retry_time() {
        let start = epoch();
        let first_retry = start + 30 * MINUTE;
        let second_retry = first_retry + 4 * 60 * MINUTE;
        let run = |after_retry: CheckOutcome| {
            let mut timer = CheckTimer::starting_at(start, 0.0);
            timer.begin();
            timer.finish(
                start,
                0.5,
                CheckOutcome::Queued {
                    retry_at: first_retry,
                },
            );
            checks_during(&mut timer, start, 6 * 60, &mut vec![after_retry])
        };
        assert_eq!(
            [
                run(CheckOutcome::Settled),
                run(CheckOutcome::Queued {
                    retry_at: second_retry
                }),
            ],
            [
                vec![
                    first_retry,
                    first_retry + 60 * MINUTE,
                    first_retry + 120 * MINUTE,
                    first_retry + 180 * MINUTE,
                    first_retry + 240 * MINUTE,
                    first_retry + 300 * MINUTE,
                ],
                vec![first_retry, second_retry, second_retry + 60 * MINUTE],
            ],
        );
    }

    /// The generator stays within its documented range.
    #[test]
    fn random_unit_is_within_the_unit_interval() {
        assert!(
            (0..1000)
                .map(|_| random_unit())
                .all(|unit| (0.0..1.0).contains(&unit))
        );
    }
}
