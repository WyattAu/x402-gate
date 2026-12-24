//! Settlement posting: one settled call → one balanced journal entry (REQ-6).
//!
//! Debit `x402.usdc-holding` (asset), credit `rev.x402.<product-id>`
//! (revenue), entry memo `product=<id>;settlement=<ref>;resource=<path>`,
//! and both legs tagged with the product dimension (`x402.<id>`) via
//! `double-entry` 0.1.2's [`double_entry::ProductTag`]. The pair is drafted
//! together and posted atomically — a settlement that posts one side and
//! errors on the other is a ledger that lies about its own history.
//!
//! USDC in the ledger: `double-entry`'s currency table is ISO 4217 and has
//! no USDC, so the gate defines [`LEDGER_USDC`] — an explicit, documented
//! ledger currency with alpha `USDC` and a 6-decimal minor unit (ADR-0004).

use double_entry::JournalEntry;
use double_entry::Line;
use double_entry::ProductTag;
use double_entry::money::Amount;
use double_entry::money::Currency;

use crate::catalog::ProductId;
use crate::currency_money::MinorRangeError;
use crate::facilitator::SettlementProof;

/// The holding account every settlement debits (asset).
pub const HOLDING_ACCOUNT: &str = "x402.usdc-holding";

/// The revenue-account prefix: the product revenue account is
/// `rev.x402.<product-id>` — what the weekly what-paid report groups on.
pub const REVENUE_ACCOUNT_PREFIX: &str = "rev.x402.";

/// The ledger currency this gate posts in: alpha `USDC`, 6-decimal minor
/// unit, numeric `N.A.` because USDC is not an ISO 4217 code.
pub const LEDGER_USDC: Currency = Currency {
    alpha: "USDC",
    numeric: "N.A.",
    minor_unit: Some(6),
};

/// Why a settlement entry could not be drafted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PostingError {
    /// The product id broke the product-tag slug grammar.
    #[error("product tag rejected: {0}")]
    ProductTag(String),
    /// The settled amount is outside the ledger's representable range.
    #[error("amount range: {0}")]
    Amount(#[from] MinorRangeError),
}

/// The revenue account for a product: `rev.x402.<product-id>`.
#[must_use]
pub fn revenue_account(product_id: &ProductId) -> String {
    format!("{REVENUE_ACCOUNT_PREFIX}{}", product_id.as_str())
}

/// The product dimension tag for a product: `x402.<product-id>`.
///
/// # Errors
///
/// [`PostingError::ProductTag`] when the slug grammar rejects the id.
pub fn product_tag(product_id: &ProductId) -> Result<ProductTag, PostingError> {
    ProductTag::new(format!("x402.{}", product_id.as_str()))
        .map_err(|e| PostingError::ProductTag(e.to_string()))
}

