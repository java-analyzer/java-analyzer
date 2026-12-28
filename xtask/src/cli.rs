//! Command line of `cargo xtask`.

use std::{
    ffi::{OsStr, OsString},
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
    time::Duration,
};

use crate::{
    bench::{
        self, BenchArgs, BenchPlotArgs, GenPlainArgs, OutputFormat, ServerSpec,
        probes::{OpCategory, Shape, Tier},
    },
    conformance::{self, Config, Kind, Source, SourceFilter},
    diag_conformance::{self, DiagConformanceArgs},
    dist::{self, DistArgs},
    release_doc_links::{self, ReleaseDocLinksArgs},
    release_prep::{self, ReleasePrepArgs},
    report::{self, ReportArgs},
};

#[derive(Debug, usage::Cli)]
#[usage(
    crate = usage,
    name = "xtask",
    bin = "cargo xtask",
    unknown_flags = "error",
    completion
)]
pub struct XtaskCli {
    #[usage(subcommand)]
    pub command: Option<XtaskSubcommand>,
}

#[derive(Debug, usage::Subcommands)]
#[usage(crate = usage, run)]
pub enum XtaskSubcommand {
    /// Parse Java corpora and write conformance reports
    Conformance(ConformanceCliArgs),
    /// Evaluate diagnostic quality and javac parity against jtreg negative corpora
    DiagConformance(DiagConformanceArgs),
    /// Assemble unified CONFORMANCE.md from verification outputs
    Report(ReportArgs),
    /// Run the reproducible Java LSP benchmark suite
    Bench(Box<BenchCliArgs>),
    /// Regenerate benchmark reports and charts from a saved results.json
    BenchPlot(BenchPlotArgs),
    /// Generate the synthetic plain-small Java corpus
    BenchGenPlain(GenPlainArgs),
    /// Synchronize or verify release version strings across workspace manifests
    ReleasePrep(ReleasePrepArgs),
    /// Promote documentation version links after a stable release or check Rule 10 invariants
    ReleaseDocLinks(ReleaseDocLinksArgs),
    /// Build a release archive, SHA256SUMS, and BUILD_INFO.json
    Dist(DistArgs),
    /// Generate shell completions
    Completion(CompletionCmd),
    /// Print the canonical KDL usage spec for xtask to stdout
    UsageSpec,
}

/// Wrapper around [`usage::completion::Completion`] so `XtaskSubcommand` can dispatch via
/// [`usage::Run`].
#[derive(Debug, Clone, usage::Args)]
#[usage(crate = usage)]
pub struct CompletionCmd {
    #[usage(flatten)]
    pub completion: usage::completion::Completion,
}

impl PartialEq for CompletionCmd {
    fn eq(&self, other: &Self) -> bool {
        self.completion.shell == other.completion.shell
            && self.completion.install == other.completion.install
            && self.completion.force == other.completion.force
    }
}

impl Eq for CompletionCmd {}

impl usage::Run for ConformanceCliArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        run_conformance(Args::from(self))
    }
}

impl usage::Run for DiagConformanceArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        diag_conformance::run(&self)
    }
}

impl usage::Run for ReportArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        report::run(&self)
    }
}

impl usage::Run for BenchCliArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        bench::run(&self.into())
    }
}

impl usage::Run for BenchPlotArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        bench::run_bench_plot(&self)
    }
}

impl usage::Run for GenPlainArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        bench::run_gen_plain(&self)
    }
}

impl usage::Run for ReleasePrepArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        release_prep::run(&self)
    }
}

impl usage::Run for ReleaseDocLinksArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        release_doc_links::run(&self)
    }
}

impl usage::Run for DistArgs {
    type Output = i32;

    fn run(self) -> Self::Output {
        dist::run(&self)
    }
}

impl usage::Run for CompletionCmd {
    type Output = i32;

    fn run(self) -> Self::Output {
        if let Err(err) =
            self.completion
                .run_split("xtask", &mut std::io::stdout(), &mut std::io::stderr())
        {
            eprintln!("error: {err}");
            return 1;
        }
        0
    }
}

impl usage::Run for XtaskSubcommandUsageSpec {
    type Output = i32;

