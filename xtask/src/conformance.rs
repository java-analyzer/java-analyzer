//! The conformance runner: parses every `.java` file of the given source directories, checks the
//! parser's invariants on it, and reports how much of the valid code it accepts and how much of
//! the invalid code it rejects. Report only: nothing here decides whether a run "passes".
//! See `docs/specs/0003-java-parser-conformance-testing.md`.

use std::{
    collections::BTreeMap,
    fs, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::isolate::{Isolated, run_isolated};

/// What the files of a source are expected to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Must parse without errors.
    Valid,
    /// Must produce at least one error.
    Invalid,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Valid => "valid",
            Kind::Invalid => "invalid",
        }
    }
}

/// Which `.java` files inside a source directory are included in the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFilter {
    /// Include every `.java` file under `dir`.
    All,
    /// Include only `.java` files matching `jtreg::is_positive_preview_test` for `level.release`.
    PositivePreviewJtreg,
}

#[derive(Debug, Clone)]
pub struct Source {
    /// Name shown in the report.
    pub id: String,
    pub dir: PathBuf,
    pub kind: Kind,
    pub level: syntax::LanguageLevel,
    pub filter: SourceFilter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDivergence {
    pub source: Option<String>,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub sources: Vec<Source>,
    pub level: syntax::LanguageLevel,
    /// Per-file limit for parsing. A file that exceeds it is a critical finding.
    pub timeout: Duration,
    /// Worker threads for parallel isolated file parsing.
    pub jobs: usize,
    /// Known gaps excluded from unexpected divergence counts.
    pub known_divergences: Vec<KnownDivergence>,
}

/// Default worker thread count (`available_parallelism` clamped to `1..=32`).
pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map_or(4, NonZeroUsize::get)
        .clamp(1, 32)
}

/// Formats a [`syntax::LanguageLevel`] for report output (e.g. `Java 8` or `Java 21 (preview)`).
pub fn format_level(level: syntax::LanguageLevel) -> String {
    if level.preview {
        format!("Java {} (preview)", level.release.number())
    } else {
        format!("Java {}", level.release.number())
    }
}

/// Parses `known-divergences.toml` (`[[divergence]]` entries with optional `source` and required
/// `path` and `reason` strings).
pub fn parse_known_divergences(text: &str) -> Result<Vec<KnownDivergence>, String> {
    let mut list = Vec::new();
    let mut current_source: Option<String> = None;
    let mut current_path: Option<String> = None;
    let mut current_reason: Option<String> = None;
    let mut in_entry = false;

    let flush = |list: &mut Vec<KnownDivergence>,
                 source: &mut Option<String>,
                 path: &mut Option<String>,
                 reason: &mut Option<String>|
     -> Result<(), String> {
        let Some(p) = path.take() else {
            return Err("[[divergence]] entry is missing `path`".to_string());
        };
        let Some(r) = reason.take() else {
            return Err(format!("[[divergence]] for `{p}` is missing `reason`"));
        };
        list.push(KnownDivergence {
            source: source.take(),
            path: p,
            reason: r,
        });
        Ok(())
    };

    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[divergence]]" {
            if in_entry {
                flush(
                    &mut list,
                    &mut current_source,
                    &mut current_path,
                    &mut current_reason,
                )?;
            }
            in_entry = true;
            continue;
        }
        if !in_entry {
            return Err(format!("line {}: expected `[[divergence]]`", idx + 1));
        }
        let Some((key, val)) = line.split_once('=') else {
            return Err(format!("line {}: expected `key = \"value\"`", idx + 1));
        };
        let key = key.trim();
        let val = val
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(|| format!("line {}: expected quoted string value", idx + 1))?;
        match key {
            "source" => current_source = Some(val.to_string()),
            "path" => current_path = Some(val.to_string()),
            "reason" => current_reason = Some(val.to_string()),
            other => return Err(format!("line {}: unknown key `{other}`", idx + 1)),
        }
    }
    if in_entry {
        flush(
            &mut list,
            &mut current_source,
            &mut current_path,
            &mut current_reason,
        )?;
    }
    Ok(list)
}

