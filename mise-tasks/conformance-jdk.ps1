#MISE description="Run parser conformance against pinned corpora + OpenJDK (all|lts|latest|none|8,17,21..27) via Dagger"
#USAGE arg "[jdk_spec]" help="OpenJDK release spec: all, lts, latest, none, or comma/range subsets like 8,17,21..27" default="latest"
#USAGE flag "--preview-variants <mode>" help="Preview jtreg variant mode: auto, all, or none" default="auto" {
#USAGE   choices "auto" "all" "none"
#USAGE }
$ErrorActionPreference = "Stop"

$jdkSpec = if ($env:usage_jdk_spec) { $env:usage_jdk_spec } else { "latest" }
$previewVariants = if ($env:usage_preview_variants) { $env:usage_preview_variants } else { "auto" }

& dagger call conformance `
  "--jdk-spec=$jdkSpec" `
  "--preview-variants=$previewVariants" `
  export --path=target/conformance
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
