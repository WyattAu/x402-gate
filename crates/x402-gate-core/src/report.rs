//! The weekly what-paid state and its markdown render (REQ-12).
//!
//! Settled calls append to `x402gate.settlements.weekly.v1` (an
//! `estate.data` envelope, deterministic: `BTreeMap` payloads) and render
//! `report/what-paid-<isoweek>.md` — per product: call count, USDC settled,
//! distinct buyers. This file is the input need-radar's accept/reject
//! multipliers feed on; the gate never edits need-radar state (advisory-only
//! boundary, need-radar AGENTS.md hard rule 1).

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Datelike;
use chrono::Utc;
use estate_data_kit::EstateData;

use crate::catalog::ProductId;
use crate::currency_money::UsdcMinor;
use crate::facilitator::SettlementProof;

/// The envelope kind for the weekly settlements state.
pub const WEEKLY_KIND: &str = "x402gate.settlements.weekly.v1";

/// Why weekly state failed to load or save.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WeeklyError {
    /// The envelope or payload was rejected — loud, never silent.
    #[error("weekly state rejected: {0}")]
    Rejected(String),
    /// Reading or writing the file failed.
    #[error("weekly io failed: {0}")]
    Io(String),
}

/// An ISO week key, `YYYY-Www` (the report's own week key; the ledger's
/// `YYYY-MM` period is a different axis and stays untouched).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct IsoWeek(String);

impl IsoWeek {
    /// Wrap a caller-supplied week key (the bin's `--week` flag).
    #[must_use]
    pub fn from_key(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// The ISO week containing `at`.
    #[must_use]
    pub fn containing(at: DateTime<Utc>) -> Self {
        let iso = at.iso_week();
        Self(format!("{}-W{:02}", iso.year(), iso.week()))
    }

    /// The week key as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for IsoWeek {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Per-product weekly stats.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProductStats {
    /// Settled (metered) calls this week.
    pub calls: u64,
    /// USDC settled, minor units.
    pub settled_minor: u64,
    /// Distinct buyer wallets.
    pub buyers: BTreeSet<String>,
}

/// One week's stats, keyed by product.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WeekStats {
    /// Per-product totals.
    pub products: BTreeMap<ProductId, ProductStats>,
    /// Settlement references already folded in — re-running the same
    /// settlement changes nothing (idempotent state).
    pub settlement_refs: BTreeSet<String>,
}

/// The weekly settlements state: weeks keyed by ISO week.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WeeklySettlements {
    /// Weeks seen so far.
    pub weeks: BTreeMap<IsoWeek, WeekStats>,
}

impl EstateData for WeeklySettlements {
    const KIND: &'static str = WEEKLY_KIND;
}

impl WeeklySettlements {
    /// Fold one settled call into the week containing `at`.
    ///
    /// Returns `false` when this settlement reference was already folded in —
    /// a replay or re-run changes nothing.
    pub fn record(
        &mut self,
        product_id: &ProductId,
        proof: &SettlementProof,
        at: DateTime<Utc>,
    ) -> bool {
        let week = self.weeks.entry(IsoWeek::containing(at)).or_default();
        if !week.settlement_refs.insert(proof.reference.clone()) {
            return false;
        }
        let stats = week.products.entry(product_id.clone()).or_default();
        stats.calls += 1;
        stats.settled_minor += proof.amount_minor;
        stats.buyers.insert(proof.payer.clone());
        true
    }

    /// The stats for one week, if any were recorded.
    #[must_use]
    pub fn week(&self, week: &IsoWeek) -> Option<&WeekStats> {
        self.weeks.get(week)
    }

    /// Render the weekly report: per product — call count, USDC settled,
    /// distinct buyers.
    #[must_use]
    pub fn render_markdown(&self, week: &IsoWeek) -> Option<String> {
        let stats = self.weeks.get(week)?;
        let mut lines = Vec::new();
        lines.push(format!("# what-paid {}\n", week.as_str()));
        lines.push("| product | calls | USDC settled | distinct buyers |".to_string());
        lines.push("|---|---:|---:|---:|".to_string());
        let mut total_minor = Some(0_u64);
        let mut total_calls = 0_u64;
        for (product, stat) in &stats.products {
            let usdc = UsdcMinor::from_minor(stat.settled_minor)
                .map_or_else(|_| "unrepresentable".to_string(), UsdcMinor::render);
            total_minor = total_minor.and_then(|t| t.checked_add(stat.settled_minor));
            total_calls = total_calls.saturating_add(stat.calls);
            lines.push(format!(
                "| {product} | {} | {usdc} | {} |",
                stat.calls,
                stat.buyers.len()
            ));
        }
        let total_usdc = match total_minor.and_then(|t| UsdcMinor::from_minor(t).ok()) {
            Some(amount) => amount.render(),
            None => "unrepresentable".to_string(),
        };
        lines.push(format!("| total | {total_calls} | {total_usdc} | |"));
        Some(lines.join("\n"))
    }

