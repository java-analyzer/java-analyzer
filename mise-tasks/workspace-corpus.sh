#!/usr/bin/env bash
#MISE description="Fetch and inspect real-world Java repos in parallel via Dagger"
#USAGE arg "[repos]" var=#true help="Optional repository IDs to inspect (defaults to all)"
set -euo pipefail

repos_arg=""
if [ -n "${usage_repos:-}" ]; then
  eval "selected=($usage_repos)"
  repos_arg="$(IFS=,; echo "${selected[*]}")"
fi
dagger call workspace-corpus --repos="$repos_arg" export --path=target/workspace-corpus