/// Draft the settlement entry for one settled call.
///
/// The entry is a draft; [`crate::sink::LedgerSink::post`] performs the
/// (version-checked, retried) posting. `date` is `YYYY-MM-DD`, `period` is
/// `YYYY-MM` — strings by design, per `double-entry`'s ledger model.
///
/// # Errors
///
/// [`PostingError`] when the product tag or amount cannot be built.
pub fn draft_settlement_entry(
    proof: &SettlementProof,
    product_id: &ProductId,
    date: &str,
    period: &str,
) -> Result<JournalEntry, PostingError> {
    let amount_minor = crate::currency_money::UsdcMinor::from_minor(proof.amount_minor)?;
    let amount = Amount::minor(amount_minor.as_i64(), LEDGER_USDC);
    let tag = product_tag(product_id)?;
    let entry_id = format!("x402-{}", proof.reference);

    let debit = Line::debit(HOLDING_ACCOUNT, amount)
        .with_memo(format!(
            "product={};settlement={}",
            product_id.as_str(),
            proof.reference
        ))
        .with_product(tag.clone());
    let credit = Line::credit(revenue_account(product_id), amount).with_product(tag);

    Ok(
        JournalEntry::draft(entry_id, date, period, vec![debit, credit]).with_memo(format!(
            "product={};settlement={};resource={}",
            product_id.as_str(),
            proof.reference,
            proof.resource
        )),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use double_entry::Ledger;
    use double_entry::Side;

    fn proof(reference: &str, amount_minor: u64) -> SettlementProof {
        SettlementProof {
            reference: reference.to_string(),
            payer: "0xabc".to_string(),
            amount_minor,
            resource: "/artifact/digest.weekly".to_string(),
            nonce: "n-1".to_string(),
        }
    }

    fn ledger_with_accounts(product_id: &ProductId) -> Ledger {
        let mut ledger = Ledger::new();
        ledger.add_account(double_entry::Account::new(
            HOLDING_ACCOUNT,
            "x402 USDC holding",
            double_entry::AccountType::Asset,
        ));
        ledger.add_account(double_entry::Account::new(
            revenue_account(product_id),
            "x402 revenue",
            double_entry::AccountType::Revenue,
        ));
        ledger
    }

    #[test]
    fn revenue_account_and_tag_grammar() {
        let id = ProductId::parse("digest.weekly").expect("valid");
        assert_eq!(revenue_account(&id), "rev.x402.digest.weekly");
        let tag = product_tag(&id).expect("valid slug");
        assert_eq!(tag.to_string(), "x402.digest.weekly");
    }

    #[test]
    fn entry_is_balanced_with_product_tag_on_both_legs() {
        let id = ProductId::parse("digest.weekly").expect("valid");
        let entry = draft_settlement_entry(&proof("tx-1", 50_000), &id, "2026-12-24", "2026-12")
            .expect("drafts");
        assert_eq!(entry.id, "x402-tx-1");
        assert!(entry.is_balanced());
        assert_eq!(entry.lines.len(), 2);
        let debit = entry.lines.first().expect("two legs");
        assert_eq!(debit.side, Side::Debit);
        assert_eq!(debit.account.as_str(), HOLDING_ACCOUNT);
        let credit = entry.lines.get(1).expect("two legs");
        assert_eq!(credit.side, Side::Credit);
        assert_eq!(credit.account.as_str(), "rev.x402.digest.weekly");
        for line in &entry.lines {
            assert_eq!(
                line.product.as_ref().expect("tagged").to_string(),
                "x402.digest.weekly"
            );
            assert_eq!(line.amount.currency.alpha, "USDC");
            assert_eq!(line.amount.currency.minor_unit, Some(6));
        }
        assert_eq!(
            entry.memo.as_deref(),
            Some("product=digest.weekly;settlement=tx-1;resource=/artifact/digest.weekly")
        );
    }

    #[test]
    fn posting_sets_balance_and_sums_to_zero() {
        // REQ-6 oracle: after one settled call, ledger.balance(rev.x402.<id>)
        // equals the price and holding + revenue sum to zero.
        let id = ProductId::parse("digest.weekly").expect("valid");
        let mut ledger = ledger_with_accounts(&id);
        let entry = draft_settlement_entry(&proof("tx-1", 50_000), &id, "2026-12-24", "2026-12")
            .expect("drafts");
        ledger.post(&entry, 0).expect("posts");
        assert_eq!(
            ledger.balance(&double_entry::AccountId::new("rev.x402.digest.weekly")),
            -50_000
        );
        assert_eq!(
            ledger.balance(&double_entry::AccountId::new(HOLDING_ACCOUNT)),
            50_000
        );
        let holding = ledger.balance(&double_entry::AccountId::new(HOLDING_ACCOUNT));
        let revenue = ledger.balance(&double_entry::AccountId::new("rev.x402.digest.weekly"));
        assert_eq!(holding + revenue, 0);
    }

    #[test]
    fn amount_out_of_range_is_named() {
        let id = ProductId::parse("digest.weekly").expect("valid");
        let bad = proof("tx-2", u64::MAX);
        assert!(matches!(
            draft_settlement_entry(&bad, &id, "2026-12-24", "2026-12"),
            Err(PostingError::Amount(_))
        ));
    }
}
