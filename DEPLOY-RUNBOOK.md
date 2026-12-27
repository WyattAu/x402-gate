# DEPLOY-RUNBOOK — x402-gate on services01

The gate is built and fully oracle-tested. Deployment is staged on four
operator decisions that only you can make (money rails). Everything else
is prepared below. Estimated operator time: ~10 minutes.

## Operator decisions (the only blocker)

| Decision | Where it lands |
|----------|----------------|
| **Base USDC receiver address** — any wallet you control. This is where settlement lands. Generate nothing by hand: wrong keccak derivation = funds to an uncontrolled address. | `keys/receiver-address` (plain text address, 0600) |

Everything else is pre-staged or optional (verified against the code):
- `facilitator_url` defaults to the fleet's own `roundhouse.wyattau.com/x402`
  (estate service, `default_facilitator_url` in config.rs); the credential
  key is optional.
- `pg-dsn` is pre-staged from the estate's ledger key file (optional key,
  pg feature); confirm on services01 with `cat keys/pg-dsn | head -c 20`.
- Redis: the gate binary compiles WITHOUT the redis feature — the
  in-memory rate limiter + idempotency store are the single-instance
  design; no redis decision exists.
- DNS `x402.wyattau.com` already resolves (same Cloudflare pattern as the
  working stacks, verified 2026-12-27).

## Steps (services01, `ssh hosting01` → VM 165)

```bash
# Pre-staged by the agent (2026-12-27): dirs, gate.toml, pg-dsn.
# ONLY REMAINING STEP on services01:
cd /opt/stacks/x402-gate
printf '%s\n' '<BASE-USDC-ADDRESS>' > keys/receiver-address   # 0600

# Then (agent can run these on request):
docker compose build && docker compose up -d
docker compose exec x402-gate /srv/x402-gate/x402-gate --config /etc/x402-gate/gate.toml init-catalog
# publish the artifact from the workstation:
#   ~/dev/src/github.com/WyattAu/x402-gate/deploy/publish-feed.sh
curl -s https://x402.wyattau.com/healthz | jq .   # must be `healthy`

# REQ-8 live oracle: one real paid call from any x402 client wallet,
# then verify ONE balanced ledger posting on the Monday what-paid read.
```

## Traefik

`deploy/compose.yml` already carries the labels for
`x402.wyattau.com` (websecure, letsencrypt). Confirm the DNS record
exists before `compose up`.

## Product

`needradar.daily-feed` — $2.50/call (2,500,000 USDC minor units). Price is
operator-adjustable in the catalog (`init-catalog --force` rewrites, or
edit `state/catalog.json` on services01 directly — it is an estate.data
envelope; keep bytes deterministic).

**NOT sellable:** the diarista fulfilment report (promised free in ten
sent emails — a paid x402 listing would breach those promises).

## What is already prepared in-repo

- `config/gate.production.toml` — every non-secret field filled
- `deploy/publish-feed.sh` — workstation → services01 artifact push
- `init-catalog` subcommand — writes the seed catalog via the gate's own
  validator (grammar + USDC-representability checked by the same code
  that serves it)
- `deploy/compose.yml` — stack, traefik labels, healthcheck, local build
- `Dockerfile` — multi-stage rust build, slim runtime with wget
- On services01 (pre-staged 2026-12-27): dirs, gate.toml, pg-dsn key