    /// Load from an `estate.data` envelope; `Ok(None)` when absent.
    ///
    /// # Errors
    ///
    /// [`WeeklyError::Rejected`] on wrong kind/version/corruption.
    pub fn load(path: &std::path::Path) -> Result<Option<Self>, WeeklyError> {
        EstateData::load(path).map_err(|e| WeeklyError::Rejected(e.to_string()))
    }

    /// Save atomically with a caller-chosen stamp (deterministic bytes).
    ///
    /// # Errors
    ///
    /// [`WeeklyError`] on serialization or write failure.
    pub fn save_with_stamp(
        &self,
        path: &std::path::Path,
        updated_at: &str,
    ) -> Result<(), WeeklyError> {
        estate_data_kit::save_with_stamp(path, Self::KIND, self, updated_at)
            .map_err(|e| WeeklyError::Rejected(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn at(ymd: (i32, u32, u32)) -> DateTime<Utc> {
        chrono::NaiveDate::from_ymd_opt(ymd.0, ymd.1, ymd.2)
            .expect("valid date")
            .and_hms_opt(12, 0, 0)
            .expect("valid time")
            .and_utc()
    }

    fn proof(reference: &str, payer: &str, amount_minor: u64) -> SettlementProof {
        SettlementProof {
            reference: reference.to_string(),
            payer: payer.to_string(),
            amount_minor,
            resource: "/artifact/digest.weekly".to_string(),
            nonce: "n".to_string(),
        }
    }

    fn pid(id: &str) -> ProductId {
        ProductId::parse(id).expect("valid")
    }

    #[test]
    fn three_calls_two_products_render_exact_totals() {
        let mut weekly = WeeklySettlements::default();
        let week = IsoWeek::containing(at((2026, 12, 21))); // 2026-W52 check below
        // Three settled calls across two products.
        weekly.record(
            &pid("digest.weekly"),
            &proof("tx-1", "0xa", 50_000),
            at((2026, 12, 21)),
        );
        weekly.record(
            &pid("digest.weekly"),
            &proof("tx-2", "0xa", 50_000),
            at((2026, 12, 22)),
        );
        weekly.record(
            &pid("report.audit-q4"),
            &proof("tx-3", "0xb", 250_000),
            at((2026, 12, 23)),
        );

        let rendered = weekly.render_markdown(&week).expect("renders");
        assert!(
            rendered.contains("| digest.weekly | 2 | 0.100000 | 1 |"),
            "{rendered}"
        );
        assert!(
            rendered.contains("| report.audit-q4 | 1 | 0.250000 | 1 |"),
            "{rendered}"
        );
        assert!(
            rendered.contains("| total | 3 | 0.350000 | |"),
            "{rendered}"
        );
    }

    #[test]
    fn state_rerun_is_idempotent() {
        let mut weekly = WeeklySettlements::default();
        let when = at((2026, 12, 21));
        assert!(weekly.record(&pid("digest.weekly"), &proof("tx-1", "0xa", 50_000), when));
        // Same settlement reference folded in again: no double count.
        assert!(!weekly.record(&pid("digest.weekly"), &proof("tx-1", "0xa", 50_000), when));
        let stats = weekly
            .week(&IsoWeek::containing(when))
            .expect("week exists");
        let product = stats.products.get(&pid("digest.weekly")).expect("product");
        assert_eq!(product.calls, 1);
        assert_eq!(product.settled_minor, 50_000);
        assert_eq!(product.buyers.len(), 1);
    }

    #[test]
    fn envelope_roundtrip_is_deterministic() {
        let mut weekly = WeeklySettlements::default();
        let when = at((2026, 12, 21));
        weekly.record(&pid("digest.weekly"), &proof("tx-1", "0xa", 50_000), when);
        let dir = std::env::temp_dir().join(format!("x402-weekly-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("tmp");
        let path = dir.join("weekly.json");
        weekly
            .save_with_stamp(&path, "2026-12-24T00:00:00Z")
            .expect("saves");
        let loaded = WeeklySettlements::load(&path)
            .expect("loads")
            .expect("present");
        assert_eq!(loaded, weekly);
        // Wrong kind rejected.
        std::fs::write(
            &path,
            r#"{"fmt":"estate.data","ver":1,"kind":"needradar.weekly","updated_at":"","data":{}}"#,
        )
        .expect("write");
        assert!(WeeklySettlements::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_week_renders_nothing() {
        let weekly = WeeklySettlements::default();
        assert!(
            weekly
                .render_markdown(&IsoWeek::containing(at((2026, 12, 21))))
                .is_none()
        );
    }
}
