#MISE description="Synchronize or verify release version strings across workspace manifests"
#USAGE flag "--check" help="Verify version synchronization across workspace manifests without modifying files"
#USAGE arg "[version]" help="Target SemVer version (e.g. 0.1.0 or 0.2.0-rc.1)"
$ErrorActionPreference = "Stop"

$argsList = [System.Collections.Generic.List[string]]::new()
if ($env:usage_version) {
  $argsList.Add($env:usage_version)
}
if ($env:usage_check -eq "true") {
  $argsList.Add("--check")
}

& cargo xtask release-prep @argsList
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
