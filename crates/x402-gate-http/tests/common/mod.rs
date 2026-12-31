//! Shared test wiring for the gate's HTTP oracle tests: a Gate over mocks,
//! no network anywhere (`REQ-2`/`REQ-10` run the `MockFacilitator` only).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::RwLock;

use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt as _;
use x402_gate_core::Catalog;
use x402_gate_core::FixedClock;
use x402_gate_core::Gate;
use x402_gate_core::HealthSnapshot;
use x402_gate_core::RateLimiter;
use x402_gate_core::RateLimits;
use x402_gate_core::WeeklyRecorder;
use x402_gate_core::facilitator::Facilitator;
use x402_gate_http::AppState;

/// The artifact loader used by tests: fixed bytes, counts invocations.
#[derive(Debug, Default)]
pub struct StubLoader {
    pub calls: std::sync::atomic::AtomicU64,
}

impl x402_gate_core::ArtifactLoader for StubLoader {
    fn load(
        &self,
        _product: &x402_gate_core::Product,
    ) -> Result<Vec<u8>, x402_gate_core::ArtifactError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(b"artifact-bytes".to_vec())
    }
}

/// A catalog with one priced and one free product.
pub fn catalog() -> Catalog {
    let mut products = std::collections::BTreeMap::new();
    for (id, price) in [("digest.weekly", 50_000_u64), ("digest.free-sample", 0)] {
        let product = x402_gate_core::Product {
            id: x402_gate_core::ProductId::parse(id).expect("valid id"),
            title: format!("Artifact {id}"),
            price_minor: price,
            artifact_path: format!("digests/{id}.json"),
            preview: None,
        };
        products.insert(product.id.clone(), product);
    }
    Catalog::new(products).expect("valid catalog")
}

/// A gate over the given facilitator, sinks and stores all in-memory,
/// with the chart (holding + revenue accounts) prepared.
pub async fn gate(facilitator: Arc<dyn Facilitator>) -> Arc<Gate> {
    let clock = Arc::new(FixedClock::at(
        chrono::NaiveDate::from_ymd_opt(2026, 12, 21)
            .expect("date")
            .and_hms_opt(12, 0, 0)
            .expect("time")
            .and_utc(),
    ));
    let gate = Arc::new(Gate::new(
        catalog(),
        "0xreceiver".to_string(),
        "0xusdc".to_string(),
        "https://fac.example".to_string(),
        facilitator,
        Arc::new(x402_gate_core::InMemoryLedger::new()),
        x402_gate_core::idempotency::memory_idempotency_store(),
        Arc::new(RateLimiter::new(RateLimits::default(), clock.clone())),
        Arc::new(WeeklyRecorder::new(
            x402_gate_core::WeeklySettlements::default(),
            None,
        )),
        clock,
        Arc::new(StubLoader::default()),
        24 * 60 * 60,
    ));
    gate.prepare_chart().await.expect("chart");
    gate
}

/// A router wired for one test request.
pub fn app(gate: Arc<Gate>) -> axum::Router {
    app_with_digest(gate, None)
}

/// A router whose digest file points at `digest` (None = not published).
pub fn app_with_digest(gate: Arc<Gate>, digest: Option<&std::path::Path>) -> axum::Router {
    x402_gate_http::router(AppState {
        gate,
        health: Arc::new(RwLock::new(HealthSnapshot {
            catalog_hash: "blake3:test".to_string(),
            chain: x402_gate_core::ChainStatus::Unknown,
            facilitator: x402_gate_core::FacilitatorStatus::Unknown,
        })),
        digest_path: digest.map_or_else(
            || std::path::PathBuf::from("/nonexistent/digest.html"),
            std::path::Path::to_path_buf,
        ),
    })
}

/// Fire one GET and return (status, body bytes).
pub async fn get(
    router: axum::Router,
    path: &str,
    x_payment: Option<&str>,
) -> (axum::http::StatusCode, axum::body::Bytes) {
    let mut builder = Request::builder().method("GET").uri(path);
    if let Some(payment) = x_payment {
        builder = builder.header("x-payment", payment);
    }
    let response = router
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .expect("body");
    (status, bytes)
}

/// A minimal valid payment payload as the raw header value (bare JSON form).
pub fn payment_header(payer: &str, amount: u64, nonce: &str) -> String {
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