/// How a single file went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Parsed without errors.
    Clean,
    /// Parsed with these errors (`line:col message`, in file order, at most `MAX_ERRORS_KEPT`).
    Errors { count: usize, first: Vec<String> },
    /// The parser panicked.
    Panicked(String),
    /// The parser did not finish within the timeout.
    TimedOut,
    /// The tree's text differs from the file's text.
    RoundtripFailed,
}

const MAX_ERRORS_KEPT: usize = 3;

#[derive(Debug, Clone)]
pub struct FileResult {
    /// Path relative to the source directory, with `/` separators.
    pub path: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone)]
pub struct SourceReport {
    pub id: String,
    pub dir: PathBuf,
    pub kind: Kind,
    pub level: syntax::LanguageLevel,
    /// Why the whole source was not run (missing directory, nothing found).
    pub skipped: Option<String>,
    pub results: Vec<FileResult>,
    /// Number of conforming files not stored individually in `results` (populated when loading
    /// serialized `report.json` shards).
    pub extra_conforming: usize,
    /// Files that were not parsed, with the reason.
    pub skipped_files: Vec<(String, String)>,
    /// Known divergences configured for this run.
    pub known: Vec<KnownDivergence>,
}

impl SourceReport {
    pub fn files(&self) -> usize {
        self.extra_conforming + self.results.len()
    }

    fn known_reason(&self, path: &str) -> Option<&str> {
        self.known
            .iter()
            .find(|k| {
                k.source.as_deref().is_none_or(|s| s == self.id)
                    && (path == k.path || path.ends_with(&format!("/{}", k.path)))
            })
            .map(|k| k.reason.as_str())
    }

    /// Findings that mean a parser bug whatever the file is (panic, hang, lossy tree).
    pub fn critical(&self) -> impl Iterator<Item = &FileResult> {
        self.results.iter().filter(|r| {
            matches!(
                r.outcome,
                Outcome::Panicked(_) | Outcome::TimedOut | Outcome::RoundtripFailed
            )
        })
    }

    /// Files that behaved as the source's kind demands.
    pub fn conforming(&self) -> usize {
        self.extra_conforming
            + self
                .results
                .iter()
                .filter(|r| {
                    matches!(
                        (&r.outcome, self.kind),
                        (Outcome::Clean, Kind::Valid) | (Outcome::Errors { .. }, Kind::Invalid)
                    )
                })
                .count()
    }

    /// Unexpected gaps: valid files with errors, invalid files without, excluding entries in
    /// `known-divergences.toml`. Critical findings are counted separately.
    pub fn gaps(&self) -> impl Iterator<Item = &FileResult> {
        self.results.iter().filter(move |r| {
            let is_gap = matches!(
                (&r.outcome, self.kind),
                (Outcome::Errors { .. }, Kind::Valid) | (Outcome::Clean, Kind::Invalid)
            );
            is_gap && self.known_reason(&r.path).is_none()
        })
    }

