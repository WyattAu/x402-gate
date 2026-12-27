# DEPLOY-RUNBOOK — x402-gate on services01

The gate is built and fully oracle-tested. Deployment is staged on four
operator decisions that only you can make (money rails). Everything else
is prepared below. Estimated operator time: ~10 minutes.

## Operator decisions (the only blockers)

| # | Decision | Where it lands |
|---|----------|----------------|
| 1 | **Base USDC receiver address** — any wallet you control. This is where settlement lands. | `keys/receiver-address` (plain text address, 0600) |
| 2 | **Roundhouse facilitator URL + credential** — from the roundhouse-x402 setup (discovery URL + API key) | `gate.toml` `facilitator_url`, `keys/facilitator-credential` |
| 3 | **Ledger DSN** — the production ledger DB (`accounting-postgres-ledger`, services01 :15432; URL in `~/.config/opencode/keys/ledger-db-url`) | `keys/pg-dsn` |
| 4 | **Redis URL** — rate-limit + idempotency backend (or run one in the stack) | `keys/redis-url` |

## Steps (services01, `ssh hosting01` → VM 165)

```bash
# 1. Stack dir + keys (0600, never committed)
mkdir -p /opt/stacks/x402-gate/{state,report,artifacts/needradar,keys}
cd /opt/stacks/x402-gate
printf '%s\n' '<BASE-USDC-ADDRESS>' > keys/receiver-address
printf '%s\n' '<ROUNDHOUSE-CREDENTIAL>' > keys/facilitator-credential
printf '%s\n' '<POSTGRES-DSN>'        > keys/pg-dsn
printf '%s\n' '<REDIS-URL>'           > keys/redis-url
chmod 600 keys/*

# 2. Config (deploy/config/gate.production.toml from the repo) — check
#    facilitator_url matches the real Roundhouse discovery URL
cp gate.production.toml gate.toml   # after scp from the repo

# 3. Build the image (repo has no published image yet)
#    from a checkout of this repo on services01:
docker build -t ghcr.io/wyattau/x402-gate:latest .
#    (or adjust compose.yml `image:` to a locally built tag)

# 4. Seed the catalog (gate's own code; refuses to clobber without --force)
docker run --rm -v .:/srv/x402-gate ghcr.io/wyattau/x402-gate:latest \
  init-catalog --config /etc/x402-gate/gate.toml   # mount gate.toml read-only

# 5. Publish the artifact (from the WORKSTATION, after need-radar run):
#    ~/dev/src/github.com/WyattAu/x402-gate/deploy/publish-feed.sh
#    (wire it into the daily pipeline-scan once the gate is live)

# 6. Up + verify
docker compose up -d
curl -s https://x402.wyattau.com/catalog | jq .
curl -s https://x402.wyattau.com/healthz | jq .   # must be `healthy`

# 7. REQ-8 live oracle (post-deploy, from the repo):
cargo run -q -p x402-gate -- verify-chain --config gate.toml
#    + one real paid call from any x402 client wallet, then:
curl -s https://x402.wyattau.com/catalog >/dev/null   # sanity
#    and confirm ONE balanced ledger posting on the Monday what-paid read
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
- `deploy/compose.yml` — stack, traefik labels, healthcheck
