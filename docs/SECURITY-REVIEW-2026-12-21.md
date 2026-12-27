# Security review — 2026-12-21 (estate registry flow)

Read-only review of the x402 payment gate. Findings also registered in
WyattAu/estate-registries incidents/ (class: security, invariant:
inv-money-path).

## Confirmed

| Sev | Where | Issue | Fix |
|---|---|---|---|
| HIGH | src/facilitator_roundhouse.rs:131 | `amount_minor` copied from the gate's own requirements — the REQ-2 check (ordering.rs:323) compares catalog price to itself and can never fire | Feed a facilitator-attested amount (or parsed signed payload) into VerifiedPayment |
| HIGH | src/main.rs:223-231 | Health snapshot initialized Unknown and never written (no writer exists) — /healthz permanently 503, watchdog restart-loop wipes rate-limit buckets | Wire a periodic probe writer or change the check |
| MED | src/facilitator_roundhouse.rs:130 + src/ratelimit.rs:109 | Payer falls back to buyer-controlled parsed field; fresh payer = fresh budget; limiter BTreeMap never evicts | Require attested payer (fail closed); cap/evict keys |
| MED | src/facilitator_roundhouse.rs:141-165 | Settle sends reconstructed payload (no signature, pay_to:"", asset:"", timeout 0) | Forward original verified requirements + raw payload |
| MED | src/facilitator_roundhouse.rs:47-51 | reqwest client has no timeout — hung facilitator hangs handlers | Explicit connect + total timeouts |
| LOW | src/main.rs:170-171 | Redis fallback to MemoryStore silent; replay claims lost on restart | Warn loudly; document the loss window |
| LOW | src/ordering.rs:310 | Rate limit runs after the outbound facilitator call (unauthenticated amplification) | Rate-limit before outbound calls |
| LOW | src/ordering.rs:289 + x402-gate-http/lib.rs:106 | Free products bypass rate limits; Served response lacks Cache-Control: no-store with payer address in receipt | Limit free tier; add no-store |

## Concerns (unverifiable from code)

- Roundhouse verify strictness (signed amount vs maxAmountRequired) is the
  sole real amount control — needs its contract/conformance test.
- Settle-then-post-fail strands a paid buyer (money moved, 402 returned) —
  needs a reconciliation path.

## Checked and clean

Key/secret handling (0600, symlink-escape check, fail-startup on missing
receiver, no key material in logs/tests); amount math (i64 checked, floats
denied, balanced entries); client error surface (reason prefixes only);
artifact path traversal (catalog grammar rejects `..`/leading `/`);
dependencies (pinned, no alloy/ethers, gate holds no signing keys).

## Top-3

1. Attested amount into VerifiedPayment + intact requirements to settle
   (restores REQ-2 as a real control).
2. Health probe writer (ends the restart loop resetting rate limits).
3. Attested payer + limiter eviction + reqwest timeouts.
