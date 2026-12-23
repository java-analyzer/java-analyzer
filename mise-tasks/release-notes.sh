#!/usr/bin/env bash
#MISE description="Generate release changelog since the latest v*.*.* tag using git-cliff"
#USAGE flag "--tag <tag>" help="Target release tag (e.g. v0.1.0); defaults to v<workspace_version>"
#USAGE flag "--out <path>" help="Write generated Markdown to file instead of stdout"
set -euo pipefail

tag="${usage_tag:-}"
if [ -z "$tag" ]; then
  ver="$(yq -p toml -oy '.workspace.package.version' Cargo.toml)"
  tag="v${ver}"
fi

tag_exists=false
if [ -f ".git/refs/tags/${tag}" ]; then
  tag_exists=true
elif [ -f ".git/packed-refs" ] && awk -v t="refs/tags/${tag}" '$2 == t { found = 1 } END { exit !found }' .git/packed-refs; then
  tag_exists=true
elif command -v jj >/dev/null 2>&1 && jj tag list | rg -Fq "${tag}:"; then
  tag_exists=true
fi

args=(--config cliff.toml)
if [ "$tag_exists" = "true" ]; then
  args+=(--current)
else
  args+=(--unreleased --tag "$tag")
fi

if [ -n "${usage_out:-}" ]; then
  mkdir -p "$(dirname "$usage_out")"
  args+=(--output "$usage_out")
fi

git-cliff "${args[@]}"
