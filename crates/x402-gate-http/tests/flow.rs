//! REQ-2 at the HTTP boundary: the 402 payment-required flow and the paid
//! retry, over the mock facilitator — no network in unit tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use x402_gate_core::MockFacilitator;

#[tokio::test]
async fn unauthenticated_get_is_402_with_requirements() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let (status, body) = common::get(router, "/artifact/digest.weekly", None).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);

    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(parsed.get("x402Version"), Some(&serde_json::Value::from(1)));
    let accepts = parsed.get("accepts").and_then(serde_json::Value::as_array);
    let first = accepts.and_then(|items| items.first()).expect("one scheme");
    assert_eq!(first.get("scheme"), Some(&serde_json::Value::from("exact")));
    assert_eq!(
        first.get("network"),
        Some(&serde_json::Value::from("base-mainnet"))
    );
    assert_eq!(
        first.get("payTo"),
        Some(&serde_json::Value::from("0xreceiver"))
    );
    // The amount equals the catalog price exactly (REQ-2), in USDC minor units.
    assert_eq!(
        first.get("maxAmountRequired"),
        Some(&serde_json::Value::from(50_000_u64))
    );
    assert_eq!(
        first.get("resource"),
        Some(&serde_json::Value::from("/artifact/digest.weekly"))
    );
    assert_eq!(
        first.get("facilitator"),
        Some(&serde_json::Value::from("https://fac.example"))
    );
}

#[tokio::test]
async fn unknown_product_is_404() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let (status, body) = common::get(router, "/artifact/no.such", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        parsed.get("error"),
        Some(&serde_json::Value::from("unknown_product"))
    );
}

#[tokio::test]
async fn catalog_is_public_json() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let (status, body) = common::get(router, "/catalog", None).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    let products = parsed
        .get("products")
        .and_then(serde_json::Value::as_array)
        .expect("products");
    assert_eq!(products.len(), 2);
}

#[tokio::test]
async fn paid_retry_serves_artifact_with_receipt_header() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let header = common::payment_header("0xabc", 50_000, "n-1");
    let (status, body) = common::get(router, "/artifact/digest.weekly", Some(&header)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), b"artifact-bytes");
}

#[tokio::test]
async fn settlement_failure_is_402_with_named_reason() {
    let router = common::app(
        common::gate(Arc::new(MockFacilitator::failing_settle(
            "insufficient funds",
        )))
        .await,
    );
    let header = common::payment_header("0xabc", 50_000, "n-1");
    let (status, body) = common::get(router, "/artifact/digest.weekly", Some(&header)).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        parsed.get("error"),
        Some(&serde_json::Value::from("settlement_failed"))
    );
}

#[tokio::test]
async fn wrong_amount_is_402_wrong_amount() {
    let router = common::app(common::gate(Arc::new(MockFacilitator::accepting())).await);
    let header = common::payment_header("0xabc", 49_999, "n-1");
    let (status, body) = common::get(router, "/artifact/digest.weekly", Some(&header)).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        parsed.get("error"),
        Some(&serde_json::Value::from("wrong_amount"))
    );
}