    fn run(self) -> Self::Output {
        print!("{}", XtaskCli::to_kdl());
        0
    }
}

fn default_release() -> syntax::Release {
    syntax::Release::LATEST
}

/// Parsed `[ID=]DIR[@LEVEL]` source specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSourceSpec {
    pub id: Option<String>,
    pub dir: PathBuf,
    pub level: syntax::LanguageLevel,
}

fn parse_source_spec_parts(
    spec: &str,
) -> Result<(Option<String>, PathBuf, Option<syntax::LanguageLevel>), String> {
    let first_eq = spec.find('=');
    let first_sep = spec.find(['/', '\\']);
    let (id, rest) = match (first_eq, first_sep) {
        (Some(eq_idx), sep) if sep.is_none_or(|s| eq_idx < s) => {
            let id_part = &spec[..eq_idx];
            if id_part.is_empty() {
                return Err(format!("invalid source spec `{spec}`: empty ID before `=`"));
            }
            (Some(id_part.to_string()), &spec[eq_idx + 1..])
        }
        _ => (None, spec),
    };

    if rest.is_empty() {
        return Err(format!(
            "invalid source spec `{spec}`: empty directory path"
        ));
    }

    if let Some((dir_part, level_part)) = rest.rsplit_once('@')
        && !dir_part.is_empty()
        && !level_part.contains(['/', '\\'])
    {
        let (release_part, has_preview) = if let Some(r) = level_part.strip_suffix("+preview") {
            (r, true)
        } else if let Some(r) = level_part.strip_suffix("-preview") {
            (r, true)
        } else {
            (level_part, false)
        };

        match release_part.parse::<syntax::Release>() {
            Ok(release) => {
                return Ok((
                    id,
                    PathBuf::from(dir_part),
                    Some(syntax::LanguageLevel::new(release, has_preview)),
                ));
            }
            Err(err)
                if level_part.starts_with(|c: char| c.is_ascii_digit())
                    || level_part.starts_with("+preview")
                    || level_part.starts_with("-preview") =>
            {
                return Err(format!("invalid source spec `{spec}`: {err}"));
            }
            Err(_) => {}
        }
    }

    Ok((id, PathBuf::from(rest), None))
}

/// Parses a conformance source spec of the form `[ID=]DIR[@LEVEL]`.
pub fn parse_source_spec(
    spec: &str,
    default_level: syntax::LanguageLevel,
    force_preview: bool,
) -> Result<ParsedSourceSpec, String> {
    let (id, dir, explicit_level) = parse_source_spec_parts(spec)?;
    let level = match explicit_level {
        Some(lvl) => syntax::LanguageLevel::new(lvl.release, lvl.preview || force_preview),
        None => syntax::LanguageLevel::new(
            default_level.release,
            default_level.preview || force_preview,
        ),
    };
    Ok(ParsedSourceSpec { id, dir, level })
}

/// CLI wrapper around `[ID=]DIR[@LEVEL]` validated eagerly during argument parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpecArg {
    pub id: Option<String>,
    pub dir: PathBuf,
    pub explicit_level: Option<syntax::LanguageLevel>,
}

impl SourceSpecArg {
    fn resolve(
        self,
        default_level: syntax::LanguageLevel,
        force_preview: bool,
    ) -> ParsedSourceSpec {
        let level = match self.explicit_level {
            Some(lvl) => syntax::LanguageLevel::new(lvl.release, lvl.preview || force_preview),
            None => syntax::LanguageLevel::new(
                default_level.release,
                default_level.preview || force_preview,
            ),
        };
        ParsedSourceSpec {
            id: self.id,
            dir: self.dir,
            level,
        }
    }
}

impl std::str::FromStr for SourceSpecArg {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (id, dir, explicit_level) = parse_source_spec_parts(s)?;
        Ok(Self {
            id,
            dir,
            explicit_level,
        })
    }
}

