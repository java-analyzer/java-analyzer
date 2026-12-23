#!/usr/bin/env bash
#MISE description="Run diagnostic conformance against OpenJDK langtools negative fixtures via Dagger"
#USAGE flag "--phase <phase>" help="Diagnostic phase: syntax, semantic, or all" default="syntax"
#USAGE arg "[jdk_spec]" help="OpenJDK release spec: latest, lts, <N>, or <tag>" default="latest"
set -euo pipefail

dagger call diag-conformance \
  --phase="${usage_phase:-syntax}" \
  --jdk-spec="${usage_jdk_spec:-latest}" \
  export --path=target/conformance/diagnostics.json
