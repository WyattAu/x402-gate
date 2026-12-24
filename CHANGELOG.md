# Changelog

## 0.1.0 (2026-12-24)

Initial implementation of the x402-gate build contract
(`need-radar/notes/monetization-pipeline/x402-wrapper.md`, spec R5).

- REQ-1..REQ-7, REQ-9..REQ-12 implemented with oracle tests over mocks
  (no network, no real facilitator, no database in tests).
- REQ-8's `ledger-pg` sink blocked on ledger-pg 0.2.3 publishing
  (ADR-0004): crates.io 0.2.2 pins `double-entry =0.1.1`, incompatible
  with the gate's 0.1.2 postings.
- Deps pinned from crates.io: decimal-money 2.0.0, double-entry =0.1.2,
  idempotency-kit 1.0.1, estate-data-kit 0.1.0, axum-stack 1.0.0, axum 0.8.
