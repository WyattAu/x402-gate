//! GET /digest: the public HTML twin of the paid feed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use axum::body::Body;
use axum::http::Request;
use common::app_with_digest;
use std::sync::Arc;
use tower::ServiceExt;
use x402_gate_core::MockFacilitator;

#[tokio::test]
async fn digest_serves_published_html() {
    let dir = std::env::temp_dir().join(format!("x402-digest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmp dir");
    let file = dir.join("digest.html");
    std::fs::write(&file, "<!DOCTYPE html><html><body>feed</body></html>").expect("write");

    let router = app_with_digest(
        common::gate(Arc::new(MockFacilitator::accepting())).await,
        Some(&file),
    );
    let res = router
        .oneshot(
            Request::builder()
                .uri("/digest")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(res.status(), 200);
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.starts_with("text/html"), "{ct}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn digest_404s_when_not_published() {
    let router = app_with_digest(
        common::gate(Arc::new(MockFacilitator::accepting())).await,
        None,
    );
    let res = router
        .oneshot(
            Request::builder()
                .uri("/digest")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(res.status(), 404);
}
