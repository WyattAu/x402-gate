//! REQ-10 at the HTTP boundary: the 31st paid call in a minute is 429 with
//! `Retry-After ≥ 1`, and a `$0` catalog product serves without any
//! `X-PAYMENT` header.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use tower::ServiceExt as _;
use x402_gate_core::MockFacilitator;

#[tokio::test]
async fn the_31st_paid_call_is_429_with_retry_after() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let mut last = (StatusCode::OK, axum::body::Bytes::new());
    for _ in 0..31 {
        let header = common::payment_header("0xabc", 50_000, "burst");
        last = common::get(router.clone(), "/artifact/digest.weekly", Some(&header)).await;
    }
    let (status, body) = last;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        parsed.get("error"),
        Some(&serde_json::Value::from("rate_limited"))
    );
}

#[tokio::test]
async fn rate_limited_response_carries_retry_after_header() {
    // A tight minute bucket makes the 2nd paid call the limited one.
    let clock = Arc::new(x402_gate_core::FixedClock::at(
        chrono::NaiveDate::from_ymd_opt(2026, 12, 21)
            .expect("date")
            .and_hms_opt(12, 0, 0)
            .expect("time")
            .and_utc(),
    ));
    let gate = {
        let facilitator: Arc<dyn x402_gate_core::Facilitator> =
            Arc::new(MockFacilitator::accepting());
        Arc::new(x402_gate_core::Gate::new(
            common::catalog(),
            "0xreceiver".to_string(),
            "0xusdc".to_string(),
            "https://fac.example".to_string(),
            facilitator,
            Arc::new(x402_gate_core::InMemoryLedger::new()),
            x402_gate_core::idempotency::memory_idempotency_store(),
            Arc::new(x402_gate_core::RateLimiter::new(
                x402_gate_core::RateLimits {
                    per_minute: 1,
                    per_day: 100,
                },
                clock.clone(),
            )),
            Arc::new(x402_gate_core::WeeklyRecorder::new(
                x402_gate_core::WeeklySettlements::default(),
                None,
            )),
            clock,
            Arc::new(common::StubLoader::default()),
            24 * 60 * 60,
        ))
    };
    let router = common::app(gate.clone());
    gate.prepare_chart().await.expect("chart");
    let header = common::payment_header("0xabc", 50_000, "n-1");
    let (first_status, _) =
        common::get(router.clone(), "/artifact/digest.weekly", Some(&header)).await;
    assert_eq!(first_status, StatusCode::OK);

    let response = router
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri("/artifact/digest.weekly")
                .header("x-payment", &header)
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .expect("retry-after header");
    assert!(retry_after >= 1);
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .expect("body");
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert!(
        parsed
            .get("retry_after")
            .and_then(serde_json::Value::as_u64)
            .expect("retry_after field")
            >= 1
    );
}

#[tokio::test]
async fn free_product_serves_without_payment_header() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let (status, body) = common::get(router, "/artifact/digest.free-sample", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), b"artifact-bytes");
}
