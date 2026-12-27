# Plan ledger — x402-gate

Build contract: `need-radar/notes/monetization-pipeline/x402-wrapper.md` (spec R5).
Task: implement REQ-1..12, standalone repo, crates.io-pinned deps, no deploy.

| Task | Status | Evidence | Next |
|------|--------|----------|------|
| Read spec + ADR decisions | done | spec lines 1-205 | — |
| Confirm dep APIs | done | registry src + extracts | — |
| Scaffold workspace + docs + CI | done | Cargo.toml, ci.yml, ADRs, README, REQUIREMENTS | — |
| x402-gate-core | done | 13 modules, 57 unit tests green | — |
| x402-gate-http | done | flow.rs (6 tests), ratelimit.rs (3 tests) green | — |
| x402-gate bin | done | serve / verify-chain (blocked, named) / render-report | — |
| Gate: fmt + clippy -D warnings (all-features) + tests | done | 66/66 pass | git |
| REQ-8 pg sink | done | ledger-pg 0.2.3 published; `pg.rs` (PgLedgerSink + chain_verdict), bin serve/verify-chain wired; 4 fixture tests | operator live-DB oracle post-deploy |
| git init, commits, lease, remote, push | done | github.com/WyattAu/x402-gate | — |
| init-catalog subcommand + smoke test | done | writes x402gate.catalog.v1 via own validator; refuses clobber | — |
| deploy pre-staging | done | services01 dirs+gate.toml+pg-dsn; Dockerfile; compose build; runbook (ONE operator decision: receiver-address) | DEPLOY-RUNBOOK.md |

Pin decisions: decimal-money 2.0.0, double-entry =0.1.2, idempotency-kit
1.0.1, estate-data-kit 0.1.0, axum-stack 1.0.0, axum 0.8, redis 0.27,
reqwest 0.12 (feature roundhouse).
