#MISE description="Run all verification tiers in parallel via Dagger and generate CONFORMANCE.md"
#USAGE flag "--out <path>" help="Output Markdown path" default="target/conformance/CONFORMANCE.md"
#USAGE flag "--update-if-changed" help="Only overwrite --out when substantive conformance metrics changed"
#USAGE flag "--strict" help="Exit 1 if clippy/tests failed or any unexpected findings exist"
#USAGE flag "--jdk-spec <spec>" help="OpenJDK release spec: all, lts, latest, none, or comma/range subsets like 8,17,21..27" default="all"
#USAGE flag "--preview-variants <mode>" help="Preview jtreg variant mode: auto, all, or none" default="auto" {
#USAGE   choices "auto" "all" "none"
#USAGE }
$ErrorActionPreference = "Stop"

$rev = ""
if ((Test-Path -Path ".jj" -PathType Container) -and (Get-Command jj -ErrorAction SilentlyContinue)) {
  try {
    $rev = (& jj log -r "@-" --no-graph -T 'change_id.shortest(8) ++ " (" ++ commit_id.shortest(8) ++ ", " ++ description.first_line() ++ ")"' 2>$null | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { $rev = "" }
  } catch { $rev = "" }
} elseif (Get-Command git -ErrorAction SilentlyContinue) {
  try {
    $rev = (& git rev-parse --short HEAD 2>$null | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { $rev = "" }
  } catch { $rev = "" }
}
if ([string]::IsNullOrWhiteSpace($rev)) { $rev = "unknown" }

$jdkSpec = if ($env:usage_jdk_spec) { $env:usage_jdk_spec } else { "all" }
$previewVariants = if ($env:usage_preview_variants) { $env:usage_preview_variants } else { "auto" }

$argsList = [System.Collections.Generic.List[string]]::new()
$argsList.Add("--revision=$rev")
$argsList.Add("--jdk-spec=$jdkSpec")
$argsList.Add("--preview-variants=$previewVariants")
if ($env:usage_strict -eq "true") {
  $argsList.Add("--strict")
}

& dagger call conformance-report @argsList export --path=target/conformance
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$outPath = if ($env:usage_out) { $env:usage_out } else { "target/conformance/CONFORMANCE.md" }
$normalizedOut = $outPath -replace '\\', '/'
if ($normalizedOut -ne "target/conformance/CONFORMANCE.md") {
  $parentDir = Split-Path -Path $outPath -Parent
  if ($parentDir) {
    New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
  }
  if (($env:usage_update_if_changed -eq "true") -and (($normalizedOut -eq "CONFORMANCE.md") -or ($normalizedOut -eq "./CONFORMANCE.md"))) {
    Copy-Item -LiteralPath "target/conformance/repo-root/CONFORMANCE.md" -Destination $outPath -Force
  } else {
    Copy-Item -LiteralPath "target/conformance/CONFORMANCE.md" -Destination $outPath -Force
  }
}
