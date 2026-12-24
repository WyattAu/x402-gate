//! The gate pipeline: verify → settle → post → serve (REQ-5).
//!
//! Serving on a payment that verified but did not settle is a remote content
//! API that lies about its revenue; the gate refuses. A settlement that
//! verifies but fails to settle returns a 402 with reason `settlement_failed`
//! and posts nothing — and, per the oracle, the artifact bytes are never even
//! read. Replays of an already-settled proof return the original outcome via
//! [`crate::idempotency`] without re-posting or re-metering (REQ-7).

use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;
use idempotency_kit::IdempotencyExecutor;
use idempotency_kit::IdempotencyStore;
use tracing::warn;

use crate::catalog::Catalog;
use crate::catalog::Product;
use crate::catalog::ProductId;
use crate::clock::Clock;
use crate::facilitator::Facilitator;
use crate::facilitator::SettlementProof;
use crate::flow::FlowError;
use crate::flow::PaymentHeader;
use crate::flow::PaymentRequirements;
use crate::flow::SettlementReceipt;
use crate::flow::free_receipt;
use crate::flow::payment_required_body;
use crate::flow::requirements_for;
use crate::idempotency::ServeRecord;
use crate::idempotency::parse_record;
use crate::idempotency::record_bytes;
use crate::idempotency::settlement_key;
use crate::posting::draft_settlement_entry;
use crate::ratelimit::RateDecision;
use crate::ratelimit::RateLimiter;
use crate::report::IsoWeek;
use crate::report::WeeklySettlements;
use crate::sink::LedgerSink;
use crate::sink::SinkError;

/// What the HTTP layer must render for one request.
#[derive(Debug, Clone, PartialEq)]
pub enum GateOutcome {
    /// HTTP 402 — pay first (or fix the reason and retry).
    PaymentRequired {
        /// The requirements answering this product.
        requirements: PaymentRequirements,
        /// Why a retry failed, when one was attempted.
        error: Option<FlowError>,
    },
    /// HTTP 200 — the artifact bytes, plus the receipt.
    Served {
        /// The artifact body.
        artifact: Vec<u8>,
        /// The settlement receipt.
        receipt: SettlementReceipt,
        /// Whether this was an idempotent replay of an earlier settlement.
        replayed: bool,
    },
    /// HTTP 429 — the buyer is over their limits.
    RateLimited {
        /// Seconds the buyer must wait (always ≥ 1).
        retry_after_secs: u64,
    },
    /// HTTP 404 — no such product in the catalog.
    UnknownProduct {
        /// The id that was asked for.
        product_id: String,
    },
}

impl GateOutcome {
    /// The HTTP status this outcome maps to.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::PaymentRequired { .. } => 402,
            Self::Served { .. } => 200,
            Self::RateLimited { .. } => 429,
            Self::UnknownProduct { .. } => 404,
        }
    }

    /// The 402 JSON body, when this is a payment-required outcome.
    #[must_use]
    pub fn body(&self) -> serde_json::Value {
        match self {
            Self::PaymentRequired {
                requirements,
                error,
            } => payment_required_body(requirements, error.as_ref()),
            Self::RateLimited { retry_after_secs } => serde_json::json!({
                "error": "rate_limited",
                "retry_after": retry_after_secs,
            }),
            Self::UnknownProduct { product_id } => serde_json::json!({
                "error": "unknown_product",
                "product_id": product_id,
            }),
            Self::Served { receipt, .. } => serde_json::json!({ "receipt": receipt }),
        }
    }
}

/// Where the gate reads artifact bytes from. The pipeline calls this only
/// after settle+post succeed — that ordering is what the REQ-5 oracle proves.
pub trait ArtifactLoader: Send + Sync {
    /// Load the artifact bytes for one product.
    ///
    /// # Errors
    ///
    /// [`ArtifactError`] with a reason when the bytes cannot be read.
    fn load(&self, product: &Product) -> Result<Vec<u8>, ArtifactError>;
}

/// Why artifact bytes could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArtifactError {
    /// The loader's named reason.
    #[error("artifact read failed: {0}")]
    Unreadable(String),
}

/// The weekly-report recorder: in-memory state plus its persisted envelope.
#[derive(Debug)]
pub struct WeeklyRecorder {
    state: std::sync::Mutex<WeeklySettlements>,
    path: Option<std::path::PathBuf>,
}

