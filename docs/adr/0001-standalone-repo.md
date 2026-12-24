# ADR-0001: standalone repo, not an estate-workers edge

Status: accepted (2026-12-24, spec R5 ADR-D1)

## Context

The spec asked whether the x402 per-call rail should route on the
`estate-workers` edge, extend `pay-kit`, or stand alone.

## Decision

New repo `x402-gate`, workspace of three crates:

- `x402-gate-core` — pure logic (io-lane 4): catalog, pricing, posting
  shapes, facilitator trait. No network, no processes; every spec oracle
  tests here.
- `x402-gate-http` — axum server surface (io-lane 2): route mapping only.
- `x402-gate` — thin deployable binary (`serve`, `verify-chain`,
  `render-report`).

## Alternatives considered

- **Route on the `estate-workers` edge** — rejected: mixes a T3 money-path
  with a dev-machine worker fleet, couples deploy cadence to non-revenue
  workers, and the edge has no postgres/redis adjacency today.
- **Extend `pay-kit`** — rejected: pay-kit is webhook-verification-shaped
  (push); x402 is per-call-shaped (pull). Sharing posting *helpers* via
  dependency is right (the gate mirrors pay-kit's all-or-nothing posting
  pair); sharing a binary is not.

## Consequences

- The gate deploys on its own cadence to services01 (`/opt/stacks/
  x402-gate`), never on workstations (money-path runtime isolation).
- Pay-kit stays untouched; the two rails meet only in the ledger and the
  weekly what-paid report.
