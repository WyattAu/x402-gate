//! The 402 payment-required flow and its wire shapes.
//!
//! An unauthenticated GET of a paid artifact receives HTTP 402 with a
//! payment-requirements body: scheme `exact`, network `base-mainnet`,
//! `payTo` the estate receiver, `maxAmountRequired` the catalog price in
//! USDC minor units — exactly, with no rounding step anywhere (REQ-2). A
//! retry carrying `X-PAYMENT` proceeds through the gate pipeline
//! ([`crate::ordering`]); any failure before serve re-emits 402 with a
//! machine-readable reason.

use crate::catalog::Product;
use crate::currency_money::UsdcMinor;

/// The x402 protocol version this gate speaks.
pub const X402_VERSION: u32 = 1;

/// The payment scheme: exact amount, exact asset.
pub const SCHEME_EXACT: &str = "exact";

/// The settlement network: Base mainnet, USDC.
pub const NETWORK_BASE_MAINNET: &str = "base-mainnet";

/// The request header a paying buyer attaches on retry.
pub const X_PAYMENT_HEADER: &str = "X-PAYMENT";

/// The response header carrying the settlement receipt on success.
pub const X_PAYMENT_RESPONSE_HEADER: &str = "X-PAYMENT-RESPONSE";

/// Why a paid request could not complete — the 402 body's `error` reason.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlowError {
    /// The `X-PAYMENT` header was not decodable into a payment payload.
    #[error("malformed_payment: {detail}")]
    MalformedPayment {
        /// What was wrong.
        detail: String,
    },
    /// The facilitator refused the payment's proof.
    #[error("verification_failed: {detail}")]
    VerificationFailed {
        /// The facilitator's reason.
        detail: String,
    },
    /// The verified amount did not equal the catalog price exactly.
    #[error("wrong_amount: expected {expected_minor}, declared {declared_minor}")]
    WrongAmount {
        /// The catalog price, minor units.
        expected_minor: u64,
        /// What the payment declared/verified, minor units.
        declared_minor: u64,
    },
    /// The payment verified but settlement failed. Nothing was posted,
    /// nothing was served (REQ-5).
    #[error("settlement_failed: {detail}")]
    SettlementFailed {
        /// The facilitator's reason.
        detail: String,
    },
    /// The settled entry could not be posted to the ledger.
    #[error("posting_failed: {detail}")]
    PostingFailed {
        /// The sink's reason.
        detail: String,
    },
    /// The artifact behind a settled, posted payment could not be read.
    #[error("artifact_unavailable: {detail}")]
    ArtifactUnavailable {
        /// The loader's reason.
        detail: String,
    },
}

impl FlowError {
    /// The machine-readable reason string for the 402 body.
    #[must_use]
    pub fn reason(&self) -> String {
        let rendered = self.to_string();
        match rendered.split_once(':') {
            Some((reason, _)) => reason.trim().to_string(),
            None => rendered,
        }
    }
}

/// The payment requirements a 402 response advertises (x402 `accepts` item).
///
/// Wire shape is x402's: camelCase field names (`maxAmountRequired`, not
/// `max_amount_required`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentRequirements {
    /// Always `exact`.
    pub scheme: String,
    /// Always `base-mainnet` in v1 (USDC).
    pub network: String,
    /// The estate receiver address.
    pub pay_to: String,
    /// The per-call price in USDC minor units — the catalog price, exactly.
    pub max_amount_required: u64,
    /// The USDC asset contract on Base.
    pub asset: String,
    /// The request path being sold.
    pub resource: String,
    /// The product title.
    pub description: String,
    /// The artifact media type.
    pub mime_type: String,
    /// How long the facilitator may take before the payment expires.
    pub max_timeout_seconds: u64,
    /// The facilitator discovery URL (REQ-2).
    pub facilitator: String,
}