impl WeeklyRecorder {
    /// Record into the given state, persisting to `path` when set.
    #[must_use]
    pub fn new(state: WeeklySettlements, path: Option<std::path::PathBuf>) -> Self {
        Self {
            state: std::sync::Mutex::new(state),
            path,
        }
    }

    /// Fold one settlement in (idempotent per reference) and persist.
    ///
    /// # Errors
    ///
    /// Persistence failure text when the envelope write fails.
    fn record(
        &self,
        product_id: &ProductId,
        proof: &SettlementProof,
        at: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let fresh = state.record(product_id, proof, at);
        if let Some(path) = &self.path {
            let stamp = at.to_rfc3339();
            state
                .save_with_stamp(path, &stamp)
                .map_err(|e| e.to_string())?;
        }
        Ok(fresh)
    }

    /// The state for report rendering (the bin's `render-report` path).
    #[must_use]
    pub fn snapshot(&self) -> WeeklySettlements {
        match self.state.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// The current week key.
    #[must_use]
    pub fn current_week(&self, clock: &dyn Clock) -> IsoWeek {
        IsoWeek::containing(clock.now_utc())
    }
}

/// The gate: everything the pipeline needs, wired and immutable.
pub struct Gate {
    catalog: Catalog,
    pay_to: String,
    usdc_asset: String,
    facilitator_url: String,
    facilitator: Arc<dyn Facilitator>,
    sink: Arc<dyn LedgerSink>,
    idem: Arc<dyn IdempotencyStore>,
    limiter: Arc<RateLimiter>,
    weekly: Arc<WeeklyRecorder>,
    clock: Arc<dyn Clock>,
    loader: Arc<dyn ArtifactLoader>,
    idem_ttl_secs: u64,
}

impl Gate {
    /// Wire a gate from its parts.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        catalog: Catalog,
        pay_to: String,
        usdc_asset: String,
        facilitator_url: String,
        facilitator: Arc<dyn Facilitator>,
        sink: Arc<dyn LedgerSink>,
        idem: Arc<dyn IdempotencyStore>,
        limiter: Arc<RateLimiter>,
        weekly: Arc<WeeklyRecorder>,
        clock: Arc<dyn Clock>,
        loader: Arc<dyn ArtifactLoader>,
        idem_ttl_secs: u64,
    ) -> Self {
        Self {
            catalog,
            pay_to,
            usdc_asset,
            facilitator_url,
            facilitator,
            sink,
            idem,
            limiter,
            weekly,
            clock,
            loader,
            idem_ttl_secs,
        }
    }

    /// The catalog, for the public `/catalog` endpoint.
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Ensure the chart accounts for holding + every product's revenue
    /// account exist (call once at startup).
    ///
    /// # Errors
    ///
    /// Sink backend failures.
    pub async fn prepare_chart(&self) -> Result<(), SinkError> {
        self.sink
            .ensure_account(
                crate::posting::HOLDING_ACCOUNT,
                "x402 USDC holding",
                crate::sink::ChartClass::Asset,
            )
            .await?;
        for product in self.catalog.products() {
            self.sink
                .ensure_account(
                    &crate::posting::revenue_account(&product.id),
                    &format!("x402 revenue: {}", product.id.as_str()),
                    crate::sink::ChartClass::Revenue,
                )
                .await?;
        }
        Ok(())
    }

