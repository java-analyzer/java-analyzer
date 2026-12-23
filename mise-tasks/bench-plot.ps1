#MISE description="Regenerate benchmark reports and charts offline from a saved results.json"
#USAGE flag "--input <path>" help="Input schema-v1 benchmark JSON path" default="target/bench/results.json"
#USAGE flag "--out <format>" var=#true help="Output formats (json, csv, md, markdown, html; emits all if omitted)" {
#USAGE   choices "json" "csv" "md" "markdown" "html"
#USAGE }
#USAGE flag "--out-dir <dir>" help="Output directory for generated artifacts" default="target/bench"
#USAGE flag "--json-out <path>" help="Override output JSON path"
#USAGE flag "--md-out <path>" help="Override output Markdown path"
#USAGE flag "--html-out <path>" help="Override output HTML path"
$ErrorActionPreference = "Stop"

function Split-UsageList([string]$Raw) {
  if ([string]::IsNullOrWhiteSpace($Raw)) { return @() }
  $items = [System.Collections.Generic.List[string]]::new()
  $sb = [System.Text.StringBuilder]::new()
  $quote = [char]0
  $inToken = $false
  for ($i = 0; $i -lt $Raw.Length; $i++) {
    $c = $Raw[$i]
    if ($quote -ne [char]0) {
      if ($c -eq $quote) {
        $quote = [char]0
      } elseif ($c -eq '\' -and $quote -eq '"' -and ($i + 1) -lt $Raw.Length) {
        $i++
        [void]$sb.Append($Raw[$i])
      } else {
        [void]$sb.Append($c)
      }
    } elseif ($c -eq "'" -or $c -eq '"') {
      $quote = $c
      $inToken = $true
    } elseif ([char]::IsWhiteSpace($c)) {
      if ($inToken) {
        $items.Add($sb.ToString())
        [void]$sb.Clear()
        $inToken = $false
      }
    } elseif ($c -eq '\' -and ($i + 1) -lt $Raw.Length) {
      $i++
      [void]$sb.Append($Raw[$i])
      $inToken = $true
    } else {
      [void]$sb.Append($c)
      $inToken = $true
    }
  }
  if ($inToken) { $items.Add($sb.ToString()) }
  return $items.ToArray()
}

& cargo build --release -p xtask
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$argsList = [System.Collections.Generic.List[string]]::new()
if ($env:usage_input) { $argsList.Add("--input"); $argsList.Add($env:usage_input) }
foreach ($fmt in (Split-UsageList $env:usage_out)) {
  $argsList.Add("--out"); $argsList.Add($fmt)
}
if ($env:usage_out_dir) { $argsList.Add("--out-dir"); $argsList.Add($env:usage_out_dir) }
if ($env:usage_json_out) { $argsList.Add("--json-out"); $argsList.Add($env:usage_json_out) }
if ($env:usage_md_out) { $argsList.Add("--md-out"); $argsList.Add($env:usage_md_out) }
if ($env:usage_html_out) { $argsList.Add("--html-out"); $argsList.Add($env:usage_html_out) }

$xtaskBin = if (Test-Path -LiteralPath "target/release/xtask.exe") {
  "target/release/xtask.exe"
} else {
  "target/release/xtask"
}

& $xtaskBin bench-plot @argsList
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
