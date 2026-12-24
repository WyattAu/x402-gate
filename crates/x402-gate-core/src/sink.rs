//! The ledger sink: where settled entries post.
//!
//! The gate's posting contract is [`LedgerSink::post`]: one draft entry in,
//! one posted (balanced, immutable) entry out, guarded by optimistic
//! version concurrency with bounded read-modify-post retries (REQ-8's
//! discipline). [`InMemoryLedger`] wraps the estate [`double_entry::Ledger`]
//! for tests and CI; `x402-gate-core::pg` (feature `pg`) implements the same
//! trait over `ledger-pg`'s `PgLedger` for production.

use std::sync::RwLock;

use double_entry::JournalEntry;
use double_entry::Ledger;

/// How many times a post may retry on a version conflict before giving up.
pub const MAX_POST_RETRIES: u32 = 8;

/// Why a posting could not land.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SinkError {
    /// The entry was refused (unbalanced, unknown account, closed period…).
    #[error("posting refused: {0}")]
    Refused(String),
    /// The entry id is already in the ledger: this exact settlement posted
    /// before (idempotency belt-and-suspenders; see [`SinkError::Conflict`]).
    #[error("entry already posted: {0}")]
    AlreadyPosted(String),
    /// The version moved under us more than [`MAX_POST_RETRIES`] times.
    #[error("version conflict persisted after {MAX_POST_RETRIES} retries")]
    Conflict,
    /// The sink backend failed (io, database).
    #[error("sink backend failed: {0}")]
    Backend(String),
}

/// Where the gate posts settled entries and reads balances.
///
/// Single-currency by contract: every posting is USDC, so balances are keyed
/// by account alone.
#[async_trait::async_trait]
pub trait LedgerSink: Send + Sync {
    /// Post one draft entry, returning the ledger's new version.
    ///
    /// # Errors
    ///
    /// [`SinkError`] per its variants; implementors retry version conflicts
    /// bounded by [`MAX_POST_RETRIES`].
    async fn post(&self, entry: &JournalEntry) -> Result<u64, SinkError>;

    /// The signed balance of one account in USDC minor units.
    ///
    /// # Errors
    ///
    /// [`SinkError::Backend`] on backend failure.
    async fn balance(&self, account: &str) -> Result<i64, SinkError>;

    /// Ensure an account exists in the chart (postings refuse unknown
    /// accounts). Idempotent.
    ///
    /// # Errors
    ///
    /// [`SinkError::Backend`] on backend failure.
    async fn ensure_account(&self, id: &str, name: &str, kind: ChartClass)
    -> Result<(), SinkError>;

    /// All posted entry ids, oldest first — health and audit surfaces.
    ///
    /// # Errors
    ///
    /// [`SinkError::Backend`] on backend failure.
    async fn posted_entry_ids(&self) -> Result<Vec<String>, SinkError>;
}

/// The account classes a chart entry can take (mirror of
/// [`double_entry::AccountType`], kept so sink callers do not depend on
/// `double-entry` types directly).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartClass {
    /// Assets — normal balance debit.
    Asset,
    /// Revenue — normal balance credit.
    Revenue,
    /// Expenses — normal balance debit.
    Expense,
    /// Liabilities — normal balance credit.
    Liability,
    /// Equity — normal balance credit.
    Equity,
}

impl From<ChartClass> for double_entry::AccountType {
    fn from(class: ChartClass) -> Self {
        match class {
            ChartClass::Asset => Self::Asset,
            ChartClass::Revenue => Self::Revenue,
            ChartClass::Expense => Self::Expense,
            ChartClass::Liability => Self::Liability,
            ChartClass::Equity => Self::Equity,
        }
    }
}

/// The in-memory sink over the estate [`double_entry::Ledger`] — what tests,
/// CI, and (optionally) a cold-start dry-run use.
#[derive(Debug, Default)]
pub struct InMemoryLedger {
    ledger: RwLock<Ledger>,
}