    /// Handle one artifact request.
    ///
    /// `x_payment` is the raw `X-PAYMENT` header value, when the buyer sent
    /// one. The full ordering lives here: catalog lookup → free/paid
    /// branch → verify → wrong-amount check → rate limit → settle →
    /// idempotent post → serve.
    pub async fn handle(&self, product_id: &str, x_payment: Option<&str>) -> GateOutcome {
        let resource_path = format!("/artifact/{product_id}");
        let Some(product) = self.catalog.get(product_id).cloned() else {
            return GateOutcome::UnknownProduct {
                product_id: product_id.to_string(),
            };
        };
        let requirements = requirements_for(
            &product,
            &resource_path,
            &self.pay_to,
            &self.usdc_asset,
            &self.facilitator_url,
        );

        // $0 products are a pricing decision (REQ-10): they serve without an
        // X-PAYMENT header, on the public unauthenticated path.
        if product.price_minor == 0 {
            return self.serve_free(&product);
        }

        let Some(raw) = x_payment else {
            return GateOutcome::PaymentRequired {
                requirements,
                error: None,
            };
        };
        let header = match PaymentHeader::decode(raw) {
            Ok(header) => header,
            Err(err) => {
                return GateOutcome::PaymentRequired {
                    requirements,
                    error: Some(err),
                };
            }
        };

        // 1. Verify.
        let verified = match self.facilitator.verify(&header, &requirements).await {
            Ok(verified) => verified,
            Err(err) => {
                return GateOutcome::PaymentRequired {
                    requirements,
                    error: Some(FlowError::VerificationFailed {
                        detail: err.to_string(),
                    }),
                };
            }
        };

        // 2. The attested amount equals the catalog price, exactly (REQ-2).
        if verified.amount_minor != product.price_minor {
            return GateOutcome::PaymentRequired {
                requirements,
                error: Some(FlowError::WrongAmount {
                    expected_minor: product.price_minor,
                    declared_minor: verified.amount_minor,
                }),
            };
        }

        // 3. Rate limits count before settlement: no facilitator latency is
        // spent past a buyer's budget (REQ-10).
        if let RateDecision::Limited { retry_after_secs } =
            self.limiter.check_and_record(&verified.payer)
        {
            return GateOutcome::RateLimited { retry_after_secs };
        }

        // 4. Settle. A failure here posts nothing, drafts nothing, and never
        // touches the artifact bytes (REQ-5).
        let proof = match self.facilitator.settle(&verified).await {
            Ok(proof) => proof,
            Err(err) => {
                warn!(product = %product_id, error = %err, "settlement failed; nothing served");
                return GateOutcome::PaymentRequired {
                    requirements,
                    error: Some(FlowError::SettlementFailed {
                        detail: err.to_string(),
                    }),
                };
            }
        };

        // 5. Post idempotently, then serve.
        self.settle_post_serve(&product, &proof).await
    }

    fn serve_free(&self, product: &Product) -> GateOutcome {
        match self.loader.load(product) {
            Ok(artifact) => GateOutcome::Served {
                artifact,
                receipt: free_receipt(),
                replayed: false,
            },
            Err(err) => GateOutcome::PaymentRequired {
                requirements: requirements_for(
                    product,
                    &format!("/artifact/{}", product.id.as_str()),
                    &self.pay_to,
                    &self.usdc_asset,
                    &self.facilitator_url,
                ),
                error: Some(FlowError::ArtifactUnavailable {
                    detail: err.to_string(),
                }),
            },
        }
    }

