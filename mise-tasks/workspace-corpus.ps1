#MISE description="Fetch and inspect real-world Java repos in parallel via Dagger"
#USAGE arg "[repos]" var=#true help="Optional repository IDs to inspect (defaults to all)"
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

$selected = Split-UsageList $env:usage_repos
$reposArg = $selected -join ","

& dagger call workspace-corpus "--repos=$reposArg" export --path=target/workspace-corpus
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