/// Parses every .java file under the given directories and writes a report.
///
/// Report only: the exit code is 0 whatever the conformance results are, and non-zero only if the
/// tool itself fails.
#[derive(Debug, usage::Args)]
#[usage(crate = usage)]
pub struct ConformanceCliArgs {
    /// Directory spec ([ID=]DIR[@LEVEL]) of files that must parse without errors (repeatable)
    #[usage(long, var, value_name = "SPEC")]
    pub valid: Vec<SourceSpecArg>,
    /// Directory spec ([ID=]DIR[@LEVEL]) of files that must produce at least one error (repeatable)
    #[usage(long, var, value_name = "SPEC")]
    pub invalid: Vec<SourceSpecArg>,
    /// Directory spec ([ID=]DIR[@LEVEL]) of OpenJDK javac jtreg files for positive preview tests (repeatable)
    #[usage(long = "preview-jtreg", var, value_name = "SPEC")]
    pub preview_jtreg: Vec<SourceSpecArg>,
    /// Existing conformance report.json shard to merge (repeatable)
    #[usage(long, var, value_name = "PATH")]
    pub merge: Vec<PathBuf>,
    /// Worker threads for parallel isolated file parsing [available parallelism]
    #[usage(long, value_name = "N")]
    pub jobs: Option<NonZeroUsize>,
    /// Declared Java release version for parsing
    #[usage(long, value_name = "N", default_fn = default_release, default_note = "latest")]
    pub release: syntax::Release,
    /// Enable preview features at the declared release
    #[usage(long)]
    pub preview: bool,
    /// Where to write report.json, report.md and failures/
    #[usage(long, value_name = "DIR", default = "target/conformance")]
    pub out: PathBuf,
    /// Per-file parse limit in seconds; a file over it is a critical finding
    #[usage(long, value_name = "SECS", default = "5")]
    pub timeout: NonZeroU64,
}

impl From<ConformanceCliArgs> for Args {
    fn from(cli: ConformanceCliArgs) -> Self {
        let default_level = syntax::LanguageLevel::new(cli.release, cli.preview);
        let mut sources =
            Vec::with_capacity(cli.valid.len() + cli.preview_jtreg.len() + cli.invalid.len());
        sources.extend(cli.valid.into_iter().map(|spec| {
            let parsed = spec.resolve(default_level, false);
            SourceArg {
                id: parsed.id,
                dir: parsed.dir,
                kind: Kind::Valid,
                level: parsed.level,
                filter: SourceFilter::All,
            }
        }));
        sources.extend(cli.preview_jtreg.into_iter().map(|spec| {
            let parsed = spec.resolve(default_level, true);
            SourceArg {
                id: parsed.id,
                dir: parsed.dir,
                kind: Kind::Valid,
                level: parsed.level,
                filter: SourceFilter::PositivePreviewJtreg,
            }
        }));
        sources.extend(cli.invalid.into_iter().map(|spec| {
            let parsed = spec.resolve(default_level, false);
            SourceArg {
                id: parsed.id,
                dir: parsed.dir,
                kind: Kind::Invalid,
                level: parsed.level,
                filter: SourceFilter::All,
            }
        }));
        Self {
            config: ConfigArgs {
                sources,
                level: default_level,
                timeout_secs: cli.timeout.get(),
                jobs: cli.jobs.map_or_else(conformance::default_jobs, NonZeroUsize::get),
            },
            merge: cli.merge,
            out: cli.out,
        }
    }
}

/// Repository argument parsed from `--repo <ID=PATH>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoArg(pub String, pub PathBuf);

impl std::str::FromStr for RepoArg {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (id, path) = bench::parse_repo_arg(s)?;
        Ok(Self(id, path))
    }
}

