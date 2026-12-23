#MISE description="Generate release changelog since the latest v*.*.* tag using git-cliff"
#USAGE flag "--tag <tag>" help="Target release tag (e.g. v0.1.0); defaults to v<workspace_version>"
#USAGE flag "--out <path>" help="Write generated Markdown to file instead of stdout"
$ErrorActionPreference = "Stop"

$tag = $env:usage_tag
if ([string]::IsNullOrWhiteSpace($tag)) {
  $ver = (& yq -p toml -oy ".workspace.package.version" Cargo.toml | Out-String).Trim()
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  $tag = "v$ver"
}

$tagExists = $false
if (Test-Path -LiteralPath ".git/refs/tags/$tag" -PathType Leaf) {
  $tagExists = $true
}
if (-not $tagExists -and (Test-Path -LiteralPath ".git/packed-refs" -PathType Leaf)) {
  $refName = "refs/tags/$tag"
  $match = Get-Content -LiteralPath ".git/packed-refs" | Where-Object {
    $parts = $_.Trim() -split '\s+'
    ($parts.Count -ge 2) -and ($parts[1] -eq $refName)
  } | Select-Object -First 1
  if ($match) { $tagExists = $true }
}
if (-not $tagExists -and (Get-Command jj -ErrorAction SilentlyContinue)) {
  $jjTags = & jj tag list
  if ($LASTEXITCODE -eq 0) {
    $match = $jjTags | Where-Object { $_.StartsWith("${tag}:") } | Select-Object -First 1
    if ($match) { $tagExists = $true }
  }
}

$argsList = [System.Collections.Generic.List[string]]::new()
$argsList.Add("--config")
$argsList.Add("cliff.toml")
if ($tagExists) {
  $argsList.Add("--current")
} else {
  $argsList.Add("--unreleased")
  $argsList.Add("--tag")
  $argsList.Add($tag)
}

if ($env:usage_out) {
  $parentDir = Split-Path -Path $env:usage_out -Parent
  if ($parentDir) {
    New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
  }
  $argsList.Add("--output")
  $argsList.Add($env:usage_out)
}

& git-cliff @argsList
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