/// Build the requirements for one product: the amount is the catalog price,
/// exactly, in minor units.
#[must_use]
pub fn requirements_for(
    product: &Product,
    resource_path: &str,
    pay_to: &str,
    asset: &str,
    facilitator_url: &str,
) -> PaymentRequirements {
    PaymentRequirements {
        scheme: SCHEME_EXACT.to_string(),
        network: NETWORK_BASE_MAINNET.to_string(),
        pay_to: pay_to.to_string(),
        max_amount_required: product.price_minor,
        asset: asset.to_string(),
        resource: resource_path.to_string(),
        description: product.title.clone(),
        mime_type: "application/json".to_string(),
        max_timeout_seconds: 60,
        facilitator: facilitator_url.to_string(),
    }
}

/// The payment payload a buyer's `X-PAYMENT` header decodes to.
///
/// The gate parses only what it meters (payer, declared amount); proof
/// verification is the facilitator's job — the raw JSON travels to it
/// unchanged ([`PaymentHeader::raw`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PaymentPayload {
    /// Always `exact`.
    pub scheme: String,
    /// The buyer wallet address — the rate-limit key and the report's
    /// distinct-buyer dimension.
    pub payer: String,
    /// The amount the buyer believes they are authorizing, minor units.
    pub declared_amount_minor: u64,
    /// A unique-per-payment nonce (anti-replay, facilitator-enforced).
    pub nonce: String,
    /// The signature bytes, opaque to the gate.
    pub signature: String,
    /// The resource the payment targets.
    pub resource: String,
}

/// A decoded payment header: the raw JSON (for the facilitator) plus the
/// parsed view (for metering).
#[derive(Debug, Clone, PartialEq)]
pub struct PaymentHeader {
    /// The raw payment payload JSON, exactly as the buyer sent it.
    pub raw: serde_json::Value,
    /// The parsed view the gate meters on.
    pub parsed: PaymentPayload,
}

impl PaymentHeader {
    /// Decode an `X-PAYMENT` header value: base64url-encoded JSON (the x402
    /// wire form) or bare JSON (operator/testing convenience).
    ///
    /// # Errors
    ///
    /// [`FlowError::MalformedPayment`] when neither decoding nor parsing
    /// yields the expected payload shape.
    pub fn decode(value: &str) -> Result<Self, FlowError> {
        let json_bytes = decode_payload_bytes(value);
        let raw: serde_json::Value =
            serde_json::from_slice(&json_bytes).map_err(|e| FlowError::MalformedPayment {
                detail: format!("payload is not valid JSON: {e}"),
            })?;
        let parsed: PaymentPayload =
            serde_json::from_value(raw.clone()).map_err(|e| FlowError::MalformedPayment {
                detail: format!("payload shape rejected: {e}"),
            })?;
        if parsed.payer.trim().is_empty() {
            return Err(FlowError::MalformedPayment {
                detail: "payer must not be empty".to_string(),
            });
        }
        Ok(Self { raw, parsed })
    }
}

/// Try base64 (standard, url-safe, padded or not), falling back to raw UTF-8.
fn decode_payload_bytes(value: &str) -> Vec<u8> {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use base64::engine::general_purpose::URL_SAFE;

    let trimmed = value.trim();
    for engine in [STANDARD, URL_SAFE] {
        if let Ok(bytes) = engine.decode(trimmed) {
            // Only accept a decode that plausibly contains JSON: a bare JSON
            // string also decodes as base64 only if its bytes happen to be
            // valid base64 alphabet, which JSON rarely is.
            if bytes.first().is_some_and(|b| *b == b'{') {
                return bytes;
            }
        }
    }
    trimmed.as_bytes().to_vec()
}

/// The JSON body of a 402 response: protocol version, optional error reason,
/// and the accepted requirements.
#[must_use]
pub fn payment_required_body(
    requirements: &PaymentRequirements,
    error: Option<&FlowError>,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "x402Version": X402_VERSION,
        "accepts": [requirements],
    });
    if let Some(err) = error {
        if let Some(object) = body.as_object_mut() {
            object.insert("error".to_string(), serde_json::Value::String(err.reason()));
        }
    }
    body
}

/// The settlement receipt the gate echoes on success.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SettlementReceipt {
    /// The facilitator's settlement reference (on-chain tx or equivalent).
    pub reference: String,
    /// The settlement network.
    pub network: String,
    /// The buyer wallet that paid.
    pub payer: String,
}