/// Run the reproducible Java LSP benchmark suite across servers and repositories.
#[derive(Debug, usage::Args)]
#[usage(crate = usage)]
pub struct BenchCliArgs {
    /// Server spec to benchmark (repeatable)
    #[usage(long = "server", var, value_name = "NAME=CMD")]
    pub servers: Vec<ServerSpec>,
    /// Repository path to benchmark (repeatable)
    #[usage(long = "repo", var, value_name = "ID=PATH")]
    pub repos: Vec<RepoArg>,
    /// Filter matrix by size tier (repeatable)
    #[usage(long = "tier", var, value_enum)]
    pub tiers: Vec<Tier>,
    /// Filter matrix by shape (repeatable)
    #[usage(long = "shape", var, value_enum)]
    pub shapes: Vec<Shape>,
    /// Comma-separated op categories [all]
    #[usage(long = "ops", var, delimiter = ',', value_enum, value_name = "CATEGORIES")]
    pub ops: Vec<OpCategory>,
    /// TOML probe manifest [embedded xtask/bench/probes.toml]
    #[usage(long, value_name = "PATH")]
    pub probes: Option<PathBuf>,
    /// Warmup iterations per probe
    #[usage(long, value_name = "N", default = "5")]
    pub warmup: usize,
    /// Measured iterations per probe
    #[usage(long, value_name = "N", default = "15")]
    pub iterations: NonZeroUsize,
    /// Max seconds to wait for server readiness
    #[usage(long = "ready-timeout", value_name = "SECS", default = "180")]
    pub ready_timeout_secs: NonZeroU64,
    /// Max seconds per individual LSP request
    #[usage(long = "request-timeout", value_name = "SECS", default = "30")]
    pub request_timeout_secs: NonZeroU64,
    /// Skip Phase 4 warm-restart measurement
    #[usage(long)]
    pub skip_warm_restart: bool,
    /// Revision string for the report header [auto-detected]
    #[usage(long, value_name = "TEXT")]
    pub revision: Option<String>,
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

impl From<BenchCliArgs> for BenchArgs {
    fn from(cli: BenchCliArgs) -> Self {
        Self {
            servers: cli.servers,
            repos: cli
                .repos
                .into_iter()
                .map(|RepoArg(id, path)| (id, path))
                .collect(),
            tiers: cli.tiers,
            shapes: cli.shapes,
            ops: cli.ops,
            probes: cli.probes,
            warmup: cli.warmup,
            iterations: cli.iterations.get(),
            ready_timeout_secs: cli.ready_timeout_secs.get(),
            request_timeout_secs: cli.request_timeout_secs.get(),
            skip_warm_restart: cli.skip_warm_restart,
            revision: cli.revision,
            out: cli.out,
            out_dir: cli.out_dir,
            json_out: cli.json_out,
            md_out: cli.md_out,
            html_out: cli.html_out,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub config: ConfigArgs,
    pub merge: Vec<PathBuf>,
    pub out: PathBuf,
}

/// A resolved source argument from the conformance CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceArg {
    pub id: Option<String>,
    pub dir: PathBuf,
    pub kind: Kind,
    pub level: syntax::LanguageLevel,
    pub filter: SourceFilter,
}

/// The parts of [`Config`] that come from the command line.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfigArgs {
    pub sources: Vec<SourceArg>,
    pub level: syntax::LanguageLevel,
    pub timeout_secs: u64,
    pub jobs: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Conformance(Args),
    DiagConformance(DiagConformanceArgs),
    Report(ReportArgs),
    Bench(Box<BenchArgs>),
    BenchPlot(BenchPlotArgs),
    BenchGenPlain(GenPlainArgs),
    ReleasePrep(ReleasePrepArgs),
    ReleaseDocLinks(ReleaseDocLinksArgs),
    Dist(DistArgs),
    Completion(CompletionCmd),
    UsageSpec,
    Help,
    DiagConformanceHelp,
    ReportHelp,
    BenchHelp,
    BenchPlotHelp,
    BenchGenPlainHelp,
    ReleasePrepHelp,
    ReleaseDocLinksHelp,
    DistHelp,
}

pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let refs: Vec<&OsStr> = os_args.iter().map(OsString::as_os_str).collect();
    match XtaskCli::parse_from(&refs) {
        Ok(cli) => Ok(match cli.command {
            Some(XtaskSubcommand::Conformance(c)) => Command::Conformance(c.into()),
            Some(XtaskSubcommand::DiagConformance(d)) => Command::DiagConformance(d),
            Some(XtaskSubcommand::Report(r)) => Command::Report(r),
            Some(XtaskSubcommand::Bench(b)) => Command::Bench(Box::new((*b).into())),
            Some(XtaskSubcommand::BenchPlot(p)) => Command::BenchPlot(p),
            Some(XtaskSubcommand::BenchGenPlain(g)) => Command::BenchGenPlain(g),
            Some(XtaskSubcommand::ReleasePrep(r)) => Command::ReleasePrep(r),
            Some(XtaskSubcommand::ReleaseDocLinks(r)) => Command::ReleaseDocLinks(r),
            Some(XtaskSubcommand::Dist(d)) => Command::Dist(d),
            Some(XtaskSubcommand::Completion(c)) => Command::Completion(c),
            Some(XtaskSubcommand::UsageSpec) => Command::UsageSpec,
            None => Command::Help,
        }),
        Err(usage::Error::Help { cmd, .. }) => Ok(match cmd.name {
            "diag-conformance" => Command::DiagConformanceHelp,
            "report" => Command::ReportHelp,
            "bench" => Command::BenchHelp,
            "bench-plot" => Command::BenchPlotHelp,
            "bench-gen-plain" => Command::BenchGenPlainHelp,
            "release-prep" => Command::ReleasePrepHelp,
            "release-doc-links" => Command::ReleaseDocLinksHelp,
            "dist" => Command::DistHelp,
            _ => Command::Help,
        }),
        Err(err) => Err(usage::render_failure_plain(XtaskCli::spec(), &refs, &err)),
    }
}

