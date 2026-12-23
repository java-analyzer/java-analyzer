#!/usr/bin/env bash
#MISE description="Run experimental/upcoming-preview parser conformance (jdk-head, valhalla) via Dagger"
#USAGE arg "[targets]" help="Experimental target IDs: all, jdk-head, valhalla (comma-separated)" default="all"
#USAGE flag "--out <dir>" help="Output directory for experimental conformance artifacts" default="target/conformance-experimental"
set -euo pipefail

dagger call conformance-experimental \
  --targets="${usage_targets:-all}" \
  export --path="${usage_out:-target/conformance-experimental}"
