//! The health snapshot behind `/healthz` (REQ-11).
//!
//! Green means: catalog hash known, ledger chain last verified unbroken,
//! facilitator reachable. Anything else is non-green so the fleet watchdog
//! restarts the stack — settlement is T3: a silent break is worse than
//! downtime.

use crate::facilitator::FacilitatorStatus;

/// Ledger hash-chain status (last verification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainStatus {
    /// The last nightly walk found the chain intact.
    Verified {
        /// How many entries chained cleanly.
        chained: usize,
        /// When the walk ran (RFC3339).
        checked_at: String,
    },
    /// No verification has run (fresh deploy, or the pg feature is not
    /// compiled in).
    Unknown,
    /// The last walk found a break — pages loudly, serves nothing green.
    Broken {
        /// The break detail.
        detail: String,
    },
}

/// One `/healthz` snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSnapshot {
    /// Stable catalog content hash.
    pub catalog_hash: String,
    /// Ledger chain status.
    pub chain: ChainStatus,
    /// Facilitator reachability.
    pub facilitator: FacilitatorStatus,
}

impl HealthSnapshot {
    /// Green only when the chain verified clean and the facilitator is
    /// reachable.
    #[must_use]
    pub fn healthy(&self) -> bool {
        matches!(self.chain, ChainStatus::Verified { .. })
            && matches!(self.facilitator, FacilitatorStatus::Reachable)
    }

    /// The JSON body `/healthz` renders.
    #[must_use]
    pub fn body(&self) -> serde_json::Value {
        serde_json::json!({
            "status": if self.healthy() { "healthy" } else { "unhealthy" },
            "catalog_hash": self.catalog_hash,
            "ledger_chain": match &self.chain {
                ChainStatus::Verified { chained, checked_at } => serde_json::json!({
                    "state": "verified",
                    "chained": chained,
                    "checked_at": checked_at,
                }),
                ChainStatus::Unknown => serde_json::json!({ "state": "unknown" }),
                ChainStatus::Broken { detail } => serde_json::json!({
                    "state": "broken",
                    "detail": detail,
                }),
            },
            "facilitator": match &self.facilitator {
                FacilitatorStatus::Reachable => serde_json::json!({ "state": "reachable" }),
                FacilitatorStatus::Unreachable { detail } => serde_json::json!({
                    "state": "unreachable",
                    "detail": detail,
                }),
                FacilitatorStatus::Unknown => serde_json::json!({ "state": "unknown" }),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn green_requires_chain_and_facilitator() {
        let green = HealthSnapshot {
            catalog_hash: "blake3:abc".to_string(),
            chain: ChainStatus::Verified {
                chained: 10,
                checked_at: "2026-12-24T00:00:00Z".to_string(),
            },
            facilitator: FacilitatorStatus::Reachable,
        };
        assert!(green.healthy());
        assert_eq!(
            green.body().get("status"),
            Some(&serde_json::Value::from("healthy"))
        );

        let broken = HealthSnapshot {
            chain: ChainStatus::Broken {
                detail: "hash mismatch at version 7".to_string(),
            },
            ..green.clone()
        };
        assert!(!broken.healthy());
        assert_eq!(
            broken.body().pointer("/ledger_chain/state"),
            Some(&serde_json::Value::from("broken"))
        );

        let unknown_facilitator = HealthSnapshot {
            facilitator: FacilitatorStatus::Unknown,
            ..green
        };
        assert!(!unknown_facilitator.healthy());
    }
}
