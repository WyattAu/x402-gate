# ADR-0004: USDC in double-entry, and the ledger-pg version skew

Status: accepted (2026-12-24); **resolved** (2026-12-24): ledger-pg 0.2.3
published, the pg sink is wired.

## Context

Two version realities shaped the posting layer:

1. `double-entry`'s currency table is ISO 4217 — no USDC. Its `Currency`
   struct is openly constructible (`alpha`/`numeric`/`minor_unit`), so a
   ledger currency can be defined by the consumer.
2. crates.io `ledger-pg` **0.2.2** pins `double-entry =0.1.1`, which has no
   `ProductTag`. The gate's product dimension (REQ-6) needs `double-entry
   =0.1.2`'s `Line::with_product`. Cargo cannot hold `0.1.1` and `0.1.2` in
   one graph (semver-compatible band). ledger-pg **main** already carries
   0.2.3 (unpublished) built against `=0.1.2` with the product column
   persisted.

## Decision

- **USDC ledger currency**: the gate defines `posting::LEDGER_USDC =
  Currency { alpha: "USDC", numeric: "N.A.", minor_unit: Some(6) }` —
  explicit, documented, not an ISO guess. Pricing stays in
  `decimal-money` 2.0.0 (`Currency::USDC`, 6 dp); the boundary converts
  through `UsdcMinor::as_i64` into `Amount::minor`.
- **Posting shape** (REQ-6): one balanced entry per settled call — debit
  `x402.usdc-holding`, credit `rev.x402.<product-id>`, entry memo
  `product=<id>;settlement=<ref>;resource=<path>`, `ProductTag`
  `x402.<id>` on both legs. The per-product revenue account is what the
  weekly report groups on. The gate does not modify `double-entry`'s API.
- **Persistence (REQ-8)**: the `LedgerSink` trait carries the contract
  (post with bounded read-modify-post retry on version conflict — 8
  attempts — then `SinkError::Conflict`; balance; ensure_account). The
  in-memory sink wraps `double_entry::Ledger` for tests and dry-runs;
  `pg::PgLedgerSink` wraps `ledger-pg`'s `PgLedger` for production.

## Resolution (2026-12-24)

`ledger-pg` **0.2.3 published to crates.io**, pinning `double-entry
=0.1.2` — the version the gate posts with, so entries cross directly:
no version bridge, no renamed second dep. Landed:

- `crates/x402-gate-core/src/pg.rs` — `PgLedgerSink` (bounded
  `VersionConflict` retry), `sink_error` mapping, pure `chain_verdict`
  over `ChainVerification` (fixture-tested both verdicts), all under the
  non-default `pg` feature.
- `crates/x402-gate/src/main.rs` — `serve` builds the pg sink from the
  `pg-dsn` key file (`ensure_schema` → `PgLedger::connect`), falling back
  loudly to in-memory when unset; `verify-chain` walks
  `ledger_pg::verify_chain` and exits non-zero on `ChainBreak` so the
  systemd timer pages the fleet sys-check channel
  (`deploy/x402-gate-verify-chain.{service,timer}` artifacts).

## What was considered while blocked

- **Drop the product tag, post via ledger-pg 0.2.2 / double-entry 0.1.1** —
  rejected: REQ-6's per-product revenue account is what the weekly
  what-paid report (and need-radar's accept/reject multipliers) feed on;
  folding the dimension into memos only loses first-class grouping.
- **Duplicate ledger-pg's posting/chain logic over sqlx** — rejected:
  anti-dogfood; two implementations of tamper-evident posting is worse than
  a short, precisely-documented wait.
- **Git/path dependency on ledger-pg main** — rejected: estate convention
  is crates.io-pinned deps, and a money-path dependency that moves under
  CI is not acceptable.
