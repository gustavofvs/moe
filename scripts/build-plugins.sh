#!/bin/bash
# Builds the bundled plugins (plugins/*) and copies them into assets/plugins,
# where the app (and bundle.sh) pick them up as built-ins.
set -e
cd "$(dirname "$0")/../plugins"
[ -d node_modules ] || npm install --no-audit --no-fund
mkdir -p ../assets/plugins
for p in backboard deploy stats-band; do
  (cd "$p" && npx moe-plugin build)
  cp "$p/dist/plugin.wasm" "../assets/plugins/$p.wasm"
  cp "$p/plugin.json" "../assets/plugins/$p.json"
done
