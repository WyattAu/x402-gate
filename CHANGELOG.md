# Changelog

## 0.1.0 (2026-12-24)

Initial implementation of the x402-gate build contract
(`need-radar/notes/monetization-pipeline/x402-wrapper.md`, spec R5).

- REQ-1..REQ-12 implemented. REQ-1..7, 9..12 with oracle tests over mocks;
  REQ-8's `ledger-pg` sink wired on **ledger-pg 0.2.3** (pins
  `double-entry =0.1.2`, product dimension persisted): `PgLedgerSink` with
  bounded version-conflict retry, `verify-chain` nightly walk exiting
  non-zero on `ChainBreak`, `chain_verdict` fixture-tested. The live
  postgres oracle is the operator's post-deploy step.
- Deps pinned from crates.io: decimal-money 2.0.0, double-entry =0.1.2,
  idempotency-kit 1.0.1, estate-data-kit 0.1.0, axum-stack 1.0.0, axum 0.8,
  ledger-pg 0.2.3.
