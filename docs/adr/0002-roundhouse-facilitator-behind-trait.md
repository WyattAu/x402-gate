# ADR-0002: Roundhouse Base facilitator default, behind a trait

Status: accepted (2026-12-24, spec R5 ADR-D2)

## Context

Verification and settlement must be delegated — the gate is not a
facilitator and holds no wallet keys that can move funds. The question was
which facilitator to default to and how hard to bind to it.

## Decision

`trait Facilitator` (`verify` → `VerifiedPayment`, `settle` →
`SettlementProof`) in `x402-gate-core`. The configured default targets the
Roundhouse Base mainnet facilitator (estate `roundhouse-x402` skill),
implemented in `facilitator_roundhouse.rs` behind the **non-default**
`roundhouse` feature — never compiled into test binaries. The in-crate
`MockFacilitator` is the only facilitator reachable in tests and CI.

## Alternatives considered

- **Self-hosted facilitator** — rejected: custody and key-handling creep
  (non-goal).
- **Coinbase CDP x402 facilitator** — rejected for now: third-party account
  requirement, US-restricted terms; revisit if Roundhouse settlement fees or
  latency disappoint.

## Consequences

- Base → another chain, or a second facilitator, is a config change plus
  one trait impl; the trait boundary is the real decision.
- The Roundhouse adapter is compile-checked (`--all-features` in CI) but
  exercised live only by the operator after deploy.
- The credential loads from the gate's key files (REQ-9); nothing is
  hardcoded.