/// The receipt for a `$0` product served without payment.
#[must_use]
pub fn free_receipt() -> SettlementReceipt {
    SettlementReceipt {
        reference: String::new(),
        network: NETWORK_BASE_MAINNET.to_string(),
        payer: String::new(),
    }
}

/// Assert, at the type level, that a price is a valid [`UsdcMinor`] — used by
/// the flow tests to prove amount equals catalog price exactly.
#[must_use]
pub fn price_of(product: &Product) -> Option<UsdcMinor> {
    UsdcMinor::from_minor(product.price_minor).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn product(price_minor: u64) -> Product {
        Product {
            id: crate::catalog::ProductId::parse("digest.weekly").expect("valid"),
            title: "Weekly digest".to_string(),
            price_minor,
            artifact_path: "digests/weekly.json".to_string(),
            preview: None,
        }
    }

    #[test]
    fn requirements_carry_exact_price_and_shape() {
        let p = product(50_000);
        let reqs = requirements_for(
            &p,
            "/artifact/digest.weekly",
            "0xreceiver",
            "0xusdc",
            "https://fac.example",
        );
        assert_eq!(reqs.scheme, "exact");
        assert_eq!(reqs.network, "base-mainnet");
        assert_eq!(reqs.pay_to, "0xreceiver");
        // The amount equals the catalog price exactly (REQ-2): minor units in,
        // minor units out, no rounding step.
        assert_eq!(reqs.max_amount_required, p.price_minor);
        assert_eq!(reqs.resource, "/artifact/digest.weekly");
        assert_eq!(reqs.facilitator, "https://fac.example");
        // And the amount renders as exact USDC, 6 dp, no float involved.
        assert_eq!(price_of(&p).expect("valid").render(), "0.050000");
    }

    #[test]
    fn body_carries_version_accepts_and_error() {
        let p = product(50_000);
        let reqs = requirements_for(
            &p,
            "/artifact/digest.weekly",
            "0xreceiver",
            "0xusdc",
            "https://fac.example",
        );
        let clean = payment_required_body(&reqs, None);
        assert_eq!(clean.get("x402Version"), Some(&serde_json::Value::from(1)));
        let accepts = clean.get("accepts").and_then(serde_json::Value::as_array);
        let first = accepts.and_then(|items| items.first());
        assert_eq!(
            first.and_then(|req| req.get("maxAmountRequired")),
            Some(&serde_json::Value::from(50_000_u64))
        );
        assert!(clean.get("error").is_none());

        let failed = payment_required_body(
            &reqs,
            Some(&FlowError::SettlementFailed {
                detail: "tx reverted".to_string(),
            }),
        );
        assert_eq!(
            failed.get("error"),
            Some(&serde_json::Value::from("settlement_failed"))
        );
    }

    #[test]
    fn header_decodes_base64_and_bare_json() {
        use base64::Engine;
        let payload = serde_json::json!({
            "scheme": "exact",
            "payer": "0xabc",
            "declared_amount_minor": 50_000,
            "nonce": "n-1",
            "signature": "0xsig",
            "resource": "/artifact/digest.weekly",
        });
        let json = serde_json::to_string(&payload).expect("json");
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes());
        for form in [b64, json] {
            let header = PaymentHeader::decode(&form).expect("decodes");
            assert_eq!(header.parsed.payer, "0xabc");
            assert_eq!(header.parsed.declared_amount_minor, 50_000);
            assert!(header.raw.is_object());
        }
    }

    #[test]
    fn garbage_header_is_named_malformed() {
        let err = PaymentHeader::decode("not-a-payment").expect_err("must fail");
        assert_eq!(err.reason(), "malformed_payment");
        assert!(matches!(err, FlowError::MalformedPayment { .. }));
    }

    #[test]
    fn empty_payer_is_named_malformed() {
        let err = PaymentHeader::decode(r#"{"payer":"  "}"#).expect_err("must fail");
        assert_eq!(err.reason(), "malformed_payment");
    }
}
