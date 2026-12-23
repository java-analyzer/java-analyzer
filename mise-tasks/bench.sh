#!/usr/bin/env bash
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
set -euo pipefail

cargo build --release -p java-analyzer -p xtask
mise run bench-fetch

args=()

if [ -n "${usage_server:-}" ]; then
  eval "explicit_servers=($usage_server)"
  for s in "${explicit_servers[@]}"; do
    args+=(--server "$s")
  done
else
  args+=(--server "java-analyzer=target/release/java-analyzer lsp")

  if [ -x "target/bench/servers/jdtls/bin/jdtls" ]; then
    args+=(--server "jdtls=target/bench/servers/jdtls/bin/jdtls -data {cache_dir}")
  elif command -v jdtls >/dev/null 2>&1; then
    args+=(--server "jdtls=$(command -v jdtls) -data {cache_dir}")
  fi

  case "$(uname -s)" in
    Darwin)
      jls_script="target/bench/servers/jls/extension/dist/lang_server_mac.sh"
      ;;
    *)
      jls_script="target/bench/servers/jls/extension/dist/lang_server_linux.sh"
      ;;
  esac
  if [ -x "$jls_script" ]; then
    args+=(--server "jls=$jls_script")
  elif [ -x "target/bench/servers/jls/extension/dist/lang_server_mac.sh" ]; then
    args+=(--server "jls=target/bench/servers/jls/extension/dist/lang_server_mac.sh")
  elif [ -x "target/bench/servers/jls/extension/dist/lang_server_linux.sh" ]; then
    args+=(--server "jls=target/bench/servers/jls/extension/dist/lang_server_linux.sh")
  fi

  if [ -x "target/bench/servers/nbls/extension/nbcode/bin/nbcode.sh" ]; then
    args+=(--server "nbls=target/bench/servers/nbls/extension/nbcode/bin/nbcode.sh --userdir {cache_dir} --start-java-language-server")
  elif [ -x "target/bench/servers/nbls/extension/nbcode/bin/nbcode" ]; then
    args+=(--server "nbls=target/bench/servers/nbls/extension/nbcode/bin/nbcode --userdir {cache_dir} --start-java-language-server")
  fi
fi

if [ -n "${usage_repo:-}" ]; then
  eval "explicit_repos=($usage_repo)"
  for r in "${explicit_repos[@]}"; do
    args+=(--repo "$r")
  done
fi

if [ -n "${usage_tier:-}" ]; then
  eval "tiers=($usage_tier)"
  for t in "${tiers[@]}"; do
    args+=(--tier "$t")
  done
fi

if [ -n "${usage_shape:-}" ]; then
  eval "shapes=($usage_shape)"
  for s in "${shapes[@]}"; do
    args+=(--shape "$s")
  done
fi

if [ -n "${usage_ops:-}" ]; then
  eval "ops_list=($usage_ops)"
  for o in "${ops_list[@]}"; do
    args+=(--ops "$o")
  done
fi

if [ -n "${usage_probes:-}" ]; then
  args+=(--probes "$usage_probes")
fi
if [ -n "${usage_warmup:-}" ]; then
  args+=(--warmup "$usage_warmup")
fi
if [ -n "${usage_iterations:-}" ]; then
  args+=(--iterations "$usage_iterations")
fi
if [ -n "${usage_ready_timeout:-}" ]; then
  args+=(--ready-timeout "$usage_ready_timeout")
fi
if [ -n "${usage_request_timeout:-}" ]; then
  args+=(--request-timeout "$usage_request_timeout")
fi
if [ "${usage_skip_warm_restart:-false}" = "true" ]; then
  args+=(--skip-warm-restart)
fi
if [ -n "${usage_out:-}" ]; then
  eval "out_formats=($usage_out)"
  for fmt in "${out_formats[@]}"; do
    args+=(--out "$fmt")
  done
fi
if [ -n "${usage_out_dir:-}" ]; then
  args+=(--out-dir "$usage_out_dir")
fi
if [ -n "${usage_json_out:-}" ]; then
  args+=(--json-out "$usage_json_out")
fi
if [ -n "${usage_md_out:-}" ]; then
  args+=(--md-out "$usage_md_out")
fi
if [ -n "${usage_html_out:-}" ]; then
  args+=(--html-out "$usage_html_out")
fi

if [ -n "${usage_revision:-}" ]; then
  rev="$usage_revision"
elif command -v jj >/dev/null 2>&1; then
  rev="$(jj log -r @- --no-graph -T 'change_id.shortest(8) ++ " (" ++ commit_id.shortest(8) ++ ", " ++ description.first_line() ++ ")"' 2>/dev/null || echo "unknown")"
else
  rev="unknown"
fi
[ -n "$rev" ] || rev="unknown"

target/release/xtask bench \
  "${args[@]}" \
  --revision "$rev"
