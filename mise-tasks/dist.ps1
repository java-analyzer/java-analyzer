#MISE description="Build a release archive, SHA256SUMS, and BUILD_INFO.json"
#USAGE flag "--bin-path <path>" help="Path to the compiled java-analyzer binary"
#USAGE flag "--target <triple>" help="Target triple [host target]"
#USAGE flag "--tag <tag>" help="Release tag (e.g. v0.1.0 or nightly) [v<workspace_version>]"
#USAGE flag "--completions-bin <path>" help="Host-runnable java-analyzer binary for completions when cross-compiling"
#USAGE flag "--out-dir <dir>" help="Output directory" default="target/dist"
$ErrorActionPreference = "Stop"

$argsList = [System.Collections.Generic.List[string]]::new()
if ($env:usage_bin_path) { $argsList.Add("--bin-path"); $argsList.Add($env:usage_bin_path) }
if ($env:usage_target) { $argsList.Add("--target"); $argsList.Add($env:usage_target) }
if ($env:usage_tag) { $argsList.Add("--tag"); $argsList.Add($env:usage_tag) }
if ($env:usage_completions_bin) { $argsList.Add("--completions-bin"); $argsList.Add($env:usage_completions_bin) }
if ($env:usage_out_dir) { $argsList.Add("--out-dir"); $argsList.Add($env:usage_out_dir) }

& cargo xtask dist @argsList
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
