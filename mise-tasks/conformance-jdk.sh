#!/usr/bin/env bash
#MISE description="Run parser conformance against pinned corpora + OpenJDK (all|lts|latest|none|8,17,21..27) via Dagger"
#USAGE arg "[jdk_spec]" help="OpenJDK release spec: all, lts, latest, none, or comma/range subsets like 8,17,21..27" default="latest"
#USAGE flag "--preview-variants <mode>" help="Preview jtreg variant mode: auto, all, or none" default="auto" {
#USAGE   choices "auto" "all" "none"
#USAGE }
set -euo pipefail

dagger call conformance \
  --jdk-spec="${usage_jdk_spec:-latest}" \
  --preview-variants="${usage_preview_variants:-auto}" \
  export --path=target/conformance
