//! The `ledger-pg` sink (feature `pg`, REQ-8): production postings into
//! `PgLedger`, plus the nightly hash-chain verification the fleet pages on.
//!
//! ledger-pg 0.2.3 pins `double-entry =0.1.2` — the version this gate
//! posts with — so [`JournalEntry`] drafts cross directly, product
//! dimension included (`Line.product` is persisted in the `ledger_lines`
//! table; ADR-0004). Version conflicts retry read-modify-post, bounded by
//! [`crate::sink::MAX_POST_RETRIES`]; a persisting conflict is
//! `SinkError::Conflict`, never a silent drop.

use ledger_pg::PgLedger;
use ledger_pg::PgLedgerError;

use crate::sink::ChartClass;
use crate::sink::LedgerSink;
use crate::sink::MAX_POST_RETRIES;
use crate::sink::SinkError;

/// Why a ledger-pg failure mapped the way it did (unit-test surface).
#[must_use]
pub fn sink_error(err: &PgLedgerError) -> SinkError {
    match err {
        PgLedgerError::VersionConflict { .. } => SinkError::Conflict,
        PgLedgerError::Database(sqlx_err) => SinkError::Backend(sqlx_err.to_string()),
        other => SinkError::Refused(other.to_string()),
    }
}

/// The production sink over [`PgLedger`].
#[derive(Clone)]
pub struct PgLedgerSink {
    ledger: PgLedger,
}

impl PgLedgerSink {
    /// Wrap a connected tenant-scoped handle.
    #[must_use]
    pub fn new(ledger: PgLedger) -> Self {
        Self { ledger }
    }

    /// The underlying handle (chain verification, balances with currency).
    #[must_use]
    pub fn handle(&self) -> &PgLedger {
        &self.ledger
    }
}

#[async_trait::async_trait]
impl LedgerSink for PgLedgerSink {
    async fn post(&self, entry: &double_entry::JournalEntry) -> Result<u64, SinkError> {
        for _ in 0..MAX_POST_RETRIES {
            match self.ledger.post(entry).await {
                Ok(version) => return Ok(version),
                // Optimistic concurrency: PgLedger re-reads the tenant
                // version inside post, so a plain retry IS the
                // read-modify-post (REQ-8) — bounded.
                Err(PgLedgerError::VersionConflict { .. }) => {}
                Err(other) => return Err(sink_error(&other)),
            }
        }
        Err(SinkError::Conflict)
    }

    async fn balance(&self, account: &str) -> Result<i64, SinkError> {
        self.ledger
            .balance(account, crate::posting::LEDGER_USDC.alpha)
            .await
            .map_err(|err| sink_error(&err))
    }

    async fn ensure_account(
        &self,
        _id: &str,
        _name: &str,
        _kind: ChartClass,
    ) -> Result<(), SinkError> {
        // PgLedger stores postings, not a chart: account existence is the
        // caller's discipline (ledger-pg's own contract). Nothing to do.
        Ok(())
    }

    async fn posted_entry_ids(&self) -> Result<Vec<String>, SinkError> {
        let entries = self
            .ledger
            .posted_entries()
            .await
            .map_err(|err| sink_error(&err))?;
        Ok(entries.into_iter().map(|entry| entry.id).collect())
    }
}

/// The nightly walk's verdict (REQ-8): `Ok(chained)` on an intact chain,
/// `Err(detail)` on a `ChainBreak` — the caller exits non-zero so the
/// systemd timer's failure pages the fleet sys-check channel. Pure so the
/// fixture tests can pin both verdicts without a database.
///
/// # Errors
///
/// The `ChainBreak` detail when the walk found a break.
pub fn chain_verdict(verification: &ledger_pg::ChainVerification) -> Result<usize, String> {
    match &verification.broken_at {
        None => Ok(verification.chained),
        Some(break_at) => Err(format!(
            "ChainBreak at version {} (entry {}): {}",
            break_at.version,
            break_at.entry_id,
            match &break_at.reason {
                ledger_pg::ChainBreakReason::HashMismatch => "stored hash mismatch",
                ledger_pg::ChainBreakReason::EntryMissing => "chain references a missing entry",
            }
        )),
    }
}

#[cfg(test)]
mod tests {
    use ledger_pg::ChainBreak;
    use ledger_pg::ChainBreakReason;
    use ledger_pg::ChainVerification;
    use ledger_pg::PgLedgerError;

    use super::*;

    #[test]
    fn version_conflict_maps_to_conflict() {
        let err = PgLedgerError::VersionConflict {
            tenant: "x402gate".to_string(),
            expected: 3,
        };
        assert_eq!(sink_error(&err), SinkError::Conflict);
    }

    #[test]
    fn unbalanced_maps_to_refused_with_detail() {
        let err = PgLedgerError::Unbalanced {
            entry: "e-1".to_string(),
            currency: "USDC".to_string(),
            debits: 100,
            credits: 90,
        };
        let mapped = sink_error(&err);
        assert!(matches!(mapped, SinkError::Refused(_)));
        assert!(mapped.to_string().contains("unbalanced"));
    }

    #[test]
    fn healthy_chain_verdict_is_the_entry_count() {
        let verification = ChainVerification {
            chained: 41,
            broken_at: None,
        };
        assert_eq!(chain_verdict(&verification), Ok(41));
    }

    #[test]
    fn broken_chain_verdict_names_the_break() {
        let verification = ChainVerification {
            chained: 0,
            broken_at: Some(ChainBreak {
                version: 7,
                entry_id: "x402-tx-9".to_string(),
                reason: ChainBreakReason::HashMismatch,
            }),
        };
        let err = chain_verdict(&verification).expect_err("must fail");
        assert!(err.contains("version 7"), "{err}");
        assert!(err.contains("x402-tx-9"), "{err}");
        assert!(err.contains("hash mismatch"), "{err}");
    }
}
