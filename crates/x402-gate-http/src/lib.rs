//! `x402-gate-http` — the axum surface of the gate (io-lane 2).
//!
//! Three routes, nothing else: `GET /catalog` (public), `GET
//! /artifact/<product-id>` (the paid path), `GET /healthz` (fleet watchdog).
//! Every business decision lives in `x402-gate-core`; this crate maps
//! [`x402_gate_core::GateOutcome`]s to HTTP — 402 with a
//! payment-requirements body, 429 with `Retry-After`, 404 for unknown
//! products, 200 with the artifact and an `X-PAYMENT-RESPONSE` receipt.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::Path;
use axum::extract::State;
use axum::http::HeaderName;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use x402_gate_core::Gate;
use x402_gate_core::GateOutcome;
use x402_gate_core::HealthSnapshot;
use x402_gate_core::X_PAYMENT_RESPONSE_HEADER;

/// The header name of the buyer's payment retry.
pub const X_PAYMENT: HeaderName = HeaderName::from_static("x-payment");

/// Shared handler state.
#[derive(Clone)]
pub struct AppState {
    /// The wired gate.
    pub gate: Arc<Gate>,
    /// The last health snapshot, updated by the binary's probes.
    pub health: Arc<std::sync::RwLock<HealthSnapshot>>,
    /// Path to the public digest page (read from disk per request; 404
    /// when the operator has not published one yet).
    pub digest_path: std::path::PathBuf,
}

/// Build the gate's router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/catalog", get(catalog))
        .route("/artifact/{product_id}", get(artifact))
        .route("/healthz", get(healthz))
        .route("/digest", get(digest))
        .with_state(state)
}

async fn catalog(State(state): State<AppState>) -> Json<serde_json::Value> {
    let products: Vec<serde_json::Value> = state
        .gate
        .catalog()
        .products()
        .map(|product| {
            serde_json::json!({
                "id": product.id.as_str(),
                "title": product.title,
                "price": {
                    "amount_minor": product.price_minor,
                    "currency": "USDC",
                    "decimals": 6,
                },
                "preview": product.preview,
            })
        })
        .collect();
    Json(serde_json::json!({
        "x402Version": x402_gate_core::X402_VERSION,
        "catalog_hash": state.gate.catalog().hash(),
        "products": products,
    }))
}

async fn artifact(
    State(state): State<AppState>,
    Path(product_id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    let payment = headers
        .get(&X_PAYMENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let outcome = state.gate.handle(&product_id, payment.as_deref()).await;
    respond(outcome)
}

async fn healthz(State(state): State<AppState>) -> Response {
    let snapshot = match state.health.read() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    let status = if snapshot.healthy() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(snapshot.body())).into_response()
}

/// Map a [`GateOutcome`] to its HTTP response.
#[must_use]
pub fn respond(outcome: GateOutcome) -> Response {
    match outcome {
        GateOutcome::Served {
            artifact, receipt, ..
        } => {
            let receipt_json = serde_json::to_string(&receipt).unwrap_or_else(|_| "{}".to_string());
            let encoded = STANDARD.encode(receipt_json.as_bytes());
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .header(X_PAYMENT_RESPONSE_HEADER, encoded)
                .body(axum::body::Body::from(artifact))
                .unwrap_or_default()
        }
        GateOutcome::PaymentRequired { .. } => {
            let mut response = (StatusCode::PAYMENT_REQUIRED, Json(outcome.body())).into_response();
            // Cache handlers must not hand a 402 quote for one buyer to
            // another: the requirements are per-product but the error path
            // is per-request.
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        GateOutcome::RateLimited { retry_after_secs } => {
            let mut response =
                (StatusCode::TOO_MANY_REQUESTS, Json(outcome.body())).into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
            response
        }
        GateOutcome::UnknownProduct { .. } => {
            (StatusCode::NOT_FOUND, Json(outcome.body())).into_response()
        }
    }
}

/// The header the receipt rides on, exported for tests.
#[must_use]
pub fn receipt_header_name() -> &'static str {
    X_PAYMENT_RESPONSE_HEADER
}

/// Public human-readable digest page (the HTML twin of the paid feed).
/// 200 with the file bytes, 404 when the operator has not published one.
async fn digest(State(state): State<AppState>) -> Response {
    match tokio::fs::read(&state.digest_path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "no digest published").into_response(),
    }
}
