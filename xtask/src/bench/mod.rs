//! Pure-Rust Java LSP benchmark harness (`cargo xtask bench`, Spec 0018).

pub mod charts;
pub mod client;
mod env;
pub mod html;
mod ops;
pub mod probes;
pub mod report;
pub mod rss;
mod runner;
pub mod synth;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use self::{
    env::collect_environment,
    probes::{BenchManifest, OpCategory, RepoSpec, Shape, Tier},
    report::{
        BenchReport, REPORT_SCHEMA_VERSION, format_lifecycle_csv, format_markdown_with_charts,
        format_ops_csv, format_stdout_tables,
    },
    runner::run_single_pair,
    synth::generate_plain_small,
};

/// Server definition parsed from `--server <NAME=CMD>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    pub name: String,
    pub cmd: String,
}

impl ServerSpec {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let Some((name, cmd)) = spec.split_once('=') else {
            return Err(format!(
                "--server expects `<NAME=CMD>`, got `{spec}`"
            ));
        };
        let name = name.trim();
        let cmd = cmd.trim();
        if name.is_empty() || cmd.is_empty() {
            return Err(format!(
                "--server expects non-empty name and command, got `{spec}`"
            ));
        }
        Ok(Self {
            name: name.to_string(),
            cmd: cmd.to_string(),
        })
    }
}

