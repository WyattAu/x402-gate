#!/usr/bin/env bash
# publish-feed.sh — push need-radar's public demand feed to the x402-gate
# artifact root on services01. Run AFTER `need-radar run` (daily scan does
# this at 08:10 once the gate is live). Never touches key material.
set -euo pipefail

REPO="$HOME/dev/src/github.com/WyattAu/need-radar"
FEED="$REPO/state/public-feed.json"
DEST_HOST="wyatt@192.168.0.136"
DEST_KEY="$HOME/.config/opencode/keys/hosting01-deploy-ed25519"
DEST_DIR="/opt/stacks/x402-gate/artifacts/needradar"

if [[ ! -f "$FEED" ]]; then
  echo "publish-feed: $FEED missing — run 'need-radar run' first" >&2
  exit 1
fi

ssh -i "$DEST_KEY" "$DEST_HOST" "mkdir -p $DEST_DIR"
scp -q -i "$DEST_KEY" "$FEED" "$DEST_HOST:$DEST_DIR/public-feed.json.new"
ssh -i "$DEST_KEY" "$DEST_HOST" "mv $DEST_DIR/public-feed.json.new $DEST_DIR/public-feed.json"
echo "publish-feed: $(python3 -c "import json;d=json.load(open('$FEED'));print(d['data']['count'])") items published"