    /// Settle → post → serve, with replay-safe posting (REQ-7).
    async fn settle_post_serve(&self, product: &Product, proof: &SettlementProof) -> GateOutcome {
        let now = self.clock.now_utc();
        let date = now.format("%Y-%m-%d").to_string();
        let period = now.format("%Y-%m").to_string();
        let entry = match draft_settlement_entry(proof, &product.id, &date, &period) {
            Ok(entry) => entry,
            Err(err) => {
                return self.payment_required_for(
                    product,
                    FlowError::PostingFailed {
                        detail: err.to_string(),
                    },
                );
            }
        };

        let key = match settlement_key(proof) {
            Ok(key) => key,
            Err(err) => {
                return self.payment_required_for(
                    product,
                    FlowError::PostingFailed {
                        detail: err.to_string(),
                    },
                );
            }
        };

        let sink = Arc::clone(&self.sink);
        let weekly = Arc::clone(&self.weekly);
        let clock = Arc::clone(&self.clock);
        let product_id = product.id.clone();
        let proof_for_closure = proof.clone();
        let ttl = std::time::Duration::from_secs(self.idem_ttl_secs);
        let closure_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let executed = {
            let closure_ran = Arc::clone(&closure_ran);
            IdempotencyExecutor::execute(&*self.idem, &key, ttl, move || {
                closure_ran.store(true, std::sync::atomic::Ordering::Release);
                let sink = Arc::clone(&sink);
                let weekly = Arc::clone(&weekly);
                let now = clock.now_utc();
                let product_id = product_id.clone();
                let proof = proof_for_closure.clone();
                async move {
                    let receipt = SettlementReceipt {
                        reference: proof.reference.clone(),
                        network: crate::flow::NETWORK_BASE_MAINNET.to_string(),
                        payer: proof.payer.clone(),
                    };
                    let entry_id = entry.id.clone();
                    // One settled call posts exactly one balanced entry. A
                    // duplicate id means the same settlement posted before
                    // (its idempotency claim lapsed): treat as the original
                    // outcome, never as a second posting.
                    match sink.post(&entry).await {
                        Ok(_) | Err(SinkError::AlreadyPosted(_)) => {}
                        Err(err) => {
                            return Err(FlowError::PostingFailed {
                                detail: err.to_string(),
                            });
                        }
                    }
                    // Fold into the weekly state (idempotent per reference);
                    // a persistence failure is logged but must not strand a
                    // settled payment — the ledger is the source of truth.
                    if let Err(detail) = weekly.record(&product_id, &proof, now) {
                        warn!(%detail, "weekly state persist failed; ledger retains the posting");
                    }
                    let price_minor = proof.amount_minor;
                    Ok(record_bytes(&ServeRecord {
                        product_id: product_id.as_str().to_string(),
                        entry_id,
                        price_minor,
                        receipt,
                    }))
                }
            })
            .await
        };
        let replayed = !closure_ran.load(std::sync::atomic::Ordering::Acquire);

        let bytes = match executed {
            Ok(bytes) => bytes,
            Err(idempotency_kit::IdempotencyError::ConcurrentRequest) => {
                // The same settlement is mid-flight elsewhere; answer 402 so
                // the buyer retries after it lands.
                return self.payment_required_for(
                    product,
                    FlowError::PostingFailed {
                        detail: "settlement is being processed concurrently".to_string(),
                    },
                );
            }
            Err(idempotency_kit::IdempotencyError::ExecutionFailed(detail)) => {
                return self.payment_required_for(product, FlowError::PostingFailed { detail });
            }
            Err(err) => {
                return self.payment_required_for(
                    product,
                    FlowError::PostingFailed {
                        detail: err.to_string(),
                    },
                );
            }
        };

        let record = match parse_record(&bytes) {
            Ok(record) => record,
            Err(err) => {
                return self.payment_required_for(
                    product,
                    FlowError::PostingFailed {
                        detail: err.to_string(),
                    },
                );
            }
        };

        match self.loader.load(product) {
            Ok(artifact) => GateOutcome::Served {
                artifact,
                receipt: record.receipt,
                replayed,
            },
            Err(err) => GateOutcome::PaymentRequired {
                requirements: requirements_for(
                    product,
                    &format!("/artifact/{}", product.id.as_str()),
                    &self.pay_to,
                    &self.usdc_asset,
                    &self.facilitator_url,
                ),
                error: Some(FlowError::ArtifactUnavailable {
                    detail: err.to_string(),
                }),
            },
        }
    }

