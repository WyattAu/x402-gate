# AGENTS.md — x402-gate

Paid per-call x402 endpoints for estate S1 artifacts. Spec (build contract):
`need-radar/notes/monetization-pipeline/x402-wrapper.md`. Read `README.md`
first for the verdict and layout.

## Commands

- `cargo fmt --all`
- `cargo clippy --workspace --all-features --all-targets -- -D warnings`
- `cargo test --workspace --all-features`
- `cargo run -q -p x402-gate -- serve --config gate.toml`

## Hard rules

1. **Fixed-point money only.** All pricing/settlement math is USDC minor
   units via `decimal-money` (`UsdcMinor`, REQ-1) and `double-entry`
   `Amount::minor`. No `f64`, no bare integers in money paths — the
   `src/currency_money/` module denies float types by directory-scoped lint.
2. **Ordering is the product.** Verify → settle → post → serve, never
   reordered (REQ-5). A failing settlement reads no artifact bytes and
   drafts no entry; the `ordering::` oracle tests pin this.
3. **No network in tests.** Only `MockFacilitator` is reachable in tests and
   CI; the Roundhouse impl is feature `roundhouse`, compiled nowhere near a
   test binary. No postgres, no redis in tests (in-memory stores only).
4. **estate.data envelopes.** Every durable file is an `estate.data` v1
   envelope via `estate-data-kit` (catalog `x402gate.catalog.v1`, weekly
   `x402gate.settlements.weekly.v1`), atomic writes, BTreeMap payloads.
5. **Secrets are key files, never repo content.** Receiver address,
   facilitator credential, redis/pg DSNs load from the keys dir (0600,
   validated at spawn, REQ-9). Never echo contents; config references
   key-file *names* only.
6. **crates.io pins only.** No git/path deps outside the workspace
   (ADR-0004 documents the one this blocks today: ledger-pg 0.2.3).
7. **Advisory boundary.** The gate never edits need-radar state; the weekly
   report file is the only shared surface (REQ-12, need-radar AGENTS.md
   hard rule 1).
8. **The gate never runs on a workstation** — money-path runtime isolation
   (REQ-11, ADR-0001). The compose file is an artifact; deployment is an
   operator step through `ops/hosting` conventions.

## Conventions

- Conventional commits; REQ-tagged work traced in `REQUIREMENTS.md`.
- Workspace lints deny the panic family; test modules re-allow unwrap/expect
  under `cfg(test)` (estate precedent, axum-stack).
- Estate-wide standards: [engineering-standards](https://github.com/WyattAu/engineering-standards)
  and [OMNI-CORE.md](https://github.com/WyattAu/engineering-standards/blob/main/OMNI-CORE.md).
