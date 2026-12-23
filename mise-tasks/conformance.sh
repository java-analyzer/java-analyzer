#!/usr/bin/env bash
#MISE description="Run parser conformance checks against pinned library corpora via Dagger"
set -euo pipefail

dagger call conformance --jdk-spec=none export --path=target/conformance
