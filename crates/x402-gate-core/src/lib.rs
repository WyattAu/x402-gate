//! `x402-gate-core` — the pure heart of the x402 paid-endpoint gate.
//!
//! Serve the estate's S1 artifacts as paid per-call endpoints for AI-agent
//! buyers (USDC on Base via the x402 protocol) and settle every paid call
//! into the estate ledger. This crate is io-lane 4: pure logic, no network,
//! no processes. The HTTP surface lives in `x402-gate-http`, the deployable
//! binary in `x402-gate`.
//!
//! # The ordering rule (the reason this crate exists)
//!
//! **Verify → settle → post → serve.** A payment that verified but did not
//! settle must never be served ([`ordering`]); a settlement that posted twice
//! is revenue that lies about itself ([`idempotency`]). Every other module
//! exists to keep those two guarantees cheap to honor.
//!
//! # Modules
//!
//! - [`currency_money`] — USDC fixed-point value types (6 dp, never floats).
//! - [`catalog`] — the product catalog as an `estate.data` envelope.
//! - [`flow`] — the 402 payment-required flow and its wire shapes.
//! - [`facilitator`] — the facilitator trait and the offline mock.
//! - [`posting`] — one settled call → one balanced journal entry.
//! - [`ordering`] — the gate pipeline that sequences everything above.
//! - [`idempotency`] — settlement-proof keys for replay-safe posting.
//! - [`ratelimit`] — per-buyer token bucket and daily ceiling.
//! - [`report`] — the weekly what-paid state and its markdown render.
//! - [`config`] — key-file secrets and gate settings.
//! - [`sink`] — the ledger sink trait plus the in-memory implementation.
//! - [`health`] — the health snapshot behind `/healthz`.

// Test code asserts invariants directly: unwrap/expect/panic stay available
// under cfg(test) only (estate precedent, axum-stack).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod catalog;
pub mod clock;
pub mod config;
pub mod currency_money;
pub mod facilitator;
pub mod flow;
pub mod health;
pub mod idempotency;
pub mod ordering;
pub mod posting;
pub mod ratelimit;
pub mod report;
pub mod sink;

#[cfg(feature = "roundhouse")]
pub mod facilitator_roundhouse;

#[cfg(feature = "pg")]
pub mod pg;

pub use catalog::{Catalog, CatalogError, Product, ProductId};
pub use clock::{Clock, FixedClock, SystemClock};
pub use config::{GateSettings, KeyFileError, KeysDir, SecretKeyNames, Secrets, SettingsError};
pub use currency_money::UsdcMinor;
pub use facilitator::{
    Facilitator, FacilitatorError, FacilitatorStatus, MockFacilitator, SettlementProof,
    VerifiedPayment,
};
pub use flow::{
    FlowError, PaymentHeader, PaymentPayload, PaymentRequirements, SettlementReceipt,
    X_PAYMENT_HEADER, X_PAYMENT_RESPONSE_HEADER, X402_VERSION,
};
pub use health::{ChainStatus, HealthSnapshot};
pub use idempotency::{ServeRecord, settlement_key};
pub use ordering::{ArtifactError, ArtifactLoader, Gate, GateOutcome, WeeklyRecorder};
pub use posting::{HOLDING_ACCOUNT, LEDGER_USDC, draft_settlement_entry, revenue_account};
pub use ratelimit::{RateDecision, RateLimiter, RateLimits};
pub use report::{IsoWeek, WeekStats, WeeklyError, WeeklySettlements};
pub use sink::{ChartClass, InMemoryLedger, LedgerSink, SinkError};

#[cfg(feature = "pg")]
pub use pg::PgLedgerSink;

/// The product preview field a catalog entry may carry; catalogs are public,
/// so previews are the marketing surface, not a free sample (REQ-10).
pub const MAX_PREVIEW_BYTES: usize = 4_096;
