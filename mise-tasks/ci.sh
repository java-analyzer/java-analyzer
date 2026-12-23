#!/usr/bin/env bash
#MISE description="Run full CI suite (Rust, Zed, VS Code) hermetically via Dagger"
set -euo pipefail

dagger call ci
