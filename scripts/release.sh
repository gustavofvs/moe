#!/usr/bin/env bash
# Cuts a release: ./scripts/release.sh patch|minor   (version scheme: ADR 0016)
#   patch: next release of the month (a new month restarts at YYYY.MM.0.0)
#   minor: a small fix on top of the current release (a new month still restarts at 0.0)
# Updates VERSION, Cargo.toml and Cargo.lock, commits "release vX" and tags vX. Never pushes.
set -euo pipefail

# next_version CURRENT KIND YYYY.MM  ->  new full version
next_version() {
  local cur=$1 kind=$2 ym=$3 y m p n
  IFS=. read -r y m p n <<<"$cur"
  if [[ "$y.$m" != "$ym" ]]; then echo "$ym.0.0"; return; fi
  case $kind in
    patch) echo "$y.$m.$((p + 1)).0" ;;
    minor) echo "$y.$m.$p.$((n + 1))" ;;
    *) echo "kind must be patch or minor" >&2; return 1 ;;
  esac
}

main() {
  cd "$(dirname "$0")/.."
  local kind=${1:-}
  [[ $kind == patch || $kind == minor ]] || { echo "usage: $0 patch|minor" >&2; exit 2; }
  [[ -z $(git status --porcelain) ]] || { echo "working tree is not clean" >&2; exit 1; }
  local new short
  new=$(next_version "$(tr -d '[:space:]' <VERSION)" "$kind" "$(date +%Y.%m | sed 's/\.0*/./')")
  short=${new%.*}
  printf '%s\n' "$new" >VERSION
  sed -i '' -E "/^\[workspace\.package\]/,/^\[/ s/^version = \".*\"/version = \"$short\"/" Cargo.toml
  cargo update --workspace --offline >/dev/null 2>&1 || cargo metadata --format-version 1 >/dev/null
  git add VERSION Cargo.toml Cargo.lock
  git commit -m "release v$new"
  git tag "v$new"
  echo "Tagged v$new. Nothing was pushed; to publish: git push origin HEAD v$new"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then main "$@"; fi
