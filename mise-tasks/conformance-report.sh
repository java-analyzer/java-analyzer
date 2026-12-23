#!/usr/bin/env bash
#MISE description="Run all verification tiers in parallel via Dagger and generate CONFORMANCE.md"
#USAGE flag "--out <path>" help="Output Markdown path" default="target/conformance/CONFORMANCE.md"
#USAGE flag "--update-if-changed" help="Only overwrite --out when substantive conformance metrics changed"
#USAGE flag "--strict" help="Exit 1 if clippy/tests failed or any unexpected findings exist"
#USAGE flag "--jdk-spec <spec>" help="OpenJDK release spec: all, lts, latest, none, or comma/range subsets like 8,17,21..27" default="all"
#USAGE flag "--preview-variants <mode>" help="Preview jtreg variant mode: auto, all, or none" default="auto" {
#USAGE   choices "auto" "all" "none"
#USAGE }
set -euo pipefail

rev=""
if [ -d ".jj" ] && command -v jj >/dev/null 2>&1; then
  rev="$(jj log -r @- --no-graph -T 'change_id.shortest(8) ++ " (" ++ commit_id.shortest(8) ++ ", " ++ description.first_line() ++ ")"' 2>/dev/null || true)"
elif command -v git >/dev/null 2>&1; then
  rev="$(git rev-parse --short HEAD 2>/dev/null || true)"
fi
[ -n "$rev" ] || rev="unknown"

args=(
  --revision="$rev"
  --jdk-spec="${usage_jdk_spec:-all}"
  --preview-variants="${usage_preview_variants:-auto}"
)
if [ "${usage_strict:-false}" = "true" ]; then
  args+=(--strict)
fi

dagger call conformance-report "${args[@]}" export --path=target/conformance

out_path="${usage_out:-target/conformance/CONFORMANCE.md}"
if [ "$out_path" != "target/conformance/CONFORMANCE.md" ]; then
  mkdir -p "$(dirname "$out_path")"
  if [ "${usage_update_if_changed:-false}" = "true" ] && { [ "$out_path" = "CONFORMANCE.md" ] || [ "$out_path" = "./CONFORMANCE.md" ]; }; then
    cp target/conformance/repo-root/CONFORMANCE.md "$out_path"
  else
    cp target/conformance/CONFORMANCE.md "$out_path"
  fi
fi
