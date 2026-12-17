use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::json;

use super::{
    BenchArgs, ServerSpec,
    client::{LspClient, ServerCaps},
    ops::{OpKind, PlannedOp, execute_op, is_empty_result},
    probes::{OpCategory, RepoSpec},
    report::{LifecycleStats, OpStats, RepoServerResult},
    rss::RssSampler,
};

struct CacheDirGuard {
    path: PathBuf,
}

impl CacheDirGuard {
    fn create_fresh(repo_id: &str, server_name: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let safe_server: String = server_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
            .collect();
        let path = std::env::temp_dir().join(format!(
            "java-analyzer-bench-{repo_id}-{safe_server}-{}-{stamp}",
            std::process::id()
        ));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path)
            .map_err(|e| format!("failed to create cache dir {}: {e}", path.display()))?;
        Ok(Self { path })
    }
}

impl Drop for CacheDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(super) fn run_single_pair(
    args: &BenchArgs,
    repo: &RepoSpec,
    repo_dir: &Path,
    file_count: usize,
    server: &ServerSpec,
    active_categories: &BTreeSet<OpCategory>,
) -> Result<RepoServerResult, String> {
    let cache_guard = CacheDirGuard::create_fresh(&repo.id, &server.name)?;
    let ready_timeout = Duration::from_secs(args.ready_timeout_secs);
    let request_timeout = Duration::from_secs(args.request_timeout_secs);

    let file_cache = load_probe_files(repo, repo_dir);
    let initial_probe = pick_initial_probe_file(repo, repo_dir, &file_cache);

    // Phase 1: Cold Start & Cold First Response
    let cold_spawn = Instant::now();
    let mut client = LspClient::spawn(&server.cmd, repo_dir, &cache_guard.path)?;
    let rss_sampler = RssSampler::start(client.pid());

    let caps = client.initialize(repo_dir, ready_timeout)?;
    let cold_init_ms = cold_spawn.elapsed().as_secs_f64() * 1000.0;

    let cold_first_response_ms =
        measure_first_response(&mut client, &caps, initial_probe.as_ref(), cold_spawn, request_timeout);

    let cold_ready_ms =
        wait_until_ready(&mut client, &caps, repo, repo_dir, &file_cache, cold_spawn, ready_timeout, request_timeout);
    eprintln!(
        "[bench]   cold: init={:.0}ms, 1st={}, ready={}",
        cold_init_ms,
        cold_first_response_ms.map_or_else(|| "N/A".to_string(), |v| format!("{v:.0}ms")),
        cold_ready_ms.map_or_else(|| "timeout".to_string(), |v| format!("{v:.0}ms")),
    );

    // Open all clean & probe files so diagnostics and operations have live buffers.
    let mut open_uris = BTreeMap::new();
    for (rel, text) in &file_cache {
        let full = repo_dir.join(rel);
        if let Ok(uri) = client.ensure_open(&full, text) {
            open_uris.insert(rel.clone(), uri);
        }
    }

    // Build ordered execution plan of interactive operations.
    let plan = build_op_plan(repo, &caps, active_categories);
    let mut first_ms_map: BTreeMap<String, f64> = BTreeMap::new();
    let mut op_acc: BTreeMap<String, OpAccumulator> = BTreeMap::new();

    // Phase 2: Unwarmed First-Call capture (pass 1) + Warmup passes.
    for op in &plan {
        if !op.supported {
            continue;
        }
        let outcome = execute_op(&mut client, &caps, repo_dir, &file_cache, &open_uris, op, request_timeout);
        if outcome.error {
            // Still record unwarmed timing if desired, or only record elapsed.
            first_ms_map.insert(op.id.clone(), outcome.elapsed_ms);
        } else {
            first_ms_map.insert(op.id.clone(), outcome.elapsed_ms);
        }
    }

    for _ in 0..args.warmup {
        for op in &plan {
            if !op.supported {
                continue;
            }
            let _ = execute_op(&mut client, &caps, repo_dir, &file_cache, &open_uris, op, request_timeout);
        }
    }

    // Phase 3: Measured steady-state runs.
    rss_sampler.mark_steady_start();
    for _ in 0..args.iterations {
        for op in &plan {
            if !op.supported {
                continue;
            }
            let outcome = execute_op(&mut client, &caps, repo_dir, &file_cache, &open_uris, op, request_timeout);
            let acc = op_acc.entry(op.id.clone()).or_default();
            acc.total_requests += 1;
            if outcome.error {
                acc.errors += 1;
            } else {
                acc.samples_ms.push(outcome.elapsed_ms);
                if outcome.hit {
                    acc.hits += 1;
                }
            }
        }
    }

    // Count false-positive ERROR diagnostics on untouched clean files.
    let clean_file_errors = count_clean_file_errors(&client, repo, &open_uris);

    let rss_summary = rss_sampler.finish();
    client.shutdown(request_timeout);

    // Phase 4: Warm Restart reusing the same cache directory.
    let (warm_init_ms, warm_first_response_ms, warm_ready_ms) = if args.skip_warm_restart {
        (None, None, None)
    } else {
        let warm_spawn = Instant::now();
        let mut warm_client = LspClient::spawn(&server.cmd, repo_dir, &cache_guard.path)?;
        let warm_caps = warm_client.initialize(repo_dir, ready_timeout)?;
        let w_init = warm_spawn.elapsed().as_secs_f64() * 1000.0;
        let w_first = measure_first_response(
            &mut warm_client,
            &warm_caps,
            initial_probe.as_ref(),
            warm_spawn,
            request_timeout,
        );
        let w_ready = wait_until_ready(
            &mut warm_client,
            &warm_caps,
            repo,
            repo_dir,
            &file_cache,
            warm_spawn,
            ready_timeout,
            request_timeout,
        );
        warm_client.shutdown(request_timeout);
        (Some(w_init), w_first, w_ready)
    };

    let mut ops = BTreeMap::new();
    let mut total_requests = 0usize;
    let mut total_errors = 0usize;
    for op in &plan {
        if !op.supported {
            ops.insert(op.id.clone(), OpStats::unsupported());
            continue;
        }
        let acc = op_acc.remove(&op.id).unwrap_or_default();
        total_requests += acc.total_requests;
        total_errors += acc.errors;
        let first = first_ms_map.get(&op.id).copied();
        ops.insert(
            op.id.clone(),
            OpStats::from_samples(
                first,
                &acc.samples_ms,
                acc.total_requests,
                acc.errors,
                acc.hits,
            ),
        );
    }

    Ok(RepoServerResult {
        repo: repo.id.clone(),
        tier: repo.tier,
        shapes: repo.shapes.clone(),
        files: file_count,
        server: server.name.clone(),
        capabilities: caps.to_coverage_map(),
        lifecycle: LifecycleStats {
            cold_init_ms,
            cold_first_response_ms,
            cold_ready_ms,
            warm_init_ms,
            warm_first_response_ms,
            warm_ready_ms,
            peak_rss_mb: rss_summary.peak_rss_mb,
            steady_rss_mb: rss_summary.steady_rss_mb,
            clean_file_errors,
        },
        total_requests,
        total_errors,
        ops,
    })
}

