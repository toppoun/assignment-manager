//! Reporting for Notion requests that give up after rate limiting.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// A rate limit that the client's own retries did not get past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// The delay the service asked for in that answer, if any.
    pub retry_after: Option<Duration>,
    /// The service said that retrying will not help.
    pub blocked: bool,
}

/// The unresolved rate limits of one client, readable after the client is gone.
/// A limit that a retry got past is never recorded. It is for reporting only:
/// no product decision depends on it.
#[derive(Debug, Clone, Default)]
pub struct RateLimitRecord(Arc<Mutex<Option<RateLimit>>>);

impl RateLimitRecord {
    pub fn get(&self) -> Option<RateLimit> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Several unresolved limits keep the longest delay, so that no service is
    /// asked again earlier than it said.
    pub(crate) fn note(&self, limit: RateLimit) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let earlier = slot.unwrap_or(limit);
        *slot = Some(RateLimit {
            retry_after: earlier.retry_after.max(limit.retry_after),
            blocked: earlier.blocked || limit.blocked,
        });
    }
}

#[cfg(test)]
mod limit_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_limits_keep_the_longest_delay() {
        let record = RateLimitRecord::default();
        let shared = record.clone();
        let limit = |seconds: Option<u64>, blocked| RateLimit {
            retry_after: seconds.map(Duration::from_secs),
            blocked,
        };
        assert_eq!(shared.get(), None);
        record.note(limit(Some(30), false));
        record.note(limit(None, false));
        assert_eq!(shared.get(), Some(limit(Some(30), false)));
        record.note(limit(Some(5), true));
        assert_eq!(shared.get(), Some(limit(Some(30), true)));
    }
}
