//! The Roundhouse Base mainnet facilitator (feature `roundhouse`, REQ-3).
//!
//! Never compiled into test binaries: tests and CI run the
//! [`crate::facilitator::MockFacilitator`] only. This adapter is the
//! configured default in production — verify and settle go to the
//! Roundhouse facilitator's x402 endpoints over HTTPS; the credential comes
//! from the key files (REQ-9), never from the repo.
//!
//! Contract: `POST {endpoint}/verify` and `POST {endpoint}/settle` with
//! `{x402Version, paymentPayload, paymentRequirements}` bodies (x402
//! standard shape). Non-2xx or malformed answers map to named
//! [`FacilitatorError`]s; the gate's ordering rule treats any settle error
//! as `settlement_failed` and serves nothing (REQ-5).

use async_trait::async_trait;
use reqwest::Client;
use serde_json::json;

use crate::facilitator::Facilitator;
use crate::facilitator::FacilitatorError;
use crate::facilitator::FacilitatorStatus;
use crate::facilitator::SettlementProof;
use crate::facilitator::VerifiedPayment;
use crate::flow::NETWORK_BASE_MAINNET;
use crate::flow::PaymentHeader;
use crate::flow::PaymentRequirements;
use crate::flow::X402_VERSION;

/// The Roundhouse facilitator adapter.
pub struct RoundhouseFacilitator {
    endpoint: String,
    credential: Option<String>,
    http: Client,
}

impl RoundhouseFacilitator {
    /// Build an adapter pointed at `endpoint` (discovery URL), optionally
    /// authenticated with `credential`.
    ///
    /// # Errors
    ///
    /// A transport error text when the HTTP client cannot be built.
    pub fn new(
        endpoint: impl Into<String>,
        credential: Option<String>,
    ) -> Result<Self, FacilitatorError> {
        let http = Client::builder()
            .build()
            .map_err(|e| FacilitatorError::Transport {
                detail: e.to_string(),
            })?;
        Ok(Self {
            endpoint: endpoint.into(),
            credential,
            http,
        })
    }

    fn request_url(&self, action: &str) -> String {
        format!("{}/{}", self.endpoint.trim_end_matches('/'), action)
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.credential {
            Some(credential) => request.bearer_auth(credential),
            None => request,
        }
    }

    async fn call(
        &self,
        action: &str,
        payment: &serde_json::Value,
        requirements: &PaymentRequirements,
    ) -> Result<serde_json::Value, FacilitatorError> {
        let body = json!({
            "x402Version": X402_VERSION,
            "paymentPayload": payment,
            "paymentRequirements": requirements,
        });
        let request = self
            .authorize(self.http.post(self.request_url(action)))
            .json(&body);
        let response = request
            .send()
            .await
            .map_err(|e| FacilitatorError::Transport {
                detail: format!("{action} request failed: {e}"),
            })?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|e| FacilitatorError::Transport {
                detail: format!("{action} body read failed: {e}"),
            })?;
        if !status.is_success() {
            return Err(FacilitatorError::Transport {
                detail: format!("{action} answered HTTP {}", status.as_u16()),
            });
        }
        serde_json::from_slice(&bytes).map_err(|e| FacilitatorError::Transport {
            detail: format!("{action} body was not valid JSON: {e}"),
        })
    }
}

#[async_trait]
impl Facilitator for RoundhouseFacilitator {
    async fn verify(
        &self,
        payment: &PaymentHeader,
        requirements: &PaymentRequirements,
    ) -> Result<VerifiedPayment, FacilitatorError> {
        let body = self
            .call("verify", &payment.raw.clone(), requirements)
            .await?;
        let parsed: crate::facilitator::FacilitatorVerifyResponse =
            serde_json::from_value(body.clone()).map_err(|e| FacilitatorError::Transport {
                detail: format!("verify body shape rejected: {e}"),
            })?;
        if !parsed.is_valid {
            return Err(FacilitatorError::VerifyFailed {
                reason: parsed
                    .invalid_reason
                    .unwrap_or_else(|| "unspecified".to_string()),
            });
        }
        Ok(VerifiedPayment {
            payer: parsed.payer.unwrap_or_else(|| payment.parsed.payer.clone()),
            amount_minor: requirements.max_amount_required,
            resource: requirements.resource.clone(),
            nonce: payment.parsed.nonce.clone(),
        })
    }

    async fn settle(
        &self,
        verified: &VerifiedPayment,
    ) -> Result<SettlementProof, FacilitatorError> {
        let body = self
            .call(
                "settle",
                &json!({
                    "scheme": "exact",
                    "payer": verified.payer,
                    "amount_minor": verified.amount_minor,
                    "nonce": verified.nonce,
                    "resource": verified.resource,
                }),
                // The requirements the buyer answered; the verified payment
                // carries the resource, and the facilitator re-checks the
                // rest against its own state.
                &crate::flow::PaymentRequirements {
                    scheme: crate::flow::SCHEME_EXACT.to_string(),
                    network: NETWORK_BASE_MAINNET.to_string(),
                    pay_to: String::new(),
                    max_amount_required: verified.amount_minor,
                    asset: String::new(),
                    resource: verified.resource.clone(),
                    description: String::new(),
                    mime_type: String::new(),
                    max_timeout_seconds: 0,
                    facilitator: self.endpoint.clone(),
                },
            )
            .await?;
        let success = body
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if !success {
            let reason = body
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unspecified")
                .to_string();
            return Err(FacilitatorError::SettleFailed { reason });
        }
        let reference = body
            .get("transaction")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || {
                    Err(FacilitatorError::Transport {
                        detail: "settle answered without a transaction reference".to_string(),
                    })
                },
                |reference| Ok(reference.to_string()),
            )?;
        Ok(SettlementProof {
            reference,
            payer: verified.payer.clone(),
            amount_minor: verified.amount_minor,
            resource: verified.resource.clone(),
            nonce: verified.nonce.clone(),
        })
    }

    async fn health(&self) -> FacilitatorStatus {
        // "Reachable" = the facilitator ANSWERS HTTP. The x402 contract is
        // POST-only (/verify, /settle), so a bare GET legitimately gets
        // 404/405 — live-verified against roundhouse.wyattau.com 2026-12-27
        // (GET /x402 → 404, POST /x402/verify → 405). Only a transport
        // failure (DNS/TCP/timeout) means unreachable.
        match self.http.get(self.endpoint.clone()).send().await {
            Ok(_) => FacilitatorStatus::Reachable,
            Err(err) => FacilitatorStatus::Unreachable {
                detail: err.to_string(),
            },
        }
    }
}