#[derive(Default)]
struct OpAccumulator {
    samples_ms: Vec<f64>,
    total_requests: usize,
    errors: usize,
    hits: usize,
}

const ORDERED_OPS: [(&str, OpCategory); 33] = [
    ("hover_workspace", OpCategory::Nav),
    ("hover_jdk", OpCategory::Nav),
    ("def_workspace", OpCategory::Nav),
    ("def_jdk", OpCategory::Nav),
    ("type_def", OpCategory::Nav),
    ("doc_symbol_small", OpCategory::Nav),
    ("doc_symbol_large", OpCategory::Nav),
    ("workspace_symbol", OpCategory::Nav),
    ("impl_simple", OpCategory::Hierarchy),
    ("impl_deep", OpCategory::Hierarchy),
    ("impl_wide", OpCategory::Hierarchy),
    ("hierarchy_super", OpCategory::Hierarchy),
    ("hierarchy_sub", OpCategory::Hierarchy),
    ("refs_local", OpCategory::Refactor),
    ("refs_cross_file", OpCategory::Refactor),
    ("rename_local", OpCategory::Refactor),
    ("rename_private", OpCategory::Refactor),
    ("rename_public", OpCategory::Refactor),
    ("code_action_fix", OpCategory::Refactor),
    ("code_action_refactor", OpCategory::Refactor),
    ("completion_dot_workspace", OpCategory::Completion),
    ("completion_dot_jdk", OpCategory::Completion),
    ("completion_dot_generic", OpCategory::Completion),
    ("completion_scope", OpCategory::Completion),
    ("completion_auto_import", OpCategory::Completion),
    ("completion_override", OpCategory::Completion),
    ("completion_resolve", OpCategory::Completion),
    ("edit_body", OpCategory::Edit),
    ("edit_signature", OpCategory::Edit),
    ("signature_help", OpCategory::Edit),
    ("semantic_tokens", OpCategory::Present),
    ("inlay_hints", OpCategory::Present),
    ("formatting", OpCategory::Present),
];