    /// Gaps that match an entry in `known-divergences.toml`, paired with their justification.
    pub fn known_divergences(&self) -> impl Iterator<Item = (&FileResult, &str)> {
        self.results.iter().filter_map(move |r| {
            let is_gap = matches!(
                (&r.outcome, self.kind),
                (Outcome::Errors { .. }, Kind::Valid) | (Outcome::Clean, Kind::Invalid)
            );
            is_gap
                .then(|| self.known_reason(&r.path).map(|reason| (r, reason)))
                .flatten()
        })
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    pub sources: Vec<SourceReport>,
}

impl Report {
    pub fn critical_count(&self) -> usize {
        self.sources.iter().map(|s| s.critical().count()).sum()
    }
}

struct WorkItem {
    source_idx: usize,
    relative: String,
    path: PathBuf,
    level: syntax::LanguageLevel,
    filter: SourceFilter,
}

enum WorkOutcome {
    Skipped(String),
    FilteredOut,
    Parsed(Outcome),
}

pub fn run(config: &Config) -> Report {
    let mut reports = Vec::with_capacity(config.sources.len());
    let mut worklist = Vec::new();

    for (source_idx, source) in config.sources.iter().enumerate() {
        let mut report = SourceReport {
            id: source.id.clone(),
            dir: source.dir.clone(),
            kind: source.kind,
            level: source.level,
            skipped: None,
            results: Vec::new(),
            extra_conforming: 0,
            skipped_files: Vec::new(),
            known: config.known_divergences.clone(),
        };

        if !source.dir.is_dir() {
            report.skipped = Some(format!("{} is not a directory", source.dir.display()));
            reports.push(report);
            continue;
        }

        let mut files = Vec::new();
        if let Err(e) = collect_java_files(&source.dir, &mut files) {
            report.skipped = Some(format!("cannot read {}: {e}", source.dir.display()));
            reports.push(report);
            continue;
        }
        files.sort();
        if files.is_empty() {
            report.skipped = Some(format!("no .java files under {}", source.dir.display()));
            reports.push(report);
            continue;
        }

        for path in files {
            let relative = path
                .strip_prefix(&source.dir)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            worklist.push(WorkItem {
                source_idx,
                relative,
                path,
                level: source.level,
                filter: source.filter,
            });
        }

        reports.push(report);
    }

    if !worklist.is_empty() {
        let worker_count = config.jobs.max(1).min(worklist.len());
        let mut outcomes: Vec<(usize, WorkOutcome)> = Vec::with_capacity(worklist.len());

        if worker_count == 1 {
            for (idx, item) in worklist.iter().enumerate() {
                outcomes.push((idx, process_work_item(item, config.timeout)));
            }
        } else {
            let next_idx = AtomicUsize::new(0);
            let work_ref = &worklist;
            let next_ref = &next_idx;
            let timeout = config.timeout;

            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    handles.push(scope.spawn(move || {
                        let mut local = Vec::new();
                        loop {
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some(item) = work_ref.get(idx) else {
                                break;
                            };
                            local.push((idx, process_work_item(item, timeout)));
                        }
                        local
                    }));
                }
                for handle in handles {
                    if let Ok(local) = handle.join() {
                        outcomes.extend(local);
                    }
                }
            });
            outcomes.sort_by_key(|(idx, _)| *idx);
        }

        for (idx, outcome) in outcomes {
            let Some(item) = worklist.get(idx) else {
                continue;
            };
            let Some(report) = reports.get_mut(item.source_idx) else {
                continue;
            };
            match outcome {
                WorkOutcome::Skipped(reason) => {
                    report.skipped_files.push((item.relative.clone(), reason));
                }
                WorkOutcome::FilteredOut => {}
                WorkOutcome::Parsed(file_outcome) => {
                    report.results.push(FileResult {
                        path: item.relative.clone(),
                        outcome: file_outcome,
                    });
                }
            }
        }
    }

    for (source, report) in config.sources.iter().zip(&mut reports) {
        if source.filter == SourceFilter::PositivePreviewJtreg
            && report.skipped.is_none()
            && report.results.is_empty()
            && report.skipped_files.is_empty()
        {
            report.skipped = Some(format!(
                "no positive preview jtreg .java files under {}",
                source.dir.display()
            ));
        }
    }

    Report { sources: reports }
}

fn process_work_item(item: &WorkItem, timeout: Duration) -> WorkOutcome {
    match fs::read(&item.path) {
        Err(e) => WorkOutcome::Skipped(format!("cannot read: {e}")),
        Ok(bytes) => match String::from_utf8(bytes) {
            Err(_) => WorkOutcome::Skipped("not valid UTF-8".to_string()),
            Ok(text) => {
                if item.filter == SourceFilter::PositivePreviewJtreg
                    && !crate::jtreg::is_positive_preview_test(&text, item.level.release)
                {
                    return WorkOutcome::FilteredOut;
                }
                WorkOutcome::Parsed(check_file_with_level(text, item.level, timeout))
            }
        },
    }
}

