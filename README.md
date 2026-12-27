# x402-gate

Paid per-call x402 endpoints for the estate's S1 artifacts — USDC on Base,
settled into the estate ledger, one balanced posting per paid call.

**Verdict:** implements the build contract at
`need-radar/notes/monetization-pipeline/x402-wrapper.md` (spec R5),
REQ-1..REQ-12 — all twelve, with REQ-8's `ledger-pg` sink wired on
ledger-pg 0.2.3 (pins `double-entry =0.1.2`, product column persisted).
Everything is clippy `-D warnings` clean at all features and proven by
oracle tests — no live network, no real facilitator, no database in any
test (the REQ-8 live-postgres oracle is the operator's post-deploy run).

Deployment is pre-staged: `DEPLOY-RUNBOOK.md` carries the single
remaining operator decision (the Base USDC receiver address) and the
exact bring-up steps. Subcommands: `serve`, `verify-chain`,
`render-report`, `init-catalog` (seed catalog via the gate's own
validator).

```
GET /catalog                  → public product list (estate.data-backed)
GET /artifact/<product-id>    → 402 + payment requirements, or serve on settled payment
GET /healthz                  → catalog hash, chain status, facilitator reachability
```

## The ordering rule

**Verify → settle → post → serve.** A payment that verified but did not
settle is never served (REQ-5); a settlement proof posted twice leaves one
ledger entry (REQ-7); every settled call posts one balanced entry — debit
`x402.usdc-holding`, credit `rev.x402.<product-id>`, entry memo
`product=<id>;settlement=<ref>;resource=<path>` — tagged with the product
dimension via `double-entry` 0.1.2's `ProductTag` (REQ-6). Money is
fixed-point only: USDC minor units (6 dp) through `decimal-money` 2.0.0,
never floats (REQ-1).

## Layout

| Path | What |
|---|---|
| `crates/x402-gate-core` | Pure logic (io-lane 4): catalog, flow, facilitator trait + mock, posting, ordering pipeline, idempotency, rate limits, weekly report, key-file config, health |
| `crates/x402-gate-http` | Axum surface (io-lane 2): the three routes, 402/429/404 mapping |
| `crates/x402-gate` | The binary: `serve`, `verify-chain`, `render-report` |
| `docs/adr/` | ADR-0001..0004 — repo shape, facilitator default, sync settle, ledger-pg version skew |
| `config/gate.example.toml` | Settings template; secrets referenced as key-file names only |
| `deploy/compose.yml` | services01 stack artifact (traefik, healthcheck) — **deployment is an operator step; nothing here deploys** |

## Commands

```
cargo fmt --all
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo test --workspace --all-features
cargo run -p x402-gate -- serve --config gate.toml
```

## Pins (crates.io only — no git/path deps)

`decimal-money 2.0.0` (USDC, 6 dp), `double-entry =0.1.2` (`with_product`),
`idempotency-kit 1.0.1`, `estate-data-kit 0.1.0`, `axum-stack 1.0.0`,
`axum 0.8`; feature-gated: `reqwest 0.12` (roundhouse), `redis 0.27`.

## Status

| REQ | Status |
|---|---|
| 1 fixed-point USDC | done |
| 2 402 flow | done |
| 3 facilitator trait + mock | done (Roundhouse impl behind `roundhouse`, never in tests) |
| 4 catalog estate.data | done |
| 5 settle-before-serve | done (oracle: settle fail → nothing read, nothing posted) |
| 6 product-tagged posting | done |
| 7 idempotent postings | done |
| 8 ledger-pg + nightly chain walk | **blocked on ledger-pg 0.2.3 publishing** (ADR-0004); sink trait + bounded-conflict discipline in-tree, `verify-chain` refuses with the unblock condition |
| 9 key-file secrets | done |
| 10 rate limits, no free tier | done |
| 11 deployment artifact | done (compose; not deployed) |
| 12 weekly what-paid report | done |