fn op_supported_by_caps(op_id: &str, caps: &ServerCaps) -> bool {
    match op_id {
        "hover_workspace" | "hover_jdk" => caps.hover,
        "def_workspace" | "def_jdk" => caps.definition,
        "type_def" => caps.type_definition,
        "doc_symbol_small" | "doc_symbol_large" => caps.document_symbol,
        "workspace_symbol" => caps.workspace_symbol,
        "impl_simple" | "impl_deep" | "impl_wide" => caps.implementation,
        "hierarchy_super" | "hierarchy_sub" => caps.type_hierarchy,
        "refs_local" | "refs_cross_file" => caps.references,
        "rename_local" | "rename_private" | "rename_public" => caps.rename,
        "code_action_fix" | "code_action_refactor" => caps.code_action,
        "completion_dot_workspace"
        | "completion_dot_jdk"
        | "completion_dot_generic"
        | "completion_scope"
        | "completion_auto_import"
        | "completion_override" => caps.completion,
        "completion_resolve" => caps.completion && caps.completion_resolve,
        "edit_body" | "edit_signature" => caps.hover || caps.document_symbol,
        "signature_help" => caps.signature_help,
        "semantic_tokens" => caps.semantic_tokens,
        "inlay_hints" => caps.inlay_hints,
        "formatting" => caps.formatting,
        _ => false,
    }
}

fn build_op_plan(
    repo: &RepoSpec,
    caps: &ServerCaps,
    active_categories: &BTreeSet<OpCategory>,
) -> Vec<PlannedOp> {
    let mut plan = Vec::new();
    for (op_id, category) in ORDERED_OPS {
        if !active_categories.contains(&category) {
            continue;
        }
        let kind = if let Some(spec) = repo.probes.get(op_id) {
            OpKind::Probe(spec.clone())
        } else if let Some(spec) = repo.edits.get(op_id) {
            OpKind::Edit(spec.clone())
        } else if let Some(spec) = repo.completions.get(op_id) {
            OpKind::Completion(spec.clone())
        } else {
            continue;
        };
        plan.push(PlannedOp {
            id: op_id.to_string(),
            supported: op_supported_by_caps(op_id, caps),
            kind,
        });
    }
    plan
}

fn load_probe_files(repo: &RepoSpec, repo_dir: &Path) -> BTreeMap<String, String> {
    let mut rels = BTreeSet::new();
    for rel in &repo.clean_files {
        rels.insert(rel.clone());
    }
    for spec in repo.probes.values() {
        rels.insert(spec.file.clone());
    }
    for spec in repo.edits.values() {
        rels.insert(spec.file.clone());
    }
    for spec in repo.completions.values() {
        rels.insert(spec.file.clone());
    }

    let mut cache = BTreeMap::new();
    for rel in rels {
        let full = repo_dir.join(&rel);
        if let Ok(text) = fs::read_to_string(&full) {
            cache.insert(rel, text);
        }
    }
    cache
}

fn pick_initial_probe_file(
    repo: &RepoSpec,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
) -> Option<(PathBuf, String)> {
    if let Some(ready_id) = &repo.ready_probe
        && let Some(p) = repo.probes.get(ready_id)
        && let Some(text) = file_cache.get(&p.file)
    {
        return Some((repo_dir.join(&p.file), text.clone()));
    }
    if let Some(first_clean) = repo.clean_files.first()
        && let Some(text) = file_cache.get(first_clean)
    {
        return Some((repo_dir.join(first_clean), text.clone()));
    }
    file_cache
        .iter()
        .next()
        .map(|(rel, text)| (repo_dir.join(rel), text.clone()))
}

