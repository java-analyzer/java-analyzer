#MISE description="Run full CI suite (Rust, Zed, VS Code) hermetically via Dagger"
$ErrorActionPreference = "Stop"

& dagger call ci
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