/// Collects `.java` files below `dir`. Symbolic links are not followed, so a link cycle cannot
/// hang the walk.
fn collect_java_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_java_files(&path, out)?;
        } else if file_type.is_file() && path.extension().is_some_and(|e| e == "java") {
            out.push(path);
        }
    }
    Ok(())
}

/// Parses `text` at [`syntax::LanguageLevel::latest`] in isolation and checks the parser's
/// invariants.
pub fn check_file(text: String, timeout: Duration) -> Outcome {
    check_file_with_level(text, syntax::LanguageLevel::latest(), timeout)
}

/// Parses `text` at `level` in isolation and checks the parser's invariants.
pub fn check_file_with_level(
    text: String,
    level: syntax::LanguageLevel,
    timeout: Duration,
) -> Outcome {
    let isolated = run_isolated(timeout, move || {
        let parse = syntax::parse_with_level(&text, level);
        if parse.syntax_node().text().to_string() != text {
            return Outcome::RoundtripFailed;
        }
        let errors = parse.errors();
        if errors.is_empty() {
            return Outcome::Clean;
        }
        let first = errors
            .iter()
            .take(MAX_ERRORS_KEPT)
            .map(|e| {
                let (line, col) = line_col(&text, usize::from(e.range.start()));
                format!("{line}:{col} {}", ide::classify_syntax_error(e).1)
            })
            .collect();
        Outcome::Errors {
            count: errors.len(),
            first,
        }
    });
    match isolated {
        Isolated::Done(outcome) => outcome,
        Isolated::Panicked(message) => Outcome::Panicked(message),
        Isolated::TimedOut => Outcome::TimedOut,
    }
}

/// 1-based line and column (counted in `char`s) of a byte offset.
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[line_start..].chars().count() + 1)
}

// ---- Report output ----

pub const REPORT_SCHEMA: u64 = 1;

