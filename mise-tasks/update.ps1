#MISE description="Upgrade pinned mise tools, Rust toolchain, and Cargo dependencies"
#USAGE flag "--tools-only" help="Only upgrade pinned mise tools in mise.toml"
#USAGE flag "--cargo-only" help="Only update Rust toolchain and Cargo dependencies"
#USAGE flag "-n --dry-run" help="Preview tool and Cargo lockfile updates without modifying files"
#USAGE flag "--check" help="Only check for possible mise tool updates (exits 1 if updates are available)"
#USAGE flag "--skip-rustup" help="Skip rustup toolchain update"
#USAGE flag "--skip-verify" help="Skip post-update clippy and test verification"
$ErrorActionPreference = "Stop"

$toolsOnly = ($env:usage_tools_only -eq "true")
$cargoOnly = ($env:usage_cargo_only -eq "true")
$dryRun = ($env:usage_dry_run -eq "true")
$checkOnly = ($env:usage_check -eq "true")
$skipRustup = ($env:usage_skip_rustup -eq "true")
$skipVerify = ($env:usage_skip_verify -eq "true")

if ($toolsOnly -and $cargoOnly) {
  [Console]::Error.WriteLine("error: --tools-only and --cargo-only cannot be combined")
  exit 1
}

if ($checkOnly -and $cargoOnly) {
  [Console]::Error.WriteLine("error: --check and --cargo-only cannot be combined")
  exit 1
}

if ($checkOnly) {
  & mise upgrade --bump --pin --no-global --dry-run-code
  exit $LASTEXITCODE
}

if (-not $cargoOnly) {
  $daggerBefore = ""
  if (Get-Command yq -ErrorAction SilentlyContinue) {
    try {
      $daggerBefore = (& yq -p toml -oy ".tools.dagger // `"`"" mise.toml 2>$null | Out-String).Trim()
      if ($LASTEXITCODE -ne 0) { $daggerBefore = "" }
    } catch { $daggerBefore = "" }
  }

  $miseArgs = [System.Collections.Generic.List[string]]::new()
  $miseArgs.Add("upgrade")
  $miseArgs.Add("--bump")
  $miseArgs.Add("--pin")
  $miseArgs.Add("--no-global")
  if ($dryRun) { $miseArgs.Add("--dry-run") }

  & mise @miseArgs
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

  if ((-not $dryRun) -and (Get-Command yq -ErrorAction SilentlyContinue)) {
    try {
      $daggerAfter = (& yq -p toml -oy ".tools.dagger // `"`"" mise.toml 2>$null | Out-String).Trim()
      if (($LASTEXITCODE -eq 0) -and $daggerBefore -and $daggerAfter -and ($daggerBefore -ne $daggerAfter)) {
        [Console]::Error.WriteLine("[update] note: dagger bumped ($daggerBefore -> $daggerAfter); update dagger-module.toml / .github/workflows/*.yml and run 'dagger generate' if needed")
      }
    } catch {}
  }
}

if (-not $toolsOnly) {
  if ((-not $skipRustup) -and (-not $dryRun) -and (Get-Command rustup -ErrorAction SilentlyContinue)) {
    & rustup update
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  }

  $cargoArgs = [System.Collections.Generic.List[string]]::new()
  $cargoArgs.Add("update")
  if ($dryRun) { $cargoArgs.Add("--dry-run") }

  & cargo @cargoArgs
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

  & cargo @cargoArgs --manifest-path editors/zed/Cargo.toml
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

  if ((-not $dryRun) -and (-not $skipVerify)) {
    & cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    & cargo test --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    & cargo test --manifest-path editors/zed/Cargo.toml
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  }
}
