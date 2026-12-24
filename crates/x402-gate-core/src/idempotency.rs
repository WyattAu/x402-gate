//! Idempotent payment→ledger postings (REQ-7).
//!
//! Retries and facilitator redeliveries must not double-post: the
//! idempotency key is `IdempotencyKey::derive("x402gate.settlement",
//! settlement_proof_bytes)` ([`settlement_key`]), and the posting runs
//! through `idempotency-kit`'s [`idempotency_kit::IdempotencyExecutor`]
//! with a [`idempotency_kit::MemoryStore`] in tests and a redis store in
//! production. A replayed settlement returns the original outcome without
//! re-posting.

use idempotency_kit::IdempotencyError;
use idempotency_kit::IdempotencyKey;
use serde::Deserialize;
use serde::Serialize;

use crate::facilitator::SettlementProof;
use crate::flow::SettlementReceipt;

/// The idempotency scope every settlement key derives under.
pub const SETTLEMENT_SCOPE: &str = "x402gate.settlement";

/// Why idempotency bookkeeping failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdempotencySetupError {
    /// Key derivation failed (hashing) or the recorded outcome was corrupt.
    #[error("idempotency setup failed: {0}")]
    Setup(String),
}

impl From<IdempotencyError> for IdempotencySetupError {
    fn from(err: IdempotencyError) -> Self {
        Self::Setup(err.to_string())
    }
}

/// Derive the settlement idempotency key from a proof's canonical bytes.
///
/// # Errors
///
/// [`IdempotencySetupError`] when the hash cannot be derived.
pub fn settlement_key(proof: &SettlementProof) -> Result<IdempotencyKey, IdempotencySetupError> {
    IdempotencyKey::derive(SETTLEMENT_SCOPE, &proof.canonical_bytes())
        .map_err(IdempotencySetupError::from)
}

/// The recorded outcome of a settled, posted call — what a replay gets back
/// instead of a second posting and a second metered call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServeRecord {
    /// The product that was served.
    pub product_id: String,
    /// The posted ledger entry id (`x402-<reference>`).
    pub entry_id: String,
    /// The price that settled, USDC minor units.
    pub price_minor: u64,
    /// The receipt the original caller saw.
    pub receipt: SettlementReceipt,
}

/// Serialize a record for the idempotency store.
#[must_use]
pub fn record_bytes(record: &ServeRecord) -> Vec<u8> {
    serde_json::to_vec(record).unwrap_or_else(|_| Vec::new())
}

/// Parse a recorded outcome.
///
/// # Errors
///
/// [`IdempotencySetupError`] when the bytes are not a valid record.
pub fn parse_record(bytes: &[u8]) -> Result<ServeRecord, IdempotencySetupError> {
    serde_json::from_slice(bytes)
        .map_err(|e| IdempotencySetupError::Setup(format!("recorded outcome is corrupt: {e}")))
}

/// A fresh in-memory idempotency store behind the store trait — the test
/// composition root (`x402-gate-http`'s oracle tests and CI); production
/// wires the redis store in the binary.
#[must_use]
pub fn memory_idempotency_store() -> std::sync::Arc<dyn idempotency_kit::IdempotencyStore> {
    std::sync::Arc::new(idempotency_kit::MemoryStore::new())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn proof(reference: &str) -> SettlementProof {
        SettlementProof {
            reference: reference.to_string(),
            payer: "0xabc".to_string(),
            amount_minor: 50_000,
            resource: "/artifact/digest.weekly".to_string(),
            nonce: "n-1".to_string(),
        }
    }

    #[test]
    fn same_proof_derives_same_key() {
        let a = settlement_key(&proof("tx-1")).expect("derives");
        let b = settlement_key(&proof("tx-1")).expect("derives");
        assert_eq!(a.hex(), b.hex());
        let c = settlement_key(&proof("tx-2")).expect("derives");
        assert_ne!(a.hex(), c.hex());
        // The scope is stamped on the key, never derived into silence.
        assert_eq!(a.scope(), SETTLEMENT_SCOPE);
    }

    #[test]
    fn records_roundtrip_and_corruption_is_named() {
        let record = ServeRecord {
            product_id: "digest.weekly".to_string(),
            entry_id: "x402-tx-1".to_string(),
            price_minor: 50_000,
            receipt: SettlementReceipt {
                reference: "tx-1".to_string(),
                network: "base-mainnet".to_string(),
                payer: "0xabc".to_string(),
            },
        };
        let bytes = record_bytes(&record);
        assert_eq!(parse_record(&bytes).expect("parses"), record);
        assert!(parse_record(b"garbage").is_err());
    }
}
