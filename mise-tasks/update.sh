#!/usr/bin/env bash
#MISE description="Upgrade pinned mise tools, Rust toolchain, and Cargo dependencies"
#USAGE flag "--tools-only" help="Only upgrade pinned mise tools in mise.toml"
#USAGE flag "--cargo-only" help="Only update Rust toolchain and Cargo dependencies"
#USAGE flag "-n --dry-run" help="Preview tool and Cargo lockfile updates without modifying files"
#USAGE flag "--check" help="Only check for possible mise tool updates (exits 1 if updates are available)"
#USAGE flag "--skip-rustup" help="Skip rustup toolchain update"
#USAGE flag "--skip-verify" help="Skip post-update clippy and test verification"
set -euo pipefail

tools_only="${usage_tools_only:-false}"
cargo_only="${usage_cargo_only:-false}"
dry_run="${usage_dry_run:-false}"
check_only="${usage_check:-false}"
skip_rustup="${usage_skip_rustup:-false}"
skip_verify="${usage_skip_verify:-false}"

if [ "$tools_only" = "true" ] && [ "$cargo_only" = "true" ]; then
  echo "error: --tools-only and --cargo-only cannot be combined" >&2
  exit 1
fi

if [ "$check_only" = "true" ] && [ "$cargo_only" = "true" ]; then
  echo "error: --check and --cargo-only cannot be combined" >&2
  exit 1
fi

if [ "$check_only" = "true" ]; then
  mise upgrade --bump --pin --no-global --dry-run-code
  exit $?
fi

if [ "$cargo_only" != "true" ]; then
  dagger_before=""
  if command -v yq >/dev/null 2>&1; then
    dagger_before="$(yq -p toml -oy '.tools.dagger // ""' mise.toml 2>/dev/null || true)"
  fi

  mise_args=(upgrade --bump --pin --no-global)
  if [ "$dry_run" = "true" ]; then
    mise_args+=(--dry-run)
  fi
  mise "${mise_args[@]}"

  if [ "$dry_run" != "true" ] && command -v yq >/dev/null 2>&1; then
    dagger_after="$(yq -p toml -oy '.tools.dagger // ""' mise.toml 2>/dev/null || true)"
    if [ -n "$dagger_before" ] && [ -n "$dagger_after" ] && [ "$dagger_before" != "$dagger_after" ]; then
      echo "[update] note: dagger bumped ($dagger_before -> $dagger_after); update dagger-module.toml / .github/workflows/*.yml and run 'dagger generate' if needed" >&2
    fi
  fi
fi

if [ "$tools_only" != "true" ]; then
  if [ "$skip_rustup" != "true" ] && [ "$dry_run" != "true" ] && command -v rustup >/dev/null 2>&1; then
    rustup update
  fi

  cargo_args=(update)
  if [ "$dry_run" = "true" ]; then
    cargo_args+=(--dry-run)
  fi
  cargo "${cargo_args[@]}"
  cargo "${cargo_args[@]}" --manifest-path editors/zed/Cargo.toml

  if [ "$dry_run" != "true" ] && [ "$skip_verify" != "true" ]; then
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace
    cargo test --manifest-path editors/zed/Cargo.toml
  fi
fi