fn measure_first_response(
    client: &mut LspClient,
    caps: &ServerCaps,
    initial_probe: Option<&(PathBuf, String)>,
    spawn_instant: Instant,
    timeout: Duration,
) -> Option<f64> {
    let (path, text) = initial_probe?;
    let uri = client.ensure_open(path, text).ok()?;
    if caps.document_symbol {
        let resp = client.request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": uri } }),
            timeout,
        );
        if let Ok(val) = resp
            && !is_empty_result(&val)
        {
            return Some(spawn_instant.elapsed().as_secs_f64() * 1000.0);
        }
    }
    if caps.hover {
        let resp = client.request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": 0, "character": 0 }
            }),
            timeout,
        );
        if resp.is_ok() {
            return Some(spawn_instant.elapsed().as_secs_f64() * 1000.0);
        }
    }
    Some(spawn_instant.elapsed().as_secs_f64() * 1000.0)
}

#[expect(
    clippy::too_many_arguments,
    reason = "readiness polling coordinates LSP client, repo metadata, and probe timeouts"
)]
fn wait_until_ready(
    client: &mut LspClient,
    caps: &ServerCaps,
    repo: &RepoSpec,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
    spawn_instant: Instant,
    ready_timeout: Duration,
    request_timeout: Duration,
) -> Option<f64> {
    client.wait_for_progress_settle(ready_timeout);
    let deadline = spawn_instant + ready_timeout;

    let primary_id = repo.ready_probe.as_deref().unwrap_or("hover_workspace");
    let mut candidate_ids: Vec<&str> = vec![primary_id];
    for fallback in ["def_workspace", "hover_workspace", "hover_jdk"] {
        if !candidate_ids.contains(&fallback) {
            candidate_ids.push(fallback);
        }
    }

    let mut open_uris = BTreeMap::new();
    let mut candidates = Vec::new();
    for id in candidate_ids {
        if !op_supported_by_caps(id, caps) {
            continue;
        }
        let Some(spec) = repo.probes.get(id) else {
            continue;
        };
        let Some(text) = file_cache.get(&spec.file) else {
            continue;
        };
        let full = repo_dir.join(&spec.file);
        if let Ok(uri) = client.ensure_open(&full, text) {
            open_uris.insert(spec.file.clone(), uri);
            candidates.push(PlannedOp {
                id: id.to_string(),
                supported: true,
                kind: OpKind::Probe(spec.clone()),
            });
        }
    }

    if candidates.is_empty() {
        return Some(spawn_instant.elapsed().as_secs_f64() * 1000.0);
    }

    const SETTLED_MISS_GRACE: Duration = Duration::from_secs(10);
    let mut settled_since: Option<Instant> = None;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }

        let mut all_non_error = true;
        for planned in &candidates {
            let cur = Instant::now();
            if cur >= deadline {
                return None;
            }
            let remaining = deadline.saturating_duration_since(cur).min(request_timeout);
            let outcome =
                execute_op(client, caps, repo_dir, file_cache, &open_uris, planned, remaining);
            if !outcome.error && outcome.hit {
                return Some(spawn_instant.elapsed().as_secs_f64() * 1000.0);
            }
            if outcome.error {
                all_non_error = false;
            }
        }

        if all_non_error && !client.has_active_progress() {
            let started = *settled_since.get_or_insert_with(Instant::now);
            if started.elapsed() >= SETTLED_MISS_GRACE {
                return None;
            }
        } else {
            settled_since = None;
        }

        if Instant::now() + Duration::from_millis(100) >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn count_clean_file_errors(
    client: &LspClient,
    repo: &RepoSpec,
    open_uris: &BTreeMap<String, String>,
) -> usize {
    let mut total = 0usize;
    for rel in &repo.clean_files {
        if let Some(uri) = open_uris.get(rel)
            && let Some(count) = client.diagnostics_error_count(uri)
        {
            total = total.saturating_add(count);
        }
    }
    total
}