    fn payment_required_for(&self, product: &Product, error: FlowError) -> GateOutcome {
        GateOutcome::PaymentRequired {
            requirements: requirements_for(
                product,
                &format!("/artifact/{}", product.id.as_str()),
                &self.pay_to,
                &self.usdc_asset,
                &self.facilitator_url,
            ),
            error: Some(error),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Test doubles shared by the oracle integration tests.

    use crate::catalog::Product;
    use crate::catalog::ProductId;
    use crate::ordering::ArtifactError;
    use crate::ordering::ArtifactLoader;

    /// A loader that records every invocation — the REQ-5 oracle's sensor:
    /// after a failed settlement, its log must be empty.
    #[derive(Debug, Default)]
    pub struct RecordingLoader {
        pub calls: std::sync::Mutex<Vec<ProductId>>,
        pub body: Vec<u8>,
    }

    impl RecordingLoader {
        #[must_use]
        pub fn new(body: &[u8]) -> Self {
            Self {
                calls: std::sync::Mutex::new(Vec::new()),
                body: body.to_vec(),
            }
        }

        /// How many times the artifact bytes were read.
        #[must_use]
        pub fn call_count(&self) -> usize {
            match self.calls.lock() {
                Ok(guard) => guard.len(),
                Err(poisoned) => poisoned.into_inner().len(),
            }
        }
    }

    impl ArtifactLoader for RecordingLoader {
        fn load(&self, product: &Product) -> Result<Vec<u8>, ArtifactError> {
            match self.calls.lock() {
                Ok(mut guard) => guard.push(product.id.clone()),
                Err(poisoned) => poisoned.into_inner().push(product.id.clone()),
            }
            Ok(self.body.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::test_support::RecordingLoader;
    use super::*;
    use crate::catalog::ProductId;
    use crate::clock::FixedClock;
    use crate::facilitator::MockFacilitator;
    use crate::ratelimit::RateLimits;
    use idempotency_kit::MemoryStore;

    fn product(price_minor: u64) -> Product {
        Product {
            id: ProductId::parse("digest.weekly").expect("valid"),
            title: "Weekly digest".to_string(),
            price_minor,
            artifact_path: "digests/weekly.json".to_string(),
            preview: None,
        }
    }

    fn catalog() -> Catalog {
        let mut products = std::collections::BTreeMap::new();
        let p = product(50_000);
        products.insert(p.id.clone(), p);
        let free = product(0);
        let mut free = free;
        free.id = ProductId::parse("digest.free-sample").expect("valid");
        products.insert(free.id.clone(), free);
        Catalog::new(products).expect("valid")
    }

    fn header(payer: &str, amount: u64, nonce: &str) -> String {
        serde_json::json!({
            "scheme": "exact",
            "payer": payer,
            "declared_amount_minor": amount,
            "nonce": nonce,
            "signature": "0xsig",
            "resource": "/artifact/digest.weekly",
        })
        .to_string()
    }

    fn gate(
        facilitator: Arc<dyn Facilitator>,
        sink: Arc<dyn LedgerSink>,
        loader: Arc<dyn ArtifactLoader>,
    ) -> Gate {
        let clock = Arc::new(FixedClock::at(
            chrono::NaiveDate::from_ymd_opt(2026, 12, 21)
                .expect("date")
                .and_hms_opt(12, 0, 0)
                .expect("time")
                .and_utc(),
        ));
        Gate::new(
            catalog(),
            "0xreceiver".to_string(),
            "0xusdc".to_string(),
            "https://fac.example".to_string(),
            facilitator,
            sink,
            Arc::new(MemoryStore::new()),
            Arc::new(RateLimiter::new(RateLimits::default(), clock.clone())),
            Arc::new(WeeklyRecorder::new(
                crate::report::WeeklySettlements::default(),
                None,
            )),
            clock,
            loader,
            24 * 60 * 60,
        )
    }

    #[tokio::test]
    async fn unauthenticated_request_gets_402_requirements() {
        let g = gate(
            Arc::new(MockFacilitator::accepting()),
            Arc::new(crate::sink::InMemoryLedger::new()),
            Arc::new(RecordingLoader::new(b"body")),
        );
        let outcome = g.handle("digest.weekly", None).await;
        assert_eq!(outcome.status(), 402);
        let GateOutcome::PaymentRequired {
            requirements,
            error,
        } = outcome
        else {
            panic!("expected 402");
        };
        assert_eq!(requirements.max_amount_required, 50_000);
        assert!(error.is_none());
    }

    #[tokio::test]
    async fn unknown_product_is_404() {
        let g = gate(
            Arc::new(MockFacilitator::accepting()),
            Arc::new(crate::sink::InMemoryLedger::new()),
            Arc::new(RecordingLoader::new(b"body")),
        );
        let outcome = g.handle("no.such.product", None).await;
        assert_eq!(outcome.status(), 404);
    }

    #[tokio::test]
    async fn settle_failure_never_reads_artifact_or_posts() {
        // REQ-5 oracle: verify passes, settle errs → artifact bytes never
        // read, no ledger entry drafted, 402 with reason settlement_failed.
        let sink: Arc<dyn crate::sink::LedgerSink> = Arc::new(crate::sink::InMemoryLedger::new());
        let loader_rec = Arc::new(RecordingLoader::new(b"secret-body"));
        let loader = Arc::clone(&loader_rec) as Arc<dyn ArtifactLoader>;
        let g = gate(
            Arc::new(MockFacilitator::failing_settle("insufficient funds")),
            Arc::clone(&sink),
            Arc::clone(&loader),
        );
        g.prepare_chart().await.expect("chart");
        let outcome = g
            .handle("digest.weekly", Some(&header("0xabc", 50_000, "n-1")))
            .await;
        assert_eq!(outcome.status(), 402);
        let GateOutcome::PaymentRequired { error, .. } = outcome else {
            panic!("expected 402");
        };
        assert_eq!(
            error.map(|e| e.reason()),
            Some("settlement_failed".to_string())
        );
        assert_eq!(
            loader_rec.call_count(),
            0,
            "artifact bytes must never be read"
        );
        let ids = sink.posted_entry_ids().await.expect("ids");
        assert!(ids.is_empty(), "no ledger entry may be drafted");
    }

    #[tokio::test]
    async fn wrong_amount_is_rejected_before_settlement() {
        let mock = Arc::new(MockFacilitator::accepting());
        let facilitator = Arc::clone(&mock) as Arc<dyn Facilitator>;
        let g = gate(
            facilitator,
            Arc::new(crate::sink::InMemoryLedger::new()),
            Arc::new(RecordingLoader::new(b"body")),
        );
        let outcome = g
            .handle("digest.weekly", Some(&header("0xabc", 49_999, "n-1")))
            .await;
        let GateOutcome::PaymentRequired { error, .. } = outcome else {
            panic!("expected 402");
        };
        assert_eq!(error.expect("named").reason(), "wrong_amount");
        assert_eq!(mock.settle_calls(), 0, "settlement must not run");
    }

    #[tokio::test]
    async fn happy_path_serves_and_posts_once() {
        let sink: Arc<dyn crate::sink::LedgerSink> = Arc::new(crate::sink::InMemoryLedger::new());
        let g = gate(
            Arc::new(MockFacilitator::accepting()),
            Arc::clone(&sink),
            Arc::new(RecordingLoader::new(b"digest-bytes")),
        );
        g.prepare_chart().await.expect("chart");
        let outcome = g
            .handle("digest.weekly", Some(&header("0xabc", 50_000, "n-1")))
            .await;
        let GateOutcome::Served {
            artifact,
            receipt,
            replayed,
        } = outcome
        else {
            panic!("expected 200");
        };
        assert_eq!(artifact, b"digest-bytes".to_vec());
        assert_eq!(receipt.reference, "mock-tx-0xabc-n-1");
        assert!(!replayed);
        let ids = sink.posted_entry_ids().await.expect("ids");
        assert_eq!(ids, vec!["x402-mock-tx-0xabc-n-1".to_string()]);
    }

    #[tokio::test]
    async fn replay_posts_once_and_replays_outcome() {
        // REQ-7 oracle: the same settlement proof posted twice leaves one
        // ledger entry and two balance reads unchanged.
        let sink: Arc<dyn crate::sink::LedgerSink> = Arc::new(crate::sink::InMemoryLedger::new());
        let g = gate(
            Arc::new(MockFacilitator::accepting()),
            Arc::clone(&sink),
            Arc::new(RecordingLoader::new(b"digest-bytes")),
        );
        g.prepare_chart().await.expect("chart");
        let first = g
            .handle("digest.weekly", Some(&header("0xabc", 50_000, "n-1")))
            .await;
        assert_eq!(first.status(), 200);
        let balance_after_first = sink
            .balance(crate::posting::HOLDING_ACCOUNT)
            .await
            .expect("balance");

        let second = g
            .handle("digest.weekly", Some(&header("0xabc", 50_000, "n-1")))
            .await;
        assert_eq!(second.status(), 200);
        let balance_after_second = sink
            .balance(crate::posting::HOLDING_ACCOUNT)
            .await
            .expect("balance");

        assert_eq!(balance_after_first, 50_000);
        assert_eq!(balance_after_second, 50_000, "no double posting");
        let ids = sink.posted_entry_ids().await.expect("ids");
        assert_eq!(ids.len(), 1, "exactly one ledger entry");
    }

    #[tokio::test]
    async fn free_product_serves_without_payment() {
        // REQ-10: a $0 catalog product serves without an X-PAYMENT header.
        let g = gate(
            Arc::new(MockFacilitator::accepting()),
            Arc::new(crate::sink::InMemoryLedger::new()),
            Arc::new(RecordingLoader::new(b"free-sample")),
        );
        let outcome = g.handle("digest.free-sample", None).await;
        let GateOutcome::Served {
            artifact, receipt, ..
        } = outcome
        else {
            panic!("expected 200");
        };
        assert_eq!(artifact, b"free-sample".to_vec());
        assert_eq!(receipt.reference, "");
    }
}
