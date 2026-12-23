#!/usr/bin/env bash
#MISE description="Regenerate benchmark reports and charts offline from a saved results.json"
#USAGE flag "--input <path>" help="Input schema-v1 benchmark JSON path" default="target/bench/results.json"
#USAGE flag "--out <format>" var=#true help="Output formats (json, csv, md, markdown, html; emits all if omitted)" {
#USAGE   choices "json" "csv" "md" "markdown" "html"
#USAGE }
#USAGE flag "--out-dir <dir>" help="Output directory for generated artifacts" default="target/bench"
#USAGE flag "--json-out <path>" help="Override output JSON path"
#USAGE flag "--md-out <path>" help="Override output Markdown path"
#USAGE flag "--html-out <path>" help="Override output HTML path"
set -euo pipefail

cargo build --release -p xtask

args=()
if [ -n "${usage_input:-}" ]; then
  args+=(--input "$usage_input")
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

target/release/xtask bench-plot "${args[@]}"
