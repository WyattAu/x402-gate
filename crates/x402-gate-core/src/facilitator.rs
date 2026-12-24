//! The facilitator abstraction (REQ-3) and the offline [`MockFacilitator`].
//!
//! Verification and settlement are always delegated: the gate is not a
//! facilitator. The [`Facilitator`] trait is the seam — the configured
//! default targets the Roundhouse Base mainnet facilitator (behind the
//! non-default `roundhouse` feature, [`crate::facilitator_roundhouse`]),
//! while the mock ships in-crate and is the only facilitator reachable in
//! tests and CI. No unit test ever touches the network.

use async_trait::async_trait;
use serde::Deserialize;

use crate::flow::PaymentHeader;
use crate::flow::PaymentRequirements;

/// Why a facilitator call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FacilitatorError {
    /// The payment proof did not verify.
    #[error("verify rejected: {reason}")]
    VerifyFailed {
        /// The facilitator's rejection reason.
        reason: String,
    },
    /// The payment verified but settlement did not go through.
    #[error("settle rejected: {reason}")]
    SettleFailed {
        /// The facilitator's failure reason.
        reason: String,
    },
    /// The facilitator could not be reached or answered malformed.
    #[error("facilitator transport failed: {detail}")]
    Transport {
        /// What went wrong on the wire.
        detail: String,
    },
}

/// What a facilitator attested about a payment after `verify`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPayment {
    /// The buyer wallet address (metering key, report dimension).
    pub payer: String,
    /// The amount the facilitator attested, USDC minor units.
    pub amount_minor: u64,
    /// The resource the payment targets.
    pub resource: String,
    /// The payment nonce, carried into the settlement proof.
    pub nonce: String,
}

/// What a facilitator returned after `settle`: the settlement reference that
/// becomes the ledger memo and the idempotency key input (REQ-3, REQ-7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementProof {
    /// The settlement reference (on-chain tx hash or facilitator receipt id).
    pub reference: String,
    /// The buyer wallet address.
    pub payer: String,
    /// The settled amount, USDC minor units.
    pub amount_minor: u64,
    /// The resource the settlement bought.
    pub resource: String,
    /// The payment nonce the settlement consumed.
    pub nonce: String,
}

impl SettlementProof {
    /// Deterministic bytes feeding [`crate::idempotency`]'s key derivation:
    /// identical proofs derive identical keys, always.
    #[must_use]
    pub fn canonical_bytes(&self) -> Vec<u8> {
        format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
            self.reference, self.payer, self.amount_minor, self.resource, self.nonce
        )
        .into_bytes()
    }
}

/// Facilitator reachability, surfaced on `/healthz` (REQ-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FacilitatorStatus {
    /// The facilitator answered its discovery/health probe.
    Reachable,
    /// The facilitator answered but reported unhealthy.
    Unreachable {
        /// The reported detail.
        detail: String,
    },
    /// No probe was made (e.g. the mock in a unit test).
    Unknown,
}

/// The facilitator seam: verify a payment's proof, then settle it.
///
/// Two calls, in that order — the gate's settle-before-serve rule (REQ-5)
/// depends on `settle` being the only path to a [`SettlementProof`].
#[async_trait]
pub trait Facilitator: Send + Sync {
    /// Verify a payment payload against the requirements it answers.
    ///
    /// # Errors
    ///
    /// [`FacilitatorError::VerifyFailed`] when the proof is invalid,
    /// [`FacilitatorError::Transport`] when the facilitator is unreachable.
    async fn verify(
        &self,
        payment: &PaymentHeader,
        requirements: &PaymentRequirements,
    ) -> Result<VerifiedPayment, FacilitatorError>;

    /// Settle a verified payment and return the settlement proof.
    ///
    /// # Errors
    ///
    /// [`FacilitatorError::SettleFailed`] when settlement does not go
    /// through, [`FacilitatorError::Transport`] on wire failures.
    async fn settle(&self, verified: &VerifiedPayment)
    -> Result<SettlementProof, FacilitatorError>;

    /// Probe the facilitator for health. Defaults to [`FacilitatorStatus::Unknown`].
    async fn health(&self) -> FacilitatorStatus {
        FacilitatorStatus::Unknown
    }
}

/// The behavior script of a [`MockFacilitator`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Behavior {
    Accept,
    Reject(String),
}

/// The in-crate facilitator every test and CI run uses — no network.
#[derive(Debug)]
pub struct MockFacilitator {
    verify_behavior: Behavior,
    settle_behavior: Behavior,
    verify_calls: std::sync::atomic::AtomicU64,
    settle_calls: std::sync::atomic::AtomicU64,
}

