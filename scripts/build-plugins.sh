#!/bin/bash
# Builds the bundled plugins (plugins/*) and copies them into assets/plugins,
# where the app (and bundle.sh) pick them up as built-ins.
set -e
cd "$(dirname "$0")/../plugins"
# bun links node_modules as APFS clones of its global cache: near-free per checkout.
[ -d node_modules ] || bun install
mkdir -p ../assets/plugins
for p in backboard deploy scm stats-band; do
  [ -d "$p" ] || continue  # deploy is private (gitignored), absent in public checkouts
  (cd "$p" && bunx moe-plugin build)
  cp "$p/dist/plugin.wasm" "../assets/plugins/$p.wasm"
  cp "$p/plugin.json" "../assets/plugins/$p.json"
  rm -rf "../assets/plugins/$p.locales"
  [ -d "$p/locales" ] && cp -R "$p/locales" "../assets/plugins/$p.locales"
done
