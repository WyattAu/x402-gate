# Requirements: x402-gate

Build contract: `need-radar/notes/monetization-pipeline/x402-wrapper.md`
(spec R5, 2026-12-24). Every oracle is a cargo test over mocks — no live
network, no real facilitator, no database in any test.

Measurement tier (MS-1): x402-gate is **T3** — hot-path money: settle
gates serving, postings are revenue truth. Fixed-point money, bounded
retries, tamper-evident ledger discipline apply (DESIGN.md §6).

| REQ | Requirement | Oracle (test path) | Status |
|-----|-------------|--------------------|--------|
| 1 | Fixed-point money only; USDC 6 dp via decimal-money; no floats on the money path | `x402-gate-core currency_money::` (renders `"0.050000"`, parses `"USDC"`, 6 places, crypto) + directory-scoped float lint in `src/currency_money/clippy.toml` | done |
| 2 | 402 payment-required flow; requirements carry scheme/network/payTo/maxAmountRequired/resource/facilitator; amount equals catalog price exactly | `x402-gate-core flow::`, `x402-gate-http tests/flow.rs` | done |
| 3 | Facilitator behind a trait; MockFacilitator in-crate is the only facilitator in tests; Roundhouse impl cfg-gated behind non-default feature | `x402-gate-core facilitator::`; `facilitator_roundhouse.rs` compiled only under `--features roundhouse` | done |
| 4 | Catalog = estate.data `x402gate.catalog.v1`; wrong kind rejected; unknown product 404; price renders 6 dp | `x402-gate-core catalog::` | done |
| 5 | Settle-before-serve: settle failure → artifact bytes never read, no entry drafted, 402 `settlement_failed` | `x402-gate-core ordering::settle_failure_never_reads_artifact_or_posts` | done |
| 6 | One balanced JournalEntry per settled call; debit `x402.usdc-holding`, credit `rev.x402.<id>`, memo `product=…;settlement=…;resource=…`, product tag `x402.<id>` on both legs | `x402-gate-core posting::` | done |
| 7 | Idempotent payment→ledger: `IdempotencyKey::derive("x402gate.settlement", proof bytes)`; replay posts once, balances unchanged | `x402-gate-core ordering::replay_posts_once_and_replays_outcome`, `idempotency::` | done |
| 8 | ledger-pg persistence with bounded version-conflict retry; nightly hash-chain verification, non-zero exit on ChainBreak | sink trait + bounded retry (`sink::`); `verify-chain` subcommand — **BLOCKED on ledger-pg 0.2.3 publishing** (ADR-0004); live-DB oracle (`cargo test -p ledger-pg --test postgres`) is ledger-pg-side, operator-run | blocked (upstream release) |
| 9 | Secrets via key files (0600) under the keys dir; missing / 0644 / out-of-tree symlink each refuse startup with a named reason | `x402-gate-core config::` | done |
| 10 | Per-buyer token bucket (30/min default), daily ceiling (500 default), 429 + `Retry-After ≥ 1`; no free tier; `$0` product serves without X-PAYMENT | `x402-gate-core ratelimit::`, `x402-gate-http tests/ratelimit.rs` | done |
| 11 | services01 stack behind traefik, healthcheck on `/healthz`; artifact only — deployment is an operator step | `deploy/compose.yml` (+ nightly chain timer artifacts); oracle is operator-side after deploy | artifact done |
| 12 | Weekly settlements state `x402gate.settlements.weekly.v1` + `report/what-paid-<isoweek>.md`; three calls/two products render exact totals; re-run idempotent | `x402-gate-core report::` | done |

## N/A items (MS-1)

- MS-5/MS-6/MS-7 do not apply to `x402-gate-http`/`x402-gate` (thin mapping
  over the core pipeline; measured through the core oracles).
- REQ-8's live-postgres oracle cannot run in CI (no services01 dependency in
  tests); it is the operator's post-publish verification step.
