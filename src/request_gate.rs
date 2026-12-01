//! Budget, spacing and deadline for every HTTP send attempt of one bounded
//! read-only operation. A client consults the installed gate at its only send
//! point, so retries, pages and ancestor reads are all counted.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// Why a gate stopped admitting requests. Once set it stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GateStop {
    Budget,
    Deadline,
    /// A rate limit remained after the client's own retries.
    RateLimited,
}

/// The request was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused;

pub(crate) struct RequestGate {
    limit: usize,
    interval: Duration,
    deadline: Instant,
    state: Mutex<State>,
}

struct State {
    attempts: usize,
    /// Requests the gate did not let out.
    refusals: usize,
    next: Instant,
    stop: Option<GateStop>,
    retry_after: Option<Duration>,
}

impl RequestGate {
    pub(crate) fn new(limit: usize, interval: Duration, deadline: Instant) -> Arc<Self> {
        Arc::new(Self {
            limit,
            interval,
            deadline,
            state: Mutex::new(State {
                attempts: 0,
                refusals: 0,
                next: Instant::now(),
                stop: None,
                retry_after: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until the next attempt may start, without counting one. Returns the
    /// time waited, which is not part of a request's own budget.
    pub(crate) fn pace(&self) -> Result<Duration, Refused> {
        let wait = {
            let mut state = self.state();
            let now = Instant::now();
            if state.stop.is_none() {
                if now >= self.deadline {
                    state.stop = Some(GateStop::Deadline);
                } else if state.attempts >= self.limit {
                    state.stop = Some(GateStop::Budget);
                }
            }
            if state.stop.is_some() {
                state.refusals += 1;
                return Err(Refused);
            }
            let wait = state.next.saturating_duration_since(now);
            if wait >= self.remaining() {
                state.stop = Some(GateStop::Deadline);
                state.refusals += 1;
                return Err(Refused);
            }
            wait
        };
        thread::sleep(wait);
        Ok(wait)
    }

    /// Count one send attempt that starts now. Returns the time left until the
    /// deadline, which bounds the request itself.
    pub(crate) fn admit(&self) -> Result<Duration, Refused> {
        self.pace()?;
        let remaining = self.remaining();
        let mut state = self.state();
        if remaining.is_zero() {
            state.stop = Some(GateStop::Deadline);
            state.refusals += 1;
            return Err(Refused);
        }
        state.attempts += 1;
        state.next = Instant::now() + self.interval;
        Ok(remaining)
    }

    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub(crate) fn stop_with(&self, stop: GateStop) {
        self.state().stop.get_or_insert(stop);
    }

    pub(crate) fn note_retry_after(&self, delay: Option<Duration>) {
        let mut state = self.state();
        state.retry_after = state.retry_after.max(delay);
    }

    pub(crate) fn stop(&self) -> Option<GateStop> {
        self.state().stop
    }

    pub(crate) fn attempts(&self) -> usize {
        self.state().attempts
    }

    pub(crate) fn refusals(&self) -> usize {
        self.state().refusals
    }

    pub(crate) fn retry_after(&self) -> Option<Duration> {
        self.state().retry_after
    }
}

/// The gate installed on one client, if any.
#[derive(Default)]
pub(crate) struct GateSlot(Mutex<Option<Arc<RequestGate>>>);

impl GateSlot {
    pub(crate) fn get(&self) -> Option<Arc<RequestGate>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Gate every send until the returned guard is dropped.
    pub(crate) fn install(&self, gate: Arc<RequestGate>) -> Installed<'_> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate);
        Installed(self)
    }
}

pub(crate) struct Installed<'a>(&'a GateSlot);

impl Drop for Installed<'_> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod send_path_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn the_budget_counts_attempts_and_stops_for_good() {
        let gate = RequestGate::new(2, Duration::ZERO, far());
        assert!(gate.admit().is_ok() && gate.admit().is_ok());
        // Using the whole budget is not yet a stop; asking for more is.
        assert_eq!(gate.stop(), None);
        assert_eq!(gate.admit(), Err(Refused));
        assert_eq!((gate.attempts(), gate.stop()), (2, Some(GateStop::Budget)));
    }

    #[test]
    fn attempts_are_spaced_and_the_deadline_is_never_waited_past() {
        let interval = Duration::from_millis(80);
        let gate = RequestGate::new(10, interval, far());
        let started = Instant::now();
        for _ in 0..3 {
            gate.admit().unwrap();
        }
        assert!(started.elapsed() >= 2 * interval);

        let deadline = Instant::now() + Duration::from_millis(200);
        let gate = RequestGate::new(10, Duration::from_secs(5), deadline);
        gate.admit().unwrap();
        // The spacing would end after the deadline, so it is not slept.
        let started = Instant::now();
        assert_eq!(gate.admit(), Err(Refused));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(
            (gate.attempts(), gate.stop()),
            (1, Some(GateStop::Deadline))
        );

        let gate = RequestGate::new(10, Duration::ZERO, Instant::now());
        assert_eq!(gate.admit(), Err(Refused));
        assert_eq!(
            (gate.attempts(), gate.stop()),
            (0, Some(GateStop::Deadline))
        );
    }

    #[test]
    fn a_remaining_rate_limit_refuses_later_requests() {
        let gate = RequestGate::new(10, Duration::ZERO, far());
        gate.note_retry_after(Some(Duration::from_secs(30)));
        gate.note_retry_after(None);
        gate.stop_with(GateStop::RateLimited);
        gate.stop_with(GateStop::Budget);
        assert_eq!(gate.admit(), Err(Refused));
        assert_eq!(gate.stop(), Some(GateStop::RateLimited));
        assert_eq!(gate.retry_after(), Some(Duration::from_secs(30)));
    }
}
