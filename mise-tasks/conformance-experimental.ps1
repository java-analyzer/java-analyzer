#MISE description="Run experimental/upcoming-preview parser conformance (jdk-head, valhalla) via Dagger"
#USAGE arg "[targets]" help="Experimental target IDs: all, jdk-head, valhalla (comma-separated)" default="all"
#USAGE flag "--out <dir>" help="Output directory for experimental conformance artifacts" default="target/conformance-experimental"
$ErrorActionPreference = "Stop"

$targets = if ($env:usage_targets) { $env:usage_targets } else { "all" }
$outDir = if ($env:usage_out) { $env:usage_out } else { "target/conformance-experimental" }

& dagger call conformance-experimental `
  "--targets=$targets" `
  export "--path=$outDir"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
