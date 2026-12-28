//! Post-release documentation version-link promotion and Rule 10 verification
//! (`cargo xtask release-doc-links`).
//!
//! Enforces `AGENTS.md` Rule 10 across `docs/ROADMAP.md`, `docs/comparison.md`, and any other
//! `docs/**/*.md` files carrying EOF `[vX.Y.Z]: .../releases/tag/nightly` definitions, while
//! leaving fenced code and `mermaid` blocks untouched.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::release_prep::{validate_semver, workspace_root};

const DEFAULT_REPO_URL: &str = "https://github.com/java-analyzer/java-analyzer";

#[derive(Debug, Clone, Default, PartialEq, Eq, usage::Args)]
#[usage(crate = usage)]
pub struct ReleaseDocLinksArgs {
    /// Published stable release tag (`vX.Y.Z` or `X.Y.Z`)
    #[usage(long, value_name = "TAG")]
    pub tag: Option<String>,
    /// Optional published GitHub Release title/name
    #[usage(long, value_name = "TITLE")]
    pub release_name: Option<String>,
    /// Verify documentation version-link invariants without modifying files
    #[usage(long)]
    pub check: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLinksReport {
    pub updated_files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MilestoneState {
    Released,
    InProgress,
    Planned,
}

#[derive(Debug, Default)]
struct FenceState {
    marker: Option<(char, usize, bool)>,
}

impl FenceState {
    fn step(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start();
        if let Some((ch, min_len, _is_mermaid)) = self.marker {
            let count = trimmed.chars().take_while(|&c| c == ch).count();
            if count >= min_len && trimmed[count..].trim().is_empty() {
                self.marker = None;
                return true;
            }
            return false;
        }
        let mut chars = trimmed.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if first != '`' && first != '~' {
            return false;
        }
        let count = 1 + chars.take_while(|&c| c == first).count();
        if count >= 3 {
            let info = trimmed[count..].trim();
            let lang = info.split_whitespace().next().unwrap_or("");
            self.marker = Some((first, count, lang.eq_ignore_ascii_case("mermaid")));
            return true;
        }
        false
    }

    fn in_fence(&self) -> bool {
        self.marker.is_some()
    }

    fn in_mermaid(&self) -> bool {
        matches!(self.marker, Some((_, _, true)))
    }
}

pub fn run(args: &ReleaseDocLinksArgs) -> i32 {
    let root = match workspace_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    match run_in(&root, args) {
        Ok(report) => {
            if args.check {
                println!("release-doc-links: all documentation version links satisfy Rule 10");
            } else {
                println!(
                    "release-doc-links: updated {} file(s)",
                    report.updated_files.len()
                );
            }
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

pub fn run_in(root: &Path, args: &ReleaseDocLinksArgs) -> Result<DocLinksReport, String> {
    let repo_url = read_repo_url(root);
    let roadmap_path = root.join("docs/ROADMAP.md");
    let comparison_path = root.join("docs/comparison.md");

    if args.check {
        check_invariants(root, &roadmap_path, &comparison_path, &repo_url)?;
        return Ok(DocLinksReport {
            updated_files: Vec::new(),
        });
    }

    let raw_tag = args
        .tag
        .as_deref()
        .ok_or_else(|| "missing --tag <vX.Y.Z> (or pass --check to verify)".to_string())?;
    let (ver, v_tag, short_tag) = validate_stable_release_tag(raw_tag)?;
    let promoted_def = format_promoted_def(&ver, &v_tag, &repo_url, args.release_name.as_deref());

    let roadmap_text = read_file(&roadmap_path)?;
    let comparison_text = read_file(&comparison_path)?;

    let (next_roadmap, next_v_tag) =
        update_roadmap(&roadmap_text, &v_tag, &promoted_def, &repo_url)?;
    let next_comparison = update_comparison(
        &comparison_text,
        &v_tag,
        &short_tag,
        &promoted_def,
        next_v_tag.as_deref(),
        &repo_url,
    );

    let mut updated_files = Vec::new();
    if next_roadmap != roadmap_text {
        write_file(&roadmap_path, &next_roadmap)?;
        updated_files.push(roadmap_path);
    }
    if next_comparison != comparison_text {
        write_file(&comparison_path, &next_comparison)?;
        updated_files.push(comparison_path);
    }

    let docs_dir = root.join("docs");
    let mut other_md_files = Vec::new();
    collect_markdown_files(&docs_dir, &mut other_md_files);
    other_md_files.sort();

    for path in other_md_files {
        if path == root.join("docs/ROADMAP.md") || path == root.join("docs/comparison.md") {
            continue;
        }
        let text = read_file(&path)?;
        let updated = update_other_doc_eof_def(&text, &v_tag, &promoted_def, &repo_url);
        if updated != text {
            write_file(&path, &updated)?;
            updated_files.push(path);
        }
    }

    Ok(DocLinksReport { updated_files })
}

fn read_repo_url(root: &Path) -> String {
    let cargo_path = root.join("Cargo.toml");
    let Ok(text) = fs::read_to_string(cargo_path) else {
        return DEFAULT_REPO_URL.to_string();
    };
    let Ok(val) = toml::from_str::<toml::Value>(&text) else {
        return DEFAULT_REPO_URL.to_string();
    };
    val.get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("repository"))
        .and_then(toml::Value::as_str)
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_REPO_URL.to_string())
}

fn validate_stable_release_tag(raw: &str) -> Result<(String, String, String), String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("nightly") {
        return Err(
            "pre-release tags (-rc.N / nightly) do not promote documentation release links"
                .to_string(),
        );
    }
    let core = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if core.contains('-') {
        return Err(format!(
            "invalid tag '{raw}': pre-release tags (-rc.N / nightly) do not promote documentation release links"
        ));
    }
    validate_semver(core)?;
    let v_tag = format!("v{core}");
    let short_tag = short_version_label(&v_tag);
    Ok((core.to_string(), v_tag, short_tag))
}

fn short_version_label(v_tag: &str) -> String {
    let core = v_tag.strip_prefix('v').unwrap_or(v_tag);
    let mut parts = core.split('.');
    let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) else {
        return v_tag.to_string();
    };
    if patch == "0" {
        format!("v{major}.{minor}")
    } else {
        v_tag.to_string()
    }
}

fn format_promoted_def(
    ver: &str,
    v_tag: &str,
    repo_url: &str,
    release_name: Option<&str>,
) -> String {
    let base = format!("[{v_tag}]: {repo_url}/releases/tag/{v_tag}");
    let Some(name) = release_name else {
        return base;
    };
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed == ver || collapsed == v_tag {
        return base;
    }
    let escaped = collapsed.replace('\\', "\\\\").replace('"', "\\\"");
    format!("{base} \"{escaped}\"")
}

fn update_roadmap(
    text: &str,
    v_tag: &str,
    promoted_def: &str,
    repo_url: &str,
) -> Result<(String, Option<String>), String> {
    let mut lines = split_lines_preserve_endings(text);
    let milestones = parse_roadmap_milestones(&lines);

    let target_pos = milestones
        .iter()
        .position(|(_, tag, _)| tag == v_tag)
        .ok_or_else(|| format!("docs/ROADMAP.md: milestone row for `{v_tag}` not found"))?;
    let target_line_idx = milestones
        .get(target_pos)
        .map(|(idx, _, _)| *idx)
        .ok_or_else(|| format!("docs/ROADMAP.md: milestone row for `{v_tag}` not found"))?;

    let next_entry = milestones
        .get(target_pos + 1..)
        .into_iter()
        .flatten()
        .find(|(_, _, state)| *state != MilestoneState::Released)
        .cloned();
    let next_v_tag = next_entry.as_ref().map(|(_, tag, _)| tag.clone());

    if let Some((line, _)) = lines.get_mut(target_line_idx)
        && let Some(updated) = rewrite_table_row(line, &format!("**[`{v_tag}`][{v_tag}]**"), &format!("[Released][{v_tag}]"))
    {
        *line = updated;
    }

    if let Some((next_idx, ref next_tag, _)) = next_entry
        && let Some((line, _)) = lines.get_mut(next_idx)
    {
        let new_status = rewrite_next_milestone_status(line);
        if let Some(updated) =
            rewrite_table_row(line, &format!("**[`{next_tag}`][{next_tag}]**"), &new_status)
        {
            *line = updated;
        }
    }

    let next_short = next_v_tag.as_deref().map(short_version_label);
    let mut fence = FenceState::default();
    for (line, _) in &mut lines {
        if fence.step(line) || fence.in_fence() {
            continue;
        }
        if is_eof_ref_def(line) {
            continue;
        }
        if let Some(ref next_tag) = next_v_tag {
            *line = link_unlinked_backticked(line, &format!("[{next_tag}]"), next_tag);
            *line = link_unlinked_backticked(line, next_tag, next_tag);
            if let Some(ref ns) = next_short
                && ns != next_tag
            {
                *line = link_unlinked_backticked(line, ns, next_tag);
            }
        }
    }

    update_eof_defs(&mut lines, v_tag, promoted_def, next_v_tag.as_deref(), repo_url);
    Ok((join_lines(lines), next_v_tag))
}

fn update_comparison(
    text: &str,
    v_tag: &str,
    short_tag: &str,
    promoted_def: &str,
    next_v_tag: Option<&str>,
    repo_url: &str,
) -> String {
    let mut lines = split_lines_preserve_endings(text);
    let next_short = next_v_tag.map(short_version_label);
    let short_nightly = format!("[`{short_tag}`][{v_tag}] nightly");
    let full_nightly = format!("[`{v_tag}`][{v_tag}] nightly");
    let short_released = format!("[`{short_tag}`][{v_tag}]");
    let full_released = format!("[`{v_tag}`][{v_tag}]");

    let mut fence = FenceState::default();
    for (line, _) in &mut lines {
        if fence.step(line) || fence.in_fence() {
            continue;
        }
        if is_eof_ref_def(line) {
            continue;
        }

        let trimmed = line.trim_start();
        if trimmed.starts_with("> - **Yes ([`v")
            && trimmed.contains("Shipped in a tagged GitHub Release")
        {
            *line = format!(
                "> - **Yes ([`{short_tag}`][{v_tag}])** — Shipped in a tagged GitHub Release (e.g. [`{v_tag}`][{v_tag}])."
            );
            continue;
        }
        if trimmed.starts_with("> - **Yes (") && trimmed.contains("Landed and verified on `main`") {
            *line = match (next_v_tag, next_short.as_deref()) {
                (Some(nv), Some(ns)) => format!(
                    "> - **Yes ([`{ns}`][{nv}] nightly)** — Landed and verified on `main` for the active milestone ([`{nv}`][{nv}]), available today in the rolling [`nightly`][nightly] build."
                ),
                _ => "> - **Yes ([nightly])** — Landed and verified on `main`, available today in the rolling [`nightly`][nightly] build.".to_string(),
            };
            continue;
        }

        *line = line
            .replace(&short_nightly, &short_released)
            .replace(&full_nightly, &full_released);

        if let Some(nv) = next_v_tag {
            *line = link_unlinked_backticked(line, nv, nv);
            if let Some(ns) = next_short.as_deref()
                && ns != nv
            {
                *line = link_unlinked_backticked(line, ns, nv);
            }
        }
    }

    update_eof_defs(&mut lines, v_tag, promoted_def, next_v_tag, repo_url);
    join_lines(lines)
}

fn update_other_doc_eof_def(text: &str, v_tag: &str, promoted_def: &str, repo_url: &str) -> String {
    let mut lines = split_lines_preserve_endings(text);
    let prefix = format!("[{v_tag}]:");
    let nightly_url = format!("{repo_url}/releases/tag/nightly");
    let release_url = format!("{repo_url}/releases/tag/{v_tag}");
    let mut fence = FenceState::default();

    for (line, _) in &mut lines {
        if fence.step(line) || fence.in_fence() {
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let url = rest.split_whitespace().next().unwrap_or("");
            if url == nightly_url || url == release_url {
                *line = promoted_def.to_string();
            }
        }
    }
    join_lines(lines)
}

fn update_eof_defs(
    lines: &mut Vec<(String, String)>,
    v_tag: &str,
    promoted_def: &str,
    next_v_tag: Option<&str>,
    repo_url: &str,
) {
    let def_prefix = format!("[{v_tag}]:");
    let next_prefix = next_v_tag.map(|nv| format!("[{nv}]:"));
    let nightly_prefix = "[nightly]:";

    let mut fence = FenceState::default();
    let mut found_v = false;
    let mut found_next = false;
    let mut nightly_idx = None;
    let mut promoted_idx = None;

    for (idx, (line, _)) in lines.iter_mut().enumerate() {
        if fence.step(line) || fence.in_fence() {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with(&def_prefix) {
            *line = promoted_def.to_string();
            found_v = true;
            promoted_idx = Some(idx);
        } else if let Some(ref np) = next_prefix
            && trimmed.starts_with(np)
        {
            found_next = true;
        } else if trimmed.starts_with(nightly_prefix) {
            nightly_idx = Some(idx);
        }
    }

    if !found_v {
        if let Some(idx) = nightly_idx {
            lines.insert(idx, (promoted_def.to_string(), "\n".to_string()));
            promoted_idx = Some(idx);
            nightly_idx = Some(idx + 1);
        } else {
            ensure_trailing_newline(lines);
            lines.push((promoted_def.to_string(), "\n".to_string()));
            promoted_idx = Some(lines.len().saturating_sub(1));
        }
    }

    if let Some(nv) = next_v_tag
        && !found_next
    {
        let next_def = format!("[{nv}]: {repo_url}/releases/tag/nightly");
        let insert_at = nightly_idx
            .or_else(|| promoted_idx.map(|i| i + 1))
            .unwrap_or(lines.len());
        if insert_at == lines.len() {
            ensure_trailing_newline(lines);
        }
        lines.insert(insert_at, (next_def, "\n".to_string()));
    }
}

fn ensure_trailing_newline(lines: &mut [(String, String)]) {
    if let Some((_, ending)) = lines.last_mut()
        && ending.is_empty()
    {
        *ending = "\n".to_string();
    }
}

fn parse_roadmap_milestones(lines: &[(String, String)]) -> Vec<(usize, String, MilestoneState)> {
    let mut fence = FenceState::default();
    let mut out = Vec::new();
    for (idx, (line, _)) in lines.iter().enumerate() {
        if fence.step(line) || fence.in_fence() {
            continue;
        }
        let Some(cells) = parse_table_cells(line) else {
            continue;
        };
        let (Some(first_cell), Some(status_cell)) = (cells.first(), cells.get(3)) else {
            continue;
        };
        let Some(v_tag) = extract_semver_tag(first_cell) else {
            continue;
        };
        let status = status_cell.trim();
        let state = if status.contains("[Released]") {
            MilestoneState::Released
        } else if status.contains("In Progress") {
            MilestoneState::InProgress
        } else {
            MilestoneState::Planned
        };
        out.push((idx, v_tag, state));
    }
    out
}

fn parse_table_cells(line: &str) -> Option<Vec<&str>> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|')?.strip_suffix('|')?;
    Some(inner.split('|').collect())
}

fn rewrite_table_row(line: &str, new_col0: &str, new_col3: &str) -> Option<String> {
    let cells = parse_table_cells(line)?;
    let (Some(col1), Some(col2)) = (cells.get(1), cells.get(2)) else {
        return None;
    };
    Some(format!(
        "| {new_col0} | {} | {} | {new_col3} |",
        col1.trim(),
        col2.trim()
    ))
}

fn rewrite_next_milestone_status(line: &str) -> String {
    let Some(cells) = parse_table_cells(line) else {
        return "In Progress ([nightly])".to_string();
    };
    let status = cells.get(3).map_or("", |s| s.trim());
    if status.is_empty() || status.eq_ignore_ascii_case("Planned") {
        "In Progress ([nightly])".to_string()
    } else if status.starts_with("In Progress") {
        status.to_string()
    } else {
        format!("In Progress ([nightly]) · {status}")
    }
}

fn extract_semver_tag(cell: &str) -> Option<String> {
    let bytes = cell.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'v' {
            continue;
        }
        if i > 0 && bytes.get(i - 1).is_some_and(u8::is_ascii_alphanumeric) {
            continue;
        }
        let rest = &cell[i + 1..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let candidate = &rest[..end];
        if validate_semver(candidate).is_ok() {
            return Some(format!("v{candidate}"));
        }
    }
    None
}

fn link_unlinked_backticked(line: &str, token: &str, target_def: &str) -> String {
    let needle = format!("`{token}`");
    let replacement = format!("[`{token}`][{target_def}]");
    let mut out = String::with_capacity(line.len());
    let mut rest = line;

    while let Some(pos) = rest.find(&needle) {
        let before = &rest[..pos];
        let after = &rest[pos + needle.len()..];
        let already_linked = before.ends_with('[') && after.starts_with("][");
        out.push_str(before);
        if already_linked {
            out.push_str(&needle);
        } else {
            out.push_str(&replacement);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn is_eof_ref_def(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("[v") && trimmed.contains("]: ")
        || trimmed.starts_with("[nightly]: ")
}

fn check_invariants(
    root: &Path,
    roadmap_path: &Path,
    comparison_path: &Path,
    repo_url: &str,
) -> Result<(), String> {
    let roadmap_text = read_file(roadmap_path)?;
    let roadmap_lines = split_lines_preserve_endings(&roadmap_text);
    let milestones = parse_roadmap_milestones(&roadmap_lines);

    let mut released = BTreeSet::new();
    let mut in_progress = BTreeSet::new();
    let mut planned = BTreeSet::new();
    for (_, tag, state) in &milestones {
        match state {
            MilestoneState::Released => {
                released.insert(tag.clone());
            }
            MilestoneState::InProgress => {
                in_progress.insert(tag.clone());
            }
            MilestoneState::Planned => {
                planned.insert(tag.clone());
            }
        }
    }

    let mut errors = Vec::new();
    for (label, path) in [
        ("docs/ROADMAP.md", roadmap_path),
        ("docs/comparison.md", comparison_path),
    ] {
        if !path.is_file() {
            continue;
        }
        let text = if path == roadmap_path {
            roadmap_text.clone()
        } else {
            read_file(path)?
        };
        check_single_doc(
            label,
            &text,
            repo_url,
            &released,
            &in_progress,
            &planned,
            &mut errors,
        );
    }

    if !root.join("docs/ROADMAP.md").is_file() {
        errors.push("missing docs/ROADMAP.md".to_string());
    }
    if !errors.is_empty() {
        return Err(format!(
            "documentation version-link check failed:\n  - {}",
            errors.join("\n  - ")
        ));
    }
    Ok(())
}

fn check_single_doc(
    label: &str,
    text: &str,
    repo_url: &str,
    released: &BTreeSet<String>,
    in_progress: &BTreeSet<String>,
    planned: &BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    let lines = split_lines_preserve_endings(text);
    let mut fence = FenceState::default();
    let mut defs: BTreeMap<String, String> = BTreeMap::new();
    let mut refs: BTreeSet<String> = BTreeSet::new();

    for (idx, (line, _)) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if fence.step(line) {
            continue;
        }
        if fence.in_mermaid() {
            if contains_version_ref_link(line) {
                errors.push(format!(
                    "{label}:{line_no}: version reference link found inside mermaid block"
                ));
            }
            continue;
        }
        if fence.in_fence() {
            continue;
        }

        if let Some((def_tag, url)) = parse_version_eof_def(line) {
            defs.insert(def_tag, url);
            continue;
        }
        for ref_tag in extract_version_ref_targets(line) {
            refs.insert(ref_tag);
        }
    }

    let nightly_url = format!("{repo_url}/releases/tag/nightly");
    let mut nightly_defs = Vec::new();

    for (tag, url) in &defs {
        if url == &nightly_url {
            nightly_defs.push(tag.clone());
        }
        if released.contains(tag) {
            let expected = format!("{repo_url}/releases/tag/{tag}");
            if url != &expected {
                errors.push(format!(
                    "{label}: released milestone `{tag}` must point to `{expected}`, found `{url}`"
                ));
            }
        }
        if planned.contains(tag) {
            errors.push(format!(
                "{label}: planned milestone `{tag}` must not define an EOF release link"
            ));
        }
    }

    for tag in &refs {
        if released.contains(tag) && !defs.contains_key(tag) {
            errors.push(format!(
                "{label}: released milestone `{tag}` is referenced without an EOF definition"
            ));
        }
        if planned.contains(tag) {
            errors.push(format!(
                "{label}: planned milestone `{tag}` must stay unlinked until active or released"
            ));
        }
    }

    if nightly_defs.len() > 1 {
        errors.push(format!(
            "{label}: multiple milestones point to nightly ({})",
            nightly_defs.join(", ")
        ));
    }
    for tag in nightly_defs {
        if !in_progress.contains(&tag) {
            errors.push(format!(
                "{label}: `{tag}` points to nightly but is not marked In Progress in docs/ROADMAP.md"
            ));
        }
    }
}

fn parse_version_eof_def(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("[v")?;
    let (tag_body, after_bracket) = rest.split_once("]:")?;
    if validate_semver(tag_body).is_err() {
        return None;
    }
    let url = after_bracket.split_whitespace().next()?.to_string();
    Some((format!("v{tag_body}"), url))
}

fn extract_version_ref_targets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(pos) = rest.find("][v") {
        let after = &rest[pos + 2..];
        let Some(end) = after.find(']') else {
            break;
        };
        let candidate = &after[..end];
        if let Some(core) = candidate.strip_prefix('v')
            && validate_semver(core).is_ok()
        {
            out.push(candidate.to_string());
        }
        rest = &after[end + 1..];
    }
    out
}

fn contains_version_ref_link(line: &str) -> bool {
    !extract_version_ref_targets(line).is_empty()
}

fn collect_markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_markdown_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

fn split_lines_preserve_endings(text: &str) -> Vec<(String, String)> {
    text.split_inclusive('\n')
        .map(|seg| {
            if let Some(stripped) = seg.strip_suffix("\r\n") {
                (stripped.to_string(), "\r\n".to_string())
            } else if let Some(stripped) = seg.strip_suffix('\n') {
                (stripped.to_string(), "\n".to_string())
            } else {
                (seg.to_string(), String::new())
            }
        })
        .collect()
}

fn join_lines(lines: Vec<(String, String)>) -> String {
    let mut out = String::new();
    for (line, ending) in lines {
        out.push_str(&line);
        out.push_str(&ending);
    }
    out
}

fn read_file(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
}