#[derive(serde::Deserialize)]
struct RawReport {
    schema: u64,
    #[serde(default)]
    sources: Vec<RawSource>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSource {
    id: String,
    #[serde(default)]
    dir: String,
    kind: String,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    skipped: Option<String>,
    #[serde(default)]
    files: usize,
    #[serde(default)]
    conforming: usize,
    #[serde(default)]
    critical: Vec<RawFileResult>,
    #[serde(default)]
    gaps: Vec<RawFileResult>,
    #[serde(default)]
    known_divergences: Vec<RawKnownDivergence>,
    #[serde(default)]
    skipped_files: Vec<RawSkippedFile>,
}

#[derive(serde::Deserialize)]
struct RawFileResult {
    path: String,
    outcome: String,
    #[serde(default)]
    errors: Option<usize>,
    #[serde(default)]
    first: Vec<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawKnownDivergence {
    path: String,
    reason: String,
}

#[derive(serde::Deserialize)]
struct RawSkippedFile {
    path: String,
    reason: String,
}

fn parse_level(raw: &str) -> Result<syntax::LanguageLevel, String> {
    let rest = raw
        .strip_prefix("Java ")
        .ok_or_else(|| format!("invalid conformance language level `{raw}`"))?;
    let (num_str, preview) = match rest.strip_suffix(" (preview)") {
        Some(n) => (n, true),
        None => (rest, false),
    };
    let release = num_str
        .parse::<syntax::Release>()
        .map_err(|err| format!("invalid conformance language level `{raw}`: {err}"))?;
    Ok(syntax::LanguageLevel::new(release, preview))
}

/// Losslessly parses a serialized `report.json` shard back into a [`Report`].
pub fn parse_report_json(text: &str) -> Result<Report, String> {
    let raw: RawReport =
        serde_json::from_str(text).map_err(|err| format!("invalid JSON: {err}"))?;
    if raw.schema != REPORT_SCHEMA {
        return Err(format!(
            "unsupported conformance report schema {} (expected {REPORT_SCHEMA})",
            raw.schema
        ));
    }

    let mut sources = Vec::with_capacity(raw.sources.len());
    for src in raw.sources {
        let kind = match src.kind.as_str() {
            "valid" => Kind::Valid,
            "invalid" => Kind::Invalid,
            other => {
                return Err(format!(
                    "unknown source kind `{other}` for source `{}`",
                    src.id
                ));
            }
        };
        let level = match src.level.as_deref() {
            Some(lvl) => parse_level(lvl)?,
            None => syntax::LanguageLevel::latest(),
        };

        let mut results =
            Vec::with_capacity(src.critical.len() + src.gaps.len() + src.known_divergences.len());

        for entry in src.critical {
            let outcome = match entry.outcome.as_str() {
                "panic" => Outcome::Panicked(entry.message.unwrap_or_default()),
                "timeout" => Outcome::TimedOut,
                "roundtrip" => Outcome::RoundtripFailed,
                other => {
                    return Err(format!(
                        "unexpected critical outcome `{other}` for `{}` in source `{}`",
                        entry.path, src.id
                    ));
                }
            };
            results.push(FileResult {
                path: entry.path,
                outcome,
            });
        }

        for entry in src.gaps {
            let outcome = match entry.outcome.as_str() {
                "errors" => Outcome::Errors {
                    count: entry.errors.unwrap_or(entry.first.len()),
                    first: entry.first,
                },
                "clean" => Outcome::Clean,
                other => {
                    return Err(format!(
                        "unexpected gap outcome `{other}` for `{}` in source `{}`",
                        entry.path, src.id
                    ));
                }
            };
            results.push(FileResult {
                path: entry.path,
                outcome,
            });
        }

        let mut known = Vec::with_capacity(src.known_divergences.len());
        for div in src.known_divergences {
            let outcome = match kind {
                Kind::Valid => Outcome::Errors {
                    count: 1,
                    first: Vec::new(),
                },
                Kind::Invalid => Outcome::Clean,
            };
            results.push(FileResult {
                path: div.path.clone(),
                outcome,
            });
            known.push(KnownDivergence {
                source: Some(src.id.clone()),
                path: div.path,
                reason: div.reason,
            });
        }

        // Match longest path first so exact paths always take precedence over suffix rules.
        known.sort_by_key(|k| std::cmp::Reverse(k.path.len()));

        let extra_conforming = src.conforming;
        if src.skipped.is_none() && extra_conforming + results.len() != src.files {
            return Err(format!(
                "source `{}` has inconsistent counts: files={}, conforming={}, non-conforming={}",
                src.id,
                src.files,
                src.conforming,
                results.len()
            ));
        }

        let skipped_files = src
            .skipped_files
            .into_iter()
            .map(|sf| (sf.path, sf.reason))
            .collect();

        sources.push(SourceReport {
            id: src.id,
            dir: PathBuf::from(src.dir),
            kind,
            level,
            skipped: src.skipped,
            results,
            extra_conforming,
            skipped_files,
            known,
        });
    }

    Ok(Report { sources })
}

/// Reads and parses a `report.json` shard from disk.
pub fn load_report_json(path: &Path) -> Result<Report, String> {
    let text = fs::read_to_string(path)
        .map_err(|err| format!("cannot read conformance report {}: {err}", path.display()))?;
    parse_report_json(&text)
        .map_err(|err| format!("invalid conformance report {}: {err}", path.display()))
}

pub fn to_json(report: &Report) -> Value {
    let sources: Vec<Value> = report
        .sources
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "dir": s.dir.display().to_string(),
                "kind": s.kind.as_str(),
                "level": format_level(s.level),
                "skipped": s.skipped,
                "files": s.files(),
                "conforming": s.conforming(),
                "critical": s.critical().map(file_json).collect::<Vec<_>>(),
                "gaps": s.gaps().map(file_json).collect::<Vec<_>>(),
                "knownDivergences": s.known_divergences()
                    .map(|(r, reason)| json!({ "path": r.path, "reason": reason }))
                    .collect::<Vec<_>>(),
                "skippedFiles": s.skipped_files.iter()
                    .map(|(path, reason)| json!({ "path": path, "reason": reason }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "schema": REPORT_SCHEMA, "sources": sources })
}

fn file_json(result: &FileResult) -> Value {
    match &result.outcome {
        Outcome::Clean => json!({ "path": result.path, "outcome": "clean" }),
        Outcome::Errors { count, first } => {
            json!({ "path": result.path, "outcome": "errors", "errors": count, "first": first })
        }
        Outcome::Panicked(message) => {
            json!({ "path": result.path, "outcome": "panic", "message": message })
        }
        Outcome::TimedOut => json!({ "path": result.path, "outcome": "timeout" }),
        Outcome::RoundtripFailed => json!({ "path": result.path, "outcome": "roundtrip" }),
    }
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        "n/a".to_string()
    } else {
        format!("{:.1}%", part as f64 * 100.0 / whole as f64)
    }
}

/// How many entries of a list the Markdown report shows before saying how many more there are.
const MD_LIST_LIMIT: usize = 25;

pub fn to_markdown(report: &Report) -> String {
    let mut out = String::from("# Java parser conformance report\n\n");
    out.push_str("Report only: this run never fails on conformance results.\n\n");

    let critical = report.critical_count();
    if critical > 0 {
        out.push_str(&format!("## Critical findings: {critical}\n\n"));
        out.push_str(
            "Panics, timeouts and lossy trees are parser bugs whatever the file contains.\n\n",
        );
        for source in &report.sources {
            for r in source.critical() {
                out.push_str(&format!(
                    "- `{}` / `{}`: {}\n",
                    source.id,
                    r.path,
                    describe(&r.outcome)
                ));
            }
        }
        out.push('\n');
    } else {
        out.push_str("## Critical findings: none\n\n");
    }

    out.push_str("## Summary\n\n");
    out.push_str("| Source | Level | Kind | Files | Conforming | Rate | Critical | Skipped |\n");
    out.push_str("|---|---|---|---:|---:|---:|---:|---|\n");
    for s in &report.sources {
        let skipped = match (&s.skipped, s.skipped_files.len()) {
            (Some(reason), _) => format!("source: {reason}"),
            (None, 0) => String::new(),
            (None, n) => format!("{n} file(s)"),
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            s.id,
            format_level(s.level),
            s.kind.as_str(),
            s.files(),
            s.conforming(),
            percent(s.conforming(), s.files()),
            s.critical().count(),
            skipped
        ));
    }
    out.push('\n');

