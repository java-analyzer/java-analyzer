#MISE description="Run parser conformance checks against pinned library corpora via Dagger"
$ErrorActionPreference = "Stop"

& dagger call conformance --jdk-spec=none export --path=target/conformance
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
