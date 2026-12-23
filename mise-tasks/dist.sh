#!/usr/bin/env bash
#MISE description="Build a release archive, SHA256SUMS, and BUILD_INFO.json"
#USAGE flag "--bin-path <path>" help="Path to the compiled java-analyzer binary"
#USAGE flag "--target <triple>" help="Target triple [host target]"
#USAGE flag "--tag <tag>" help="Release tag (e.g. v0.1.0 or nightly) [v<workspace_version>]"
#USAGE flag "--completions-bin <path>" help="Host-runnable java-analyzer binary for completions when cross-compiling"
#USAGE flag "--out-dir <dir>" help="Output directory" default="target/dist"
set -euo pipefail

args=()
if [ -n "${usage_bin_path:-}" ]; then
  args+=(--bin-path "$usage_bin_path")
fi
if [ -n "${usage_target:-}" ]; then
  args+=(--target "$usage_target")
fi
if [ -n "${usage_tag:-}" ]; then
  args+=(--tag "$usage_tag")
fi
if [ -n "${usage_completions_bin:-}" ]; then
  args+=(--completions-bin "$usage_completions_bin")
fi
if [ -n "${usage_out_dir:-}" ]; then
  args+=(--out-dir "$usage_out_dir")
fi

cargo xtask dist "${args[@]}"