    for s in &report.sources {
        if s.skipped.is_some() || s.files() == 0 {
            continue;
        }
        out.push_str(&format!("## {} ({})\n\n", s.id, s.kind.as_str()));
        let gaps: Vec<&FileResult> = s.gaps().collect();
        let (heading, none) = match s.kind {
            Kind::Valid => (
                "Valid files that produced errors (completeness gaps)",
                "Every valid file parsed cleanly.",
            ),
            Kind::Invalid => (
                "Invalid files that parsed cleanly (compliance gaps)",
                "Every invalid file was rejected.",
            ),
        };
        if gaps.is_empty() {
            out.push_str(&format!("{none}\n\n"));
        } else {
            out.push_str(&format!("{heading}: {}\n\n", gaps.len()));
            for r in gaps.iter().take(MD_LIST_LIMIT) {
                out.push_str(&format!("- `{}`: {}\n", r.path, describe(&r.outcome)));
            }
            if gaps.len() > MD_LIST_LIMIT {
                out.push_str(&format!("- ... and {} more\n", gaps.len() - MD_LIST_LIMIT));
            }
            out.push('\n');
            if s.kind == Kind::Valid {
                push_message_histogram(&mut out, &gaps);
            }
        }
        let known: Vec<_> = s.known_divergences().collect();
        if !known.is_empty() {
            out.push_str(&format!(
                "Known divergences excluded (`known-divergences.toml`): {}\n\n",
                known.len()
            ));
            for (r, reason) in known.iter().take(MD_LIST_LIMIT) {
                out.push_str(&format!("- `{}`: {reason}\n", r.path));
            }
            out.push('\n');
        }
        for (path, reason) in s.skipped_files.iter().take(MD_LIST_LIMIT) {
            out.push_str(&format!("- skipped `{path}`: {reason}\n"));
        }
        if !s.skipped_files.is_empty() {
            out.push('\n');
        }
    }
    out
}

