//! Per-buyer rate limits (REQ-10): a token-bucket per payer wallet plus a
//! hard daily ceiling as the runaway-buyer stop.
//!
//! Defaults: 30 paid calls/minute, 500/day. Beyond the minute bucket the
//! buyer gets `429` + `Retry-After`; beyond the daily ceiling the same,
//! with the retry window running to UTC midnight. There is no free tier in
//! v1 — the only unauthenticated endpoints are `GET /catalog`, `GET
//! /healthz`, and the 402s themselves.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;

use chrono::DateTime;
use chrono::Utc;

use crate::clock::Clock;

/// The limit configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateLimits {
    /// Paid calls per buyer per minute (token bucket refills each minute).
    #[serde(default = "default_per_minute")]
    pub per_minute: u32,
    /// Paid calls per buyer per UTC day (hard runaway ceiling).
    #[serde(default = "default_per_day")]
    pub per_day: u32,
}

fn default_per_minute() -> u32 {
    30
}

fn default_per_day() -> u32 {
    500
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            per_minute: default_per_minute(),
            per_day: default_per_day(),
        }
    }
}

/// The outcome of a rate-limit check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateDecision {
    /// Under both limits; the call may proceed (and was counted).
    Allowed,
    /// Over a limit; retry after this many seconds (always ≥ 1).
    Limited {
        /// Seconds until the buyer may retry.
        retry_after_secs: u64,
    },
}

impl RateDecision {
    /// The `Retry-After` value, floored at 1 second.
    #[must_use]
    pub fn retry_after_secs(self) -> u64 {
        match self {
            Self::Allowed => 0,
            Self::Limited { retry_after_secs } => retry_after_secs.max(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WalletWindow {
    minute_index: i64,
    minute_count: u32,
    day_key: String,
    day_count: u32,
}

/// The limiter: per-buyer state keyed by payer wallet address.
pub struct RateLimiter {
    limits: RateLimits,
    clock: Arc<dyn Clock>,
    buckets: Mutex<BTreeMap<String, WalletWindow>>,
}

impl RateLimiter {
    /// Build a limiter over `limits` reading time from `clock`.
    #[must_use]
    pub fn new(limits: RateLimits, clock: Arc<dyn Clock>) -> Self {
        Self {
            limits,
            clock,
            buckets: Mutex::new(BTreeMap::new()),
        }
    }

    /// Check the buyer's windows and count this call.
    ///
    /// Counting happens here — before settlement — so a buyer cannot spend
    /// facilitator latency past their own budget; failed settlements have
    /// already counted, which is the anti-abuse direction.
    pub fn check_and_record(&self, payer: &str) -> RateDecision {
        let now = self.clock.now_utc();
        let minute_index = now.timestamp().div_euclid(60);
        let day_key = day_of(&now);
        let mut buckets = match self.buckets.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let window = buckets.entry(payer.to_string()).or_insert(WalletWindow {
            minute_index,
            minute_count: 0,
            day_key: day_key.clone(),
            day_count: 0,
        });
        // Window rollovers.
        if window.minute_index != minute_index {
            window.minute_index = minute_index;
            window.minute_count = 0;
        }
        if window.day_key != day_key {
            window.day_key.clone_from(&day_key);
            window.day_count = 0;
        }
        // Minute bucket.
        if window.minute_count + 1 > self.limits.per_minute {
            let secs_into_minute = now.timestamp().rem_euclid(60);
            return RateDecision::Limited {
                retry_after_secs: u64::try_from(60 - secs_into_minute).unwrap_or(1),
            };
        }
        // Daily ceiling.
        if window.day_count + 1 > self.limits.per_day {
            let secs = secs_until_midnight(&now);
            return RateDecision::Limited {
                retry_after_secs: secs,
            };
        }
        window.minute_count += 1;
        window.day_count += 1;
        RateDecision::Allowed
    }
}

fn day_of(now: &DateTime<Utc>) -> String {
    now.format("%Y-%m-%d").to_string()
}

fn secs_until_midnight(now: &DateTime<Utc>) -> u64 {
    let next_midnight = (now.date_naive().succ_opt())
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|d| d.and_utc());
    match next_midnight {
        Some(next) => u64::try_from((next - *now).num_seconds()).unwrap_or(1),
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;

    fn clock_at(seconds: i64) -> FixedClock {
        FixedClock::at(DateTime::<Utc>::from_timestamp(seconds, 0).expect("valid"))
    }

    #[test]
    fn the_31st_call_in_a_minute_is_limited_with_retry_after_at_least_one() {
        let clock = Arc::new(clock_at(1_800)); // 00:30:00 UTC
        let limiter = RateLimiter::new(RateLimits::default(), clock.clone());
        for _ in 0..30 {
            assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        }
        let decision = limiter.check_and_record("0xabc");
        assert!(matches!(decision, RateDecision::Limited { .. }));
        assert!(decision.retry_after_secs() >= 1);
    }

    #[test]
    fn buckets_are_per_buyer() {
        let clock = Arc::new(clock_at(0));
        let limiter = RateLimiter::new(RateLimits::default(), clock);
        for _ in 0..30 {
            assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        }
        // A different wallet is not blocked by 0xabc's bucket.
        assert_eq!(limiter.check_and_record("0xdef"), RateDecision::Allowed);
    }

    #[test]
    fn minute_window_refills_and_counts_restart() {
        let clock = Arc::new(clock_at(0));
        let limiter = RateLimiter::new(RateLimits::default(), clock.clone());
        for _ in 0..30 {
            assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        }
        assert!(matches!(
            limiter.check_and_record("0xabc"),
            RateDecision::Limited { .. }
        ));
        // Cross into the next minute: the bucket refills.
        clock.advance_seconds(60);
        assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
    }

    #[test]
    fn daily_ceiling_stops_the_runaway_buyer() {
        let clock = Arc::new(clock_at(0));
        let limiter = RateLimiter::new(
            RateLimits {
                per_minute: 500,
                per_day: 2,
            },
            clock,
        );
        assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        let decision = limiter.check_and_record("0xabc");
        assert!(matches!(decision, RateDecision::Limited { .. }));
        // Retry window runs to UTC midnight (86_400 here).
        assert_eq!(decision.retry_after_secs(), 86_400);
    }

    #[test]
    fn daily_window_resets_at_midnight() {
        let clock = Arc::new(clock_at(0));
        let limiter = RateLimiter::new(
            RateLimits {
                per_minute: 500,
                per_day: 1,
            },
            clock.clone(),
        );
        assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
        assert!(matches!(
            limiter.check_and_record("0xabc"),
            RateDecision::Limited { .. }
        ));
        clock.advance_seconds(86_400);
        assert_eq!(limiter.check_and_record("0xabc"), RateDecision::Allowed);
    }
}
