#!/usr/bin/env bash
#MISE description="Synchronize or verify release version strings across workspace manifests"
#USAGE flag "--check" help="Verify version synchronization across workspace manifests without modifying files"
#USAGE arg "[version]" help="Target SemVer version (e.g. 0.1.0 or 0.2.0-rc.1)"
set -euo pipefail

args=()
if [ -n "${usage_version:-}" ]; then
  args+=("$usage_version")
fi
if [ "${usage_check:-false}" = "true" ]; then
  args+=(--check)
fi

cargo xtask release-prep "${args[@]}"
