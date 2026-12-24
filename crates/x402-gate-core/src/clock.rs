//! The gate's clock, injectable so money math and rate windows are testable.
//!
//! Tests use [`FixedClock`]; the binary uses [`SystemClock`]. Nothing in the
//! core reads wall time directly — a rate limiter or ISO-week key that peeks
//! at `SystemTime` behind the tests' back is a flaky test wearing a comment.

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{DateTime, Utc};

/// Where the gate reads time from.
pub trait Clock: Send + Sync {
    /// The current UTC instant.
    fn now_utc(&self) -> DateTime<Utc>;
}

/// The real wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        DateTime::<Utc>::from_timestamp(now, 0).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }
}

/// A clock frozen at construction — for tests and deterministic renders.
///
/// Interior-mutable so a test can advance time through a shared `Arc`.
#[derive(Debug)]
pub struct FixedClock {
    instant: std::sync::Mutex<DateTime<Utc>>,
}

impl FixedClock {
    /// Freeze the clock at `instant`.
    #[must_use]
    pub fn at(instant: DateTime<Utc>) -> Self {
        Self {
            instant: std::sync::Mutex::new(instant),
        }
    }

    /// Move the frozen instant forward by `secs`.
    pub fn advance_seconds(&self, secs: i64) {
        let mut instant = match self.instant.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *instant += chrono::Duration::seconds(secs);
    }
}

impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *match self.instant.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl fmt::Display for FixedClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fixed({})", Clock::now_utc(self).to_rfc3339())
    }
}

/// Convenience: wrap any clock in an `Arc`.
#[must_use]
pub fn arc_clock(clock: impl Clock + 'static) -> Arc<dyn Clock> {
    Arc::new(clock)
}