impl InMemoryLedger {
    /// An empty ledger — no accounts, no entries.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_read(&self) -> std::sync::RwLockReadGuard<'_, Ledger> {
        match self.ledger.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_write(&self) -> std::sync::RwLockWriteGuard<'_, Ledger> {
        match self.ledger.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[async_trait::async_trait]
impl LedgerSink for InMemoryLedger {
    async fn post(&self, entry: &JournalEntry) -> Result<u64, SinkError> {
        for _ in 0..MAX_POST_RETRIES {
            let expected = {
                let ledger = self.lock_read();
                ledger.version()
            };
            let mut ledger = self.lock_write();
            match ledger.post(entry, expected) {
                Ok(version) => return Ok(version),
                // Another writer moved the ledger: re-read and retry, bounded.
                Err(double_entry::PostError::VersionConflict { .. }) => {}
                Err(double_entry::PostError::DuplicateId { id }) => {
                    return Err(SinkError::AlreadyPosted(id));
                }
                Err(err) => return Err(SinkError::Refused(err.to_string())),
            }
        }
        Err(SinkError::Conflict)
    }

    async fn balance(&self, account: &str) -> Result<i64, SinkError> {
        let ledger = self.lock_read();
        Ok(ledger.balance(&double_entry::AccountId::new(account)))
    }

    async fn ensure_account(
        &self,
        id: &str,
        name: &str,
        kind: ChartClass,
    ) -> Result<(), SinkError> {
        let mut ledger = self.lock_write();
        ledger.add_account(double_entry::Account::new(id, name, kind.into()));
        Ok(())
    }

    async fn posted_entry_ids(&self) -> Result<Vec<String>, SinkError> {
        let ledger = self.lock_read();
        Ok(ledger
            .posted_entries()
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use double_entry::Line;
    use double_entry::money::Currency;

    use super::*;

    fn two_leg_entry() -> JournalEntry {
        let usdc = Currency {
            alpha: "USDC",
            numeric: "N.A.",
            minor_unit: Some(6),
        };
        let amount = double_entry::money::Amount::minor(1_000, usdc);
        JournalEntry::draft(
            "e-1",
            "2026-12-24",
            "2026-12",
            vec![Line::debit("a", amount), Line::credit("b", amount)],
        )
    }

    #[tokio::test]
    async fn posts_and_balances() {
        let sink = InMemoryLedger::new();
        sink.ensure_account("a", "A", ChartClass::Asset)
            .await
            .expect("ok");
        sink.ensure_account("b", "B", ChartClass::Revenue)
            .await
            .expect("ok");
        let entry = two_leg_entry();
        let v1 = sink.post(&entry).await.expect("posts");
        assert_eq!(v1, 1);
        assert_eq!(sink.balance("a").await.expect("balance"), 1_000);
        assert_eq!(sink.balance("b").await.expect("balance"), -1_000);
        let ids = sink.posted_entry_ids().await.expect("ids");
        assert_eq!(ids, vec!["e-1".to_string()]);
    }

    #[tokio::test]
    async fn unknown_account_is_refused_with_reason() {
        let sink = InMemoryLedger::new();
        let err = sink.post(&two_leg_entry()).await.expect_err("refused");
        assert!(matches!(err, SinkError::Refused(_)));
        assert!(err.to_string().contains("account"));
    }

    #[tokio::test]
    async fn duplicate_entry_id_is_already_posted() {
        let sink = InMemoryLedger::new();
        sink.ensure_account("a", "A", ChartClass::Asset)
            .await
            .expect("ok");
        sink.ensure_account("b", "B", ChartClass::Revenue)
            .await
            .expect("ok");
        sink.post(&two_leg_entry()).await.expect("first posts");
        let err = sink.post(&two_leg_entry()).await.expect_err("duplicate");
        assert!(matches!(err, SinkError::AlreadyPosted(_)));
    }
}