impl std::str::FromStr for ServerSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Output artifact format for `bench` and `bench-plot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, usage::ValueEnum)]
#[usage(crate = usage, ignore_case)]
pub enum OutputFormat {
    Json,
    Csv,
    #[usage(visible_alias = "markdown")]
    Md,
    Html,
}

impl OutputFormat {
    /// All supported output formats in canonical order.
    pub const ALL: [Self; 4] = [Self::Json, Self::Csv, Self::Md, Self::Html];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Md => "md",
            Self::Html => "html",
        }
    }
}

impl std::str::FromStr for OutputFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "csv" => Ok(Self::Csv),
            "md" | "markdown" => Ok(Self::Md),
            "html" => Ok(Self::Html),
            other => Err(format!(
                "invalid output format `{other}` (expected one of: json, csv, md, markdown, html)"
            )),
        }
    }
}

/// Parsed CLI options for `cargo xtask bench`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchArgs {
    pub servers: Vec<ServerSpec>,
    pub repos: Vec<(String, PathBuf)>,
    pub tiers: Vec<Tier>,
    pub shapes: Vec<Shape>,
    pub ops: Vec<OpCategory>,
    pub probes: Option<PathBuf>,
    pub warmup: usize,
    pub iterations: usize,
    pub ready_timeout_secs: u64,
    pub request_timeout_secs: u64,
    pub skip_warm_restart: bool,
    pub revision: Option<String>,
    pub out: Vec<OutputFormat>,
    pub out_dir: PathBuf,
    pub json_out: Option<PathBuf>,
    pub md_out: Option<PathBuf>,
    pub html_out: Option<PathBuf>,
}

impl Default for BenchArgs {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            repos: Vec::new(),
            tiers: Vec::new(),
            shapes: Vec::new(),
            ops: Vec::new(),
            probes: None,
            warmup: 5,
            iterations: 15,
            ready_timeout_secs: 180,
            request_timeout_secs: 30,
            skip_warm_restart: false,
            revision: None,
            out: Vec::new(),
            out_dir: PathBuf::from("target/bench"),
            json_out: None,
            md_out: None,
            html_out: None,
        }
    }
}

/// Parsed CLI options for `cargo xtask bench-plot`.
#[derive(Debug, Clone, PartialEq, Eq, usage::Args)]
#[usage(crate = usage)]
pub struct BenchPlotArgs {
    /// Input schema-v1 benchmark JSON path
    #[usage(long, value_name = "PATH", default = "target/bench/results.json")]
    pub input: PathBuf,
    /// Output formats to generate (repeatable or comma-separated; emits all if omitted)
    #[usage(long = "out", var, delimiter = ',', value_enum, value_name = "FORMAT")]
    pub out: Vec<OutputFormat>,
    /// Output directory for generated artifacts
    #[usage(long = "out-dir", value_name = "DIR", default = "target/bench")]
    pub out_dir: PathBuf,
    /// Override output JSON path
    #[usage(long = "json-out", value_name = "PATH")]
    pub json_out: Option<PathBuf>,
    /// Override output Markdown path
    #[usage(long = "md-out", value_name = "PATH")]
    pub md_out: Option<PathBuf>,
    /// Override output HTML path
    #[usage(long = "html-out", value_name = "PATH")]
    pub html_out: Option<PathBuf>,
}

impl Default for BenchPlotArgs {
    fn default() -> Self {
        Self {
            input: PathBuf::from("target/bench/results.json"),
            out: Vec::new(),
            out_dir: PathBuf::from("target/bench"),
            json_out: None,
            md_out: None,
            html_out: None,
        }
    }
}

/// Parsed CLI options for `cargo xtask bench-gen-plain`.
#[derive(Debug, Clone, PartialEq, Eq, usage::Args)]
#[usage(crate = usage)]
pub struct GenPlainArgs {
    /// Destination directory
    #[usage(long, value_name = "DIR", default = "target/bench/corpus/plain-small")]
    pub out: PathBuf,
}

impl Default for GenPlainArgs {
    fn default() -> Self {
        Self {
            out: PathBuf::from("target/bench/corpus/plain-small"),
        }
    }
}

/// Parses `--repo <ID=PATH>`.
pub fn parse_repo_arg(spec: &str) -> Result<(String, PathBuf), String> {
    let Some((id, path)) = spec.split_once('=') else {
        return Err(format!("--repo expects `<ID=PATH>`, got `{spec}`"));
    };
    let id = id.trim();
    let path = path.trim();
    if id.is_empty() || path.is_empty() {
        return Err(format!(
            "--repo expects non-empty id and path, got `{spec}`"
        ));
    }
    Ok((id.to_string(), PathBuf::from(path)))
}

/// Runs `cargo xtask bench-gen-plain` and returns the exit code.
pub fn run_gen_plain(args: &GenPlainArgs) -> i32 {
    match generate_plain_small(&args.out) {
        Ok(summary) => {
            println!(
                "generated plain-small: {} files ({} lines) in {}",
                summary.total_files,
                summary.total_lines,
                summary.root.display()
            );
            0
        }
        Err(e) => {
            eprintln!("error: failed to generate plain-small: {e}");
            1
        }
    }
}

/// Runs `cargo xtask bench` and returns the exit code.
pub fn run(args: &BenchArgs) -> i32 {
    match run_inner(args) {
        Ok((report, written)) => {
            let stdout_tables = format_stdout_tables(&report);
            print!("{stdout_tables}");
            for path in written {
                println!("wrote {}", path.display());
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

/// Runs `cargo xtask bench-plot` offline from a saved schema-v1 JSON report.
pub fn run_bench_plot(args: &BenchPlotArgs) -> i32 {
    match run_bench_plot_inner(args) {
        Ok(written) => {
            for path in written {
                println!("wrote {}", path.display());
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

fn run_bench_plot_inner(args: &BenchPlotArgs) -> Result<Vec<PathBuf>, String> {
    let text = fs::read_to_string(&args.input)
        .map_err(|e| format!("failed to read {}: {e}", args.input.display()))?;
    let report: BenchReport = serde_json::from_str(&text)
        .map_err(|e| format!("failed to parse benchmark JSON {}: {e}", args.input.display()))?;
    if report.schema_version != REPORT_SCHEMA_VERSION {
        return Err(format!(
            "unsupported benchmark JSON schema_version {} (expected {REPORT_SCHEMA_VERSION})",
            report.schema_version
        ));
    }
    write_selected_outputs(
        &report,
        &args.out,
        &args.out_dir,
        args.json_out.as_deref(),
        args.md_out.as_deref(),
        args.html_out.as_deref(),
    )
}

fn run_inner(args: &BenchArgs) -> Result<(BenchReport, Vec<PathBuf>), String> {
    let manifest = match &args.probes {
        Some(path) => {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("failed to read probes {}: {e}", path.display()))?;
            BenchManifest::from_toml_str(&text)?
        }
        None => BenchManifest::embedded()?,
    };

    let servers = resolve_servers(args)?;
    let repos = resolve_repos(args, &manifest)?;
    if repos.is_empty() {
        return Err("no benchmark repositories matched the selected filters".to_string());
    }

    let active_categories: BTreeSet<OpCategory> = if args.ops.is_empty() {
        OpCategory::ALL.into_iter().collect()
    } else {
        args.ops.iter().copied().collect()
    };

    let mut results = Vec::new();
    for (repo_spec, repo_dir) in &repos {
        let file_count = count_java_files(repo_dir);
        for server in &servers {
            eprintln!(
                "[bench] running `{}` on `{}` ({} files)...",
                server.name, repo_spec.id, file_count
            );
            let res = run_single_pair(
                args,
                repo_spec,
                repo_dir,
                file_count,
                server,
                &active_categories,
            )?;
            results.push(res);
        }
    }

    let report = BenchReport {
        schema_version: REPORT_SCHEMA_VERSION,
        environment: collect_environment(&servers, args.revision.as_deref()),
        servers: servers.iter().map(|s| s.name.clone()).collect(),
        results,
    };

    let written = write_selected_outputs(
        &report,
        &args.out,
        &args.out_dir,
        args.json_out.as_deref(),
        args.md_out.as_deref(),
        args.html_out.as_deref(),
    )?;
    Ok((report, written))
}

fn resolve_servers(args: &BenchArgs) -> Result<Vec<ServerSpec>, String> {
    if !args.servers.is_empty() {
        return Ok(args.servers.clone());
    }
    let release_bin = Path::new("target/release/java-analyzer");
    if release_bin.is_file() {
        return Ok(vec![ServerSpec {
            name: "java-analyzer".to_string(),
            cmd: format!("{} lsp", release_bin.display()),
        }]);
    }
    let debug_bin = Path::new("target/debug/java-analyzer");
    if debug_bin.is_file() {
        return Ok(vec![ServerSpec {
            name: "java-analyzer".to_string(),
            cmd: format!("{} lsp", debug_bin.display()),
        }]);
    }
    Err("no --server provided and neither target/release/java-analyzer nor target/debug/java-analyzer exists".to_string())
}

fn resolve_repos(
    args: &BenchArgs,
    manifest: &BenchManifest,
) -> Result<Vec<(RepoSpec, PathBuf)>, String> {
    let by_id: BTreeMap<&str, &RepoSpec> = manifest
        .repos
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect();

    if !args.repos.is_empty() {
        let mut out = Vec::with_capacity(args.repos.len());
        for (id, path) in &args.repos {
            let spec = match by_id.get(id.as_str()) {
                Some(&existing) => existing.clone(),
                None => RepoSpec {
                    id: id.clone(),
                    tier: Tier::Small,
                    shapes: vec![Shape::Plain],
                    url: String::new(),
                    approx_files: 0,
                    ready_probe: None,
                    clean_files: Vec::new(),
                    probes: BTreeMap::new(),
                    edits: BTreeMap::new(),
                    completions: BTreeMap::new(),
                },
            };
            if !args.tiers.is_empty() && !args.tiers.contains(&spec.tier) {
                continue;
            }
            if !args.shapes.is_empty()
                && !args.shapes.iter().any(|wanted| spec.shapes.contains(wanted))
            {
                continue;
            }
            if !path.is_dir() {
                return Err(format!(
                    "repository `{id}` path does not exist: {}",
                    path.display()
                ));
            }
            out.push((spec, path.clone()));
        }
        return Ok(out);
    }

    let mut out = Vec::new();
    for spec in &manifest.repos {
        if !args.tiers.is_empty() && !args.tiers.contains(&spec.tier) {
            continue;
        }
        if !args.shapes.is_empty()
            && !args.shapes.iter().any(|wanted| spec.shapes.contains(wanted))
        {
            continue;
        }

        let dir = PathBuf::from("target/bench/corpus").join(&spec.id);
        if spec.id == "plain-small" {
            if !dir.is_dir() || count_java_files(&dir) == 0 {
                generate_plain_small(&dir).map_err(|e| {
                    format!("failed to generate plain-small at {}: {e}", dir.display())
                })?;
            }
            out.push((spec.clone(), dir));
        } else if dir.is_dir() {
            out.push((spec.clone(), dir));
        } else {
            eprintln!(
                "[bench] skipping `{}` (not found at {}; run `mise run bench-fetch` or pass `--repo`)",
                spec.id,
                dir.display()
            );
        }
    }
    Ok(out)
}

fn count_java_files(dir: &Path) -> usize {
    let mut count = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(name) = path.file_name().and_then(|s| s.to_str())
                    && (name.starts_with('.') || name == "target" || name == "build")
                {
                    continue;
                }
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("java") {
                count += 1;
            }
        }
    }
    count
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    Ok(())
}

fn write_selected_outputs(
    report: &BenchReport,
    out_formats: &[OutputFormat],
    out_dir: &Path,
    json_out: Option<&Path>,
    md_out: Option<&Path>,
    html_out: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let selected: BTreeSet<OutputFormat> = if out_formats.is_empty() {
        OutputFormat::ALL.into_iter().collect()
    } else {
        out_formats.iter().copied().collect()
    };

    let mut written = Vec::new();

    if selected.contains(&OutputFormat::Json) {
        let path = json_out
            .map(Path::to_path_buf)
            .unwrap_or_else(|| out_dir.join("results.json"));
        ensure_parent_dir(&path)?;
        let json_text = serde_json::to_string_pretty(report)
            .map_err(|e| format!("failed to serialize benchmark JSON: {e}"))?;
        fs::write(&path, format!("{json_text}\n"))
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        written.push(path);
    }

    if selected.contains(&OutputFormat::Csv) {
        fs::create_dir_all(out_dir)
            .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;
        let lifecycle_path = out_dir.join("lifecycle.csv");
        fs::write(&lifecycle_path, format_lifecycle_csv(report))
            .map_err(|e| format!("failed to write {}: {e}", lifecycle_path.display()))?;
        written.push(lifecycle_path);

        let ops_path = out_dir.join("ops.csv");
        fs::write(&ops_path, format_ops_csv(report))
            .map_err(|e| format!("failed to write {}: {e}", ops_path.display()))?;
        written.push(ops_path);
    }

    if selected.contains(&OutputFormat::Md) {
        let md_path = md_out
            .map(Path::to_path_buf)
            .unwrap_or_else(|| out_dir.join("BENCHMARKS.md"));
        ensure_parent_dir(&md_path)?;
        let md_dir = md_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let charts_dir = md_dir.join("charts");
        fs::create_dir_all(&charts_dir)
            .map_err(|e| format!("failed to create {}: {e}", charts_dir.display()))?;
        for (filename, svg) in charts::render_all_svg_charts(report) {
            let svg_path = charts_dir.join(filename);
            fs::write(&svg_path, svg)
                .map_err(|e| format!("failed to write {}: {e}", svg_path.display()))?;
            written.push(svg_path);
        }
        let md_text = format_markdown_with_charts(report, Some("charts"));
        fs::write(&md_path, md_text)
            .map_err(|e| format!("failed to write {}: {e}", md_path.display()))?;
        written.push(md_path);
    }

    if selected.contains(&OutputFormat::Html) {
        let path = html_out
            .map(Path::to_path_buf)
            .unwrap_or_else(|| out_dir.join("report.html"));
        ensure_parent_dir(&path)?;
        let html_text = html::format_html_report(report);
        fs::write(&path, html_text)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        written.push(path);
    }

    Ok(written)
}
