# ADR-0003: synchronous settle-before-serve, no payout queue

Status: accepted (2026-12-24, spec R5 ADR-D3)

## Context

Serving paid artifacts before value settles is exactly the fraud surface
pay-kit's "verify first, parse second, post last" rule exists to close. The
alternatives were verify-only-then-batch-settle, or pre-paid credit
balances.

## Decision

The request path is strictly **verify → settle → post → serve**, all
synchronous inside the request (`x402-gate-core::ordering::Gate::handle`).
A settlement that verifies but fails to settle returns 402 with reason
`settlement_failed`, reads no artifact bytes, and drafts no ledger entry.

## Alternatives considered

- **Verify-only, batch-settle from a queue** — rejected: serves paid
  artifacts before value settles.
- **Pre-paid credit balances** — rejected: needs accounts (non-goal, REQ-10;
  no free tier either).

## Consequences

- Accepted cost: facilitator latency on the hot path. Mitigated by the
  two-call facilitator contract (verify, settle) and small artifact bodies.
- Rate limits count **before** settlement (REQ-10): a buyer cannot spend
  facilitator latency past their own budget; failed settlements count
  against the buyer, which is the anti-abuse direction.
- The REQ-5 oracle pins the ordering mechanically: the artifact loader and
  ledger sink are recording doubles, and the test asserts zero invocations
  after a settle failure.