/// The most common first-error messages across the failing valid files: the cheapest way to see
/// which construct the parser lacks.
fn push_message_histogram(out: &mut String, gaps: &[&FileResult]) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for r in gaps {
        if let Outcome::Errors { first, .. } = &r.outcome
            && let Some(first) = first.first()
        {
            let message = first.split_once(' ').map_or(first.as_str(), |(_, m)| m);
            *counts.entry(message.to_string()).or_default() += 1;
        }
    }
    let mut counts: Vec<(String, usize)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.push_str("First error of each failing file, most common first:\n\n");
    for (message, count) in counts.iter().take(10) {
        out.push_str(&format!("- {count} x {message}\n"));
    }
    out.push('\n');
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Clean => "parsed without errors".to_string(),
        Outcome::Errors { count, first } => {
            format!("{count} error(s), first: {}", first.join("; "))
        }
        Outcome::Panicked(message) => format!("panic: {message}"),
        Outcome::TimedOut => "timed out".to_string(),
        Outcome::RoundtripFailed => "the tree text differs from the file".to_string(),
    }
}

/// Writes `failures/<source>/<category>.txt` file lists for triage.
pub fn write_failure_lists(report: &Report, out_dir: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(out_dir.join("failures"));
    for s in &report.sources {
        let dir = out_dir.join("failures").join(sanitize(&s.id));
        let mut lists: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for r in s.critical() {
            lists.entry("critical").or_default().push(&r.path);
        }
        let gap_name = match s.kind {
            Kind::Valid => "completeness",
            Kind::Invalid => "compliance",
        };
        for r in s.gaps() {
            lists.entry(gap_name).or_default().push(&r.path);
        }
        if lists.is_empty() {
            continue;
        }
        fs::create_dir_all(&dir)?;
        for (name, paths) in lists {
            fs::write(dir.join(format!("{name}.txt")), paths.join("\n") + "\n")?;
        }
    }
    Ok(())
}

/// A source id as a single, safe path component.
fn sanitize(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "source".to_string()
    } else {
        cleaned
    }
}

/// Writes `report.json`, `report.md` and the failure lists to `out_dir`.
pub fn write_report(report: &Report, out_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(out_dir)?;
    let json = serde_json::to_string_pretty(&to_json(report)).map_err(io::Error::other)?;
    fs::write(out_dir.join("report.json"), json + "\n")?;
    fs::write(out_dir.join("report.md"), to_markdown(report))?;
    write_failure_lists(report, out_dir)
}

