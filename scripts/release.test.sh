#!/usr/bin/env bash
# Tests release.sh's bump logic (run by moe-core's tests).
set -euo pipefail
source "$(dirname "$0")/release.sh"
check() { [[ $1 == "$2" ]] || { echo "expected $2, got $1" >&2; exit 1; }; }
check "$(next_version 2026.11.0.0 patch 2026.11)" 2026.11.1.0
check "$(next_version 2026.11.1.3 patch 2026.11)" 2026.11.2.0
check "$(next_version 2026.11.1.0 minor 2026.11)" 2026.11.1.1
check "$(next_version 2026.11.4.2 patch 2026.12)" 2026.12.0.0
check "$(next_version 2026.11.4.2 minor 2027.1)" 2027.1.0.0
check "$(next_version 2026.11.0.0 bogus 2026.11 2>/dev/null || echo fail)" fail