impl Default for MockFacilitator {
    fn default() -> Self {
        Self {
            verify_behavior: Behavior::Accept,
            settle_behavior: Behavior::Accept,
            verify_calls: std::sync::atomic::AtomicU64::new(0),
            settle_calls: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl MockFacilitator {
    /// A mock that accepts and settles everything it is asked to.
    #[must_use]
    pub fn accepting() -> Self {
        Self::default()
    }

    /// A mock whose `verify` always rejects with `reason`.
    #[must_use]
    pub fn rejecting_verify(reason: impl Into<String>) -> Self {
        Self {
            verify_behavior: Behavior::Reject(reason.into()),
            settle_behavior: Behavior::Accept,
            verify_calls: std::sync::atomic::AtomicU64::new(0),
            settle_calls: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// A mock whose `settle` always fails with `reason` — the REQ-5 oracle
    /// driver: verify passes, settle errs, nothing is served or posted.
    #[must_use]
    pub fn failing_settle(reason: impl Into<String>) -> Self {
        Self {
            verify_behavior: Behavior::Accept,
            settle_behavior: Behavior::Reject(reason.into()),
            verify_calls: std::sync::atomic::AtomicU64::new(0),
            settle_calls: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// How many times `verify` ran.
    #[must_use]
    pub fn verify_calls(&self) -> u64 {
        self.verify_calls.load(std::sync::atomic::Ordering::Acquire)
    }

    /// How many times `settle` ran.
    #[must_use]
    pub fn settle_calls(&self) -> u64 {
        self.settle_calls.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[async_trait]
impl Facilitator for MockFacilitator {
    async fn verify(
        &self,
        payment: &PaymentHeader,
        requirements: &PaymentRequirements,
    ) -> Result<VerifiedPayment, FacilitatorError> {
        self.verify_calls
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Behavior::Reject(reason) = &self.verify_behavior {
            return Err(FacilitatorError::VerifyFailed {
                reason: reason.clone(),
            });
        }
        // The mock attests the declared amount and the requirements' resource:
        // the gate's own wrong-amount check (REQ-2) is what catches a buyer
        // declaring less than the price, so the mock must not pre-correct it.
        Ok(VerifiedPayment {
            payer: payment.parsed.payer.clone(),
            amount_minor: payment.parsed.declared_amount_minor,
            resource: requirements.resource.clone(),
            nonce: payment.parsed.nonce.clone(),
        })
    }

    async fn settle(
        &self,
        verified: &VerifiedPayment,
    ) -> Result<SettlementProof, FacilitatorError> {
        self.settle_calls
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Behavior::Reject(reason) = &self.settle_behavior {
            return Err(FacilitatorError::SettleFailed {
                reason: reason.clone(),
            });
        }
        // Deterministic reference: same nonce + payer → same proof bytes →
        // same idempotency key, which is what REQ-7's replay test needs.
        Ok(SettlementProof {
            reference: format!("mock-tx-{}-{}", verified.payer, verified.nonce),
            payer: verified.payer.clone(),
            amount_minor: verified.amount_minor,
            resource: verified.resource.clone(),
            nonce: verified.nonce.clone(),
        })
    }

    async fn health(&self) -> FacilitatorStatus {
        FacilitatorStatus::Reachable
    }
}

/// The x402 facilitator response body this gate understands.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FacilitatorVerifyResponse {
    /// Whether the payment verified.
    #[serde(rename = "isValid")]
    pub is_valid: bool,
    /// Why verification failed, when it did.
    #[serde(default)]
    pub invalid_reason: Option<String>,
    /// The attested payer, when the facilitator reports one.
    #[serde(default)]
    pub payer: Option<String>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::flow::PaymentPayload;

    fn header(payer: &str, amount: u64) -> PaymentHeader {
        let parsed = PaymentPayload {
            scheme: "exact".to_string(),
            payer: payer.to_string(),
            declared_amount_minor: amount,
            nonce: "n-1".to_string(),
            signature: "0xsig".to_string(),
            resource: "/artifact/digest.weekly".to_string(),
        };
        PaymentHeader {
            raw: serde_json::json!({"payer": payer}),
            parsed,
        }
    }

    fn requirements() -> PaymentRequirements {
        crate::flow::requirements_for(
            &crate::catalog::Product {
                id: crate::catalog::ProductId::parse("digest.weekly").expect("valid"),
                title: "Weekly digest".to_string(),
                price_minor: 50_000,
                artifact_path: "digests/weekly.json".to_string(),
                preview: None,
            },
            "/artifact/digest.weekly",
            "0xreceiver",
            "0xusdc",
            "https://fac.example",
        )
    }

    #[tokio::test]
    async fn mock_attests_declared_amount_and_proves_deterministically() {
        let mock = MockFacilitator::accepting();
        let verified = mock
            .verify(&header("0xabc", 50_000), &requirements())
            .await
            .expect("verifies");
        assert_eq!(verified.payer, "0xabc");
        assert_eq!(verified.amount_minor, 50_000);

        let proof = mock.settle(&verified).await.expect("settles");
        assert_eq!(proof.reference, "mock-tx-0xabc-n-1");

        // Same payment → same proof bytes → same idempotency key (REQ-7).
        let verified2 = mock
            .verify(&header("0xabc", 50_000), &requirements())
            .await
            .expect("verifies");
        let proof2 = mock.settle(&verified2).await.expect("settles");
        assert_eq!(proof.canonical_bytes(), proof2.canonical_bytes());
        assert_eq!(mock.settle_calls(), 2);
    }

    #[tokio::test]
    async fn failing_settle_is_named() {
        let mock = MockFacilitator::failing_settle("insufficient funds");
        let verified = mock
            .verify(&header("0xabc", 50_000), &requirements())
            .await
            .expect("verify passes");
        let err = mock.settle(&verified).await.expect_err("settle fails");
        assert!(matches!(err, FacilitatorError::SettleFailed { .. }));
        assert_eq!(err.to_string(), "settle rejected: insufficient funds");
    }

    #[test]
    fn verify_response_parses_wire_shape() {
        let body = r#"{"isValid": true, "payer": "0xabc"}"#;
        let parsed: FacilitatorVerifyResponse = serde_json::from_str(body).expect("parses");
        assert!(parsed.is_valid);
        assert_eq!(parsed.payer.as_deref(), Some("0xabc"));
    }
}