/// Formats a column-aligned plaintext summary table for terminal output.
pub fn format_summary_table(report: &Report) -> String {
    if report.sources.is_empty() {
        return String::new();
    }

    let headers = [
        "Source",
        "Level",
        "Files",
        "Conforming",
        "Rate",
        "Critical",
        "Notes",
    ];
    let mut rows: Vec<[String; 7]> = Vec::with_capacity(report.sources.len() + 1);

    let mut total_files = 0usize;
    let mut total_conforming = 0usize;
    let mut total_critical = 0usize;
    let mut total_gaps = 0usize;
    let mut total_known = 0usize;

    let any_known = report
        .sources
        .iter()
        .any(|s| s.skipped.is_none() && s.known_divergences().next().is_some());

    for s in &report.sources {
        if let Some(reason) = &s.skipped {
            rows.push([
                s.id.clone(),
                format_level(s.level),
                "-".to_string(),
                "-".to_string(),
                if any_known { "- ".to_string() } else { "-".to_string() },
                "-".to_string(),
                format!("skipped ({reason})"),
            ]);
            continue;
        }
        let files = s.files();
        let conforming = s.conforming();
        let critical = s.critical().count();
        let gaps = s.gaps().count();
        let known = s.known_divergences().count();

        total_files += files;
        total_conforming += conforming;
        total_critical += critical;
        total_gaps += gaps;
        total_known += known;

        let rate = format_rate(conforming, files, known, any_known);
        let notes = format_notes(gaps, known, critical);
        rows.push([
            s.id.clone(),
            format_level(s.level),
            files.to_string(),
            conforming.to_string(),
            rate,
            critical.to_string(),
            notes,
        ]);
    }

    let total_row = (report.sources.len() > 1).then(|| {
        [
            "Total".to_string(),
            String::new(),
            total_files.to_string(),
            total_conforming.to_string(),
            format_rate(total_conforming, total_files, total_known, any_known),
            total_critical.to_string(),
            format_notes(total_gaps, total_known, total_critical),
        ]
    });

    let mut widths = headers.map(str::len);
    for row in rows.iter().chain(total_row.iter()) {
        for (w, cell) in widths.iter_mut().zip(row.iter()) {
            *w = (*w).max(cell.len());
        }
    }

    let mut out = String::new();
    write_table_row(&mut out, &headers, &widths);
    let sep: [String; 7] = widths.map(|w| "-".repeat(w));
    write_table_row(&mut out, &sep.each_ref().map(String::as_str), &widths);
    for row in &rows {
        write_table_row(&mut out, &row.each_ref().map(String::as_str), &widths);
    }
    if let Some(total) = &total_row {
        write_table_row(&mut out, &sep.each_ref().map(String::as_str), &widths);
        write_table_row(&mut out, &total.each_ref().map(String::as_str), &widths);
    }
    out
}

fn format_rate(conforming: usize, files: usize, known: usize, reserve_star: bool) -> String {
    let effective = files.saturating_sub(known);
    if effective == 0 {
        return if reserve_star {
            "- ".to_string()
        } else {
            "-".to_string()
        };
    }
    let pct = (conforming as f64 / effective as f64) * 100.0;
    if known > 0 {
        format!("{pct:.1}%*")
    } else if reserve_star {
        format!("{pct:.1}% ")
    } else {
        format!("{pct:.1}%")
    }
}

fn format_notes(gaps: usize, known: usize, critical: usize) -> String {
    let mut parts = Vec::new();
    if gaps > 0 {
        parts.push(format!("{gaps} gap(s)"));
    }
    if known > 0 {
        parts.push(format!("{known} known divergence(s)"));
    }
    if parts.is_empty() && critical == 0 {
        "clean".to_string()
    } else if parts.is_empty() {
        format!("{critical} critical")
    } else {
        parts.join(", ")
    }
}

fn write_table_row(out: &mut String, cols: &[&str; 7], widths: &[usize; 7]) {
    use std::fmt::Write as _;
    let [c0, c1, c2, c3, c4, c5, c6] = *cols;
    let [w0, w1, w2, w3, w4, w5, _] = *widths;
    let _ = writeln!(
        out,
        "{c0:<w0$}  {c1:<w1$}  {c2:>w2$}  {c3:>w3$}  {c4:>w4$}  {c5:>w5$}  {c6}",
    );
}

/// Used by the CLI to show how long a run took.
pub fn timed<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = f();
    (value, started.elapsed())
}