/// Source ids come from an explicit `ID=` prefix or the directory name, made unique by a
/// numeric suffix if needed.
fn source_ids(sources: &[SourceArg]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for source in sources {
        let base = source
            .id
            .clone()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| {
                source
                    .dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "source".to_string())
            });
        let mut id = base.clone();
        let mut n = 2;
        while ids.contains(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        ids.push(id);
    }
    ids
}

pub fn to_config(args: &ConfigArgs) -> Config {
    let ids = source_ids(&args.sources);
    let known_divergences =
        conformance::parse_known_divergences(include_str!("../conformance/known-divergences.toml"))
            .unwrap_or_else(|err| {
                eprintln!("warning: invalid embedded known-divergences.toml: {err}");
                Vec::new()
            });
    Config {
        sources: args
            .sources
            .iter()
            .zip(ids)
            .map(|(source, id)| Source {
                id,
                dir: source.dir.clone(),
                kind: source.kind,
                level: source.level,
                filter: source.filter,
            })
            .collect(),
        level: args.level,
        timeout: Duration::from_secs(args.timeout_secs),
        jobs: args.jobs,
        known_divergences,
    }
}

/// Runs the command and returns the process exit code.
pub fn run(args: impl IntoIterator<Item = String>) -> i32 {
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let cli = match XtaskCli::embedded_outcome(&os_args) {
        usage::embedded::Outcome::Parsed(cli) => cli,
        usage::embedded::Outcome::Exit(exit) => {
            if exit.stderr {
                eprint!("{}", exit.text);
            } else {
                print!("{}", exit.text);
            }
            return exit.code;
        }
    };

    let Some(subcmd) = cli.command else {
        if let Some(help) = XtaskCli::render_help(XtaskCli::command(), false) {
            print!("{help}");
        }
        return 0;
    };

    usage::Run::run(subcmd)
}

fn run_conformance(args: Args) -> i32 {
    let config = to_config(&args.config);
    if config.sources.is_empty() && args.merge.is_empty() {
        eprintln!("note: no sources given (use --valid / --invalid); writing an empty report");
    }
    crate::isolate::silence_panics();
    let (res, took) = conformance::timed(|| -> Result<conformance::Report, String> {
        let mut sources = Vec::new();
        for path in &args.merge {
            let shard = conformance::load_report_json(path)?;
            sources.extend(shard.sources);
        }
        if !config.sources.is_empty() {
            sources.extend(conformance::run(&config).sources);
        }
        Ok(conformance::Report { sources })
    });
    let report = match res {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    if let Err(e) = conformance::write_report(&report, &args.out) {
        eprintln!(
            "error: cannot write the report to {}: {e}",
            args.out.display()
        );
        return 1;
    }

    let table = conformance::format_summary_table(&report);
    if !table.is_empty() {
        print!("\n{table}");
    }
    println!("took {took:.1?}; report written to {}", args.out.display());
    if report.critical_count() > 0 {
        println!(
            "{} critical finding(s) (parser bugs): see {}/report.md",
            report.critical_count(),
            args.out.display()
        );
    }
    0
}
