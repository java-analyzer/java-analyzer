#MISE description="Run diagnostic conformance against OpenJDK langtools negative fixtures via Dagger"
#USAGE flag "--phase <phase>" help="Diagnostic phase: syntax, semantic, or all" default="syntax"
#USAGE arg "[jdk_spec]" help="OpenJDK release spec: latest, lts, <N>, or <tag>" default="latest"
$ErrorActionPreference = "Stop"

$phase = if ($env:usage_phase) { $env:usage_phase } else { "syntax" }
$jdkSpec = if ($env:usage_jdk_spec) { $env:usage_jdk_spec } else { "latest" }

& dagger call diag-conformance `
  "--phase=$phase" `
  "--jdk-spec=$jdkSpec" `
  export --path=target/conformance/diagnostics.json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
