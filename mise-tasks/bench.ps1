#MISE description="Build release binaries, fetch benchmark assets, and run the LSP benchmark suite"
#USAGE flag "--tier <tier>" var=#true help="Filter matrix by size tier (repeatable)" {
#USAGE   choices "small" "medium" "large"
#USAGE }
#USAGE flag "--shape <shape>" var=#true help="Filter matrix by shape (repeatable)" {
#USAGE   choices "plain" "maven" "gradle" "ant" "single-module" "multi-module"
#USAGE }
#USAGE flag "--ops <categories>" var=#true help="Comma-separated op categories [all]"
#USAGE flag "--repo <id=path>" var=#true help="Repository path to benchmark (repeatable)"
#USAGE flag "--server <name=cmd>" var=#true help="Server spec to benchmark (repeatable)"
#USAGE flag "--probes <path>" help="TOML probe manifest"
#USAGE flag "--warmup <n>" help="Warmup iterations per probe"
#USAGE flag "--iterations <n>" help="Measured iterations per probe"
#USAGE flag "--ready-timeout <secs>" help="Max seconds to wait for server readiness"
#USAGE flag "--request-timeout <secs>" help="Max seconds per individual LSP request"
#USAGE flag "--skip-warm-restart" help="Skip Phase 4 warm-restart measurement"
#USAGE flag "--revision <text>" help="Revision string for the report header"
#USAGE flag "--out <format>" var=#true help="Output formats (json, csv, md, markdown, html; emits all if omitted)" {
#USAGE   choices "json" "csv" "md" "markdown" "html"
#USAGE }
#USAGE flag "--out-dir <dir>" help="Output directory for generated artifacts"
#USAGE flag "--json-out <path>" help="Output JSON path"
#USAGE flag "--md-out <path>" help="Output Markdown path"
#USAGE flag "--html-out <path>" help="Output HTML path"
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

& cargo build --release -p java-analyzer -p xtask
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

& mise run bench-fetch
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$argsList = [System.Collections.Generic.List[string]]::new()

$explicitServers = Split-UsageList $env:usage_server
if ($explicitServers.Count -gt 0) {
  foreach ($s in $explicitServers) {
    $argsList.Add("--server")
    $argsList.Add($s)
  }
} else {
  $javaAnalyzerBin = if (Test-Path -LiteralPath "target/release/java-analyzer.exe") {
    "target/release/java-analyzer.exe"
  } else {
    "target/release/java-analyzer"
  }
  $argsList.Add("--server")
  $argsList.Add("java-analyzer=$javaAnalyzerBin lsp")

  if (Test-Path -LiteralPath "target/bench/servers/jdtls/bin/jdtls.bat") {
    $argsList.Add("--server")
    $argsList.Add("jdtls=target/bench/servers/jdtls/bin/jdtls.bat -data {cache_dir}")
  } elseif (Test-Path -LiteralPath "target/bench/servers/jdtls/bin/jdtls") {
    $argsList.Add("--server")
    $argsList.Add("jdtls=target/bench/servers/jdtls/bin/jdtls -data {cache_dir}")
  } else {
    $jdtlsCmd = Get-Command jdtls -ErrorAction SilentlyContinue
    if ($jdtlsCmd) {
      $argsList.Add("--server")
      $argsList.Add("jdtls=$($jdtlsCmd.Source) -data {cache_dir}")
    }
  }

  $jlsCandidates = @()
  if ($IsWindows -or ($env:OS -eq "Windows_NT")) {
    $jlsCandidates += "target/bench/servers/jls/extension/dist/lang_server_win.bat"
  } elseif ($IsMacOS) {
    $jlsCandidates += "target/bench/servers/jls/extension/dist/lang_server_mac.sh"
  } else {
    $jlsCandidates += "target/bench/servers/jls/extension/dist/lang_server_linux.sh"
  }
  $jlsCandidates += @(
    "target/bench/servers/jls/extension/dist/lang_server_mac.sh",
    "target/bench/servers/jls/extension/dist/lang_server_linux.sh"
  )
  foreach ($candidate in $jlsCandidates) {
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
      $argsList.Add("--server")
      $argsList.Add("jls=$candidate")
      break
    }
  }

  $nblsCandidates = @(
    "target/bench/servers/nbls/extension/nbcode/bin/nbcode64.exe",
    "target/bench/servers/nbls/extension/nbcode/bin/nbcode.exe",
    "target/bench/servers/nbls/extension/nbcode/bin/nbcode.sh",
    "target/bench/servers/nbls/extension/nbcode/bin/nbcode"
  )
  foreach ($candidate in $nblsCandidates) {
    if (Test-Path -LiteralPath $candidate -PathType Leaf) {
      $argsList.Add("--server")
      $argsList.Add("nbls=$candidate --userdir {cache_dir} --start-java-language-server")
      break
    }
  }
}

foreach ($r in (Split-UsageList $env:usage_repo)) {
  $argsList.Add("--repo"); $argsList.Add($r)
}
foreach ($t in (Split-UsageList $env:usage_tier)) {
  $argsList.Add("--tier"); $argsList.Add($t)
}
foreach ($s in (Split-UsageList $env:usage_shape)) {
  $argsList.Add("--shape"); $argsList.Add($s)
}
foreach ($o in (Split-UsageList $env:usage_ops)) {
  $argsList.Add("--ops"); $argsList.Add($o)
}

if ($env:usage_probes) { $argsList.Add("--probes"); $argsList.Add($env:usage_probes) }
if ($env:usage_warmup) { $argsList.Add("--warmup"); $argsList.Add($env:usage_warmup) }
if ($env:usage_iterations) { $argsList.Add("--iterations"); $argsList.Add($env:usage_iterations) }
if ($env:usage_ready_timeout) { $argsList.Add("--ready-timeout"); $argsList.Add($env:usage_ready_timeout) }
if ($env:usage_request_timeout) { $argsList.Add("--request-timeout"); $argsList.Add($env:usage_request_timeout) }
if ($env:usage_skip_warm_restart -eq "true") { $argsList.Add("--skip-warm-restart") }
foreach ($fmt in (Split-UsageList $env:usage_out)) {
  $argsList.Add("--out"); $argsList.Add($fmt)
}
if ($env:usage_out_dir) { $argsList.Add("--out-dir"); $argsList.Add($env:usage_out_dir) }
if ($env:usage_json_out) { $argsList.Add("--json-out"); $argsList.Add($env:usage_json_out) }
if ($env:usage_md_out) { $argsList.Add("--md-out"); $argsList.Add($env:usage_md_out) }
if ($env:usage_html_out) { $argsList.Add("--html-out"); $argsList.Add($env:usage_html_out) }

$rev = ""
if ($env:usage_revision) {
  $rev = $env:usage_revision
} elseif (Get-Command jj -ErrorAction SilentlyContinue) {
  try {
    $rev = (& jj log -r "@-" --no-graph -T 'change_id.shortest(8) ++ " (" ++ commit_id.shortest(8) ++ ", " ++ description.first_line() ++ ")"' 2>$null | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { $rev = "" }
  } catch { $rev = "" }
}
if ([string]::IsNullOrWhiteSpace($rev)) { $rev = "unknown" }

$xtaskBin = if (Test-Path -LiteralPath "target/release/xtask.exe") {
  "target/release/xtask.exe"
} else {
  "target/release/xtask"
}

& $xtaskBin bench @argsList --revision $rev
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
