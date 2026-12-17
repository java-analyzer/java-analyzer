use std::{collections::BTreeMap, path::Path};

use ide::{ModuleDependency, RootScope, normalize_rel_path, parse_javac_options};

use super::{
    DetectedVersionSpec, ManifestMetadata,
    bazel::{extract_balanced_paren, split_top_level_commas},
    scala_lex::{
        collect_scala_val_strings, expand_scala_vars, extract_scala_strings, strip_scala_comments,
    },
};

pub(super) fn introspect_sbt_build(
    content: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let stripped = strip_scala_comments(content);
    let vars = collect_scala_val_strings(&stripped);

    // Map sbt `lazy val <name> = (project in file("<dir>"))` -> normalized dir
    let project_dirs = collect_sbt_project_dirs(&stripped);

    // Process top-level settings (for ".") as well as per-project `.settings(...)` and `.dependsOn(...)`
    parse_sbt_project_blocks(&stripped, &project_dirs, &vars, path, version_specs, meta);
    parse_sbt_settings_slice(&stripped, ".", &vars, path, version_specs, meta);
}

fn collect_sbt_project_dirs(stripped: &str) -> BTreeMap<String, String> {
    let mut dirs = BTreeMap::new();
    for line in stripped.lines() {
        let trimmed = line.trim();
        let after_val = trimmed
            .strip_prefix("lazy val ")
            .or_else(|| trimmed.strip_prefix("val "));
        let Some(rest) = after_val else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let name = lhs.split(':').next().unwrap_or(lhs).trim();
        if name.is_empty() {
            continue;
        }
        if let Some(idx) = rhs.find("file(")
            && let Some((body, _)) = extract_balanced_paren(rhs, idx + 4)
            && let Some(dir_str) = extract_scala_strings(&body).into_iter().next()
        {
            let norm = if dir_str.trim().is_empty() {
                ".".to_string()
            } else {
                normalize_rel_path(&dir_str)
            };
            dirs.insert(name.to_string(), norm);
        }
    }
    dirs
}

fn parse_sbt_project_blocks(
    stripped: &str,
    project_dirs: &BTreeMap<String, String>,
    vars: &BTreeMap<String, String>,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    for (proj_name, mod_dir) in project_dirs {
        let needle_lazy = format!("lazy val {proj_name}");
        let needle_val = format!("val {proj_name}");
        let start_idx = stripped
            .find(&needle_lazy)
            .or_else(|| stripped.find(&needle_val));
        let Some(start) = start_idx else {
            continue;
        };
        let block = extract_sbt_statement_tail(&stripped[start..]);

        let mut scan_pos = 0usize;
        while let Some(rel_idx) = block[scan_pos..].find(".settings(") {
            let open_paren = scan_pos + rel_idx + ".settings".len();
            if let Some((settings_body, end_idx)) = extract_balanced_paren(&block, open_paren) {
                parse_sbt_settings_slice(
                    &settings_body,
                    mod_dir,
                    vars,
                    path,
                    version_specs,
                    meta,
                );
                scan_pos = end_idx;
            } else {
                break;
            }
        }

        let mut dep_pos = 0usize;
        while let Some(rel_idx) = block[dep_pos..].find(".dependsOn(") {
            let open_paren = dep_pos + rel_idx + ".dependsOn".len();
            if let Some((deps_body, end_idx)) = extract_balanced_paren(&block, open_paren) {
                for item in split_top_level_commas(&deps_body) {
                    let (target_name, scope) = parse_sbt_depends_on_item(&item);
                    if let Some(target_dir) = project_dirs.get(target_name)
                        && target_dir != mod_dir
                    {
                        meta.add_workspace_dep(mod_dir, target_dir.clone(), scope, false);
                    }
                }
                dep_pos = end_idx;
            } else {
                break;
            }
        }
    }
}

fn parse_sbt_depends_on_item(item: &str) -> (&str, RootScope) {
    let mut parts = item.split('%');
    let name = parts.next().unwrap_or("").trim();
    let scope_part = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let scope = if scope_part.contains("test") || scope_part.contains("it") {
        RootScope::Test
    } else {
        RootScope::Main
    };
    (name, scope)
}

fn parse_sbt_settings_slice(
    src: &str,
    mod_dir: &str,
    vars: &BTreeMap<String, String>,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    // Avoid re-parsing `.settings(...)` inside `lazy val foo = (project in file(...)).settings(...)`
    // when scanning top-level `"."`.
    let sanitized = if mod_dir == "." {
        strip_project_settings_blocks(src)
    } else {
        src.to_string()
    };

    for key in ["javacOptions", "libraryDependencies"] {
        let mut idx = 0usize;
        while let Some(rel_pos) = sanitized[idx..].find(key) {
            let key_pos = idx + rel_pos;
            let prev_char = key_pos
                .checked_sub(1)
                .and_then(|p| sanitized.as_bytes().get(p).copied());
            let next_char = sanitized.as_bytes().get(key_pos + key.len()).copied();
            let word_ok = prev_char.is_none_or(|c| !c.is_ascii_alphanumeric() && c != b'_')
                && next_char.is_none_or(|c| !c.is_ascii_alphanumeric() && c != b'_');
            if !word_ok {
                idx = key_pos + key.len();
                continue;
            }

            // Inspect prefix on the same line (e.g. `Test / libraryDependencies`)
            let line_start = sanitized[..key_pos]
                .rfind(['\n', ';', ','])
                .map_or(0, |p| p + 1);
            let prefix = sanitized.get(line_start..key_pos).unwrap_or("").trim();

            let after_key = sanitized.get(key_pos + key.len()..).unwrap_or("");
            let Some((op_offset, op_len, config_suffix)) = find_sbt_assignment_op(after_key) else {
                idx = key_pos + key.len();
                continue;
            };

            let rhs_start = key_pos + key.len() + op_offset + op_len;
            let rhs = extract_sbt_statement_tail(sanitized.get(rhs_start..).unwrap_or(""));
            let default_scope = classify_sbt_config_prefix(prefix, config_suffix);

            match key {
                "javacOptions" => {
                    let opts: Vec<String> = extract_scala_strings(&rhs)
                        .into_iter()
                        .map(|s| expand_scala_vars(&s, vars))
                        .collect();
                    let (rel, prev) = parse_javac_options(&opts);
                    if prev {
                        meta.preview = true;
                    }
                    if let Some(release) = rel {
                        if default_scope == Some(RootScope::Test) {
                            if meta.maven_test_release.is_none() {
                                meta.maven_test_release = Some(release);
                            }
                        } else {
                            version_specs.push(DetectedVersionSpec {
                                source: "build.sbt".to_string(),
                                path: path.to_path_buf(),
                                release,
                                preview: prev,
                            });
                        }
                    }
                }
                "libraryDependencies" => {
                    if let Some(base_scope) = default_scope {
                        for dep in parse_sbt_library_deps(&rhs, base_scope, vars) {
                            meta.add_dependency(mod_dir, dep);
                        }
                    }
                }
                _ => {}
            }

            idx = rhs_start + rhs.len();
        }
    }
}

fn strip_project_settings_blocks(src: &str) -> String {
    let mut out = src.to_string();
    while let Some(pos) = out.find(".settings(") {
        let open = pos + ".settings".len();
        if let Some((_, end_idx)) = extract_balanced_paren(&out, open) {
            let len = end_idx.saturating_sub(pos);
            out.replace_range(pos..end_idx, &" ".repeat(len));
        } else {
            break;
        }
    }
    out
}

fn find_sbt_assignment_op(after_key: &str) -> Option<(usize, usize, &str)> {
    // Allow optional `in Test` / `in Compile` before `++=` / `+=` / `:=`.
    let limit = after_key.find('\n').unwrap_or(after_key.len());
    let line = after_key.get(..limit)?;
    for op in ["++=", "+=", ":="] {
        if let Some(op_idx) = line.find(op) {
            let config_suffix = line.get(..op_idx).unwrap_or("").trim();
            return Some((op_idx, op.len(), config_suffix));
        }
    }
    None
}

fn extract_sbt_statement_tail(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut depth = 0isize;
    let mut in_quote = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_quote = true,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return src.get(..i).unwrap_or(src).to_string();
                }
            }
            b';' | b',' if depth == 0 => {
                return src.get(..i).unwrap_or(src).to_string();
            }
            b'\n' if depth == 0 => {
                let next_trimmed = src.get(i + 1..).unwrap_or("").trim_start();
                if !(next_trimmed.starts_with('.')
                    || next_trimmed.starts_with('%')
                    || next_trimmed.starts_with("in "))
                {
                    return src.get(..i).unwrap_or(src).to_string();
                }
            }
            _ => {}
        }
        i += 1;
    }

    src.to_string()
}

fn classify_sbt_config_prefix(prefix: &str, suffix: &str) -> Option<RootScope> {
    let combined = format!("{prefix} {suffix}").to_ascii_lowercase();
    if combined.contains("runtime") && !combined.contains("test") && !combined.contains("compile") {
        return None;
    }
    if combined.contains("test") || combined.contains("integrationtest") || combined.contains("it")
    {
        return Some(RootScope::Test);
    }
    Some(RootScope::Main)
}

fn parse_sbt_library_deps(
    rhs: &str,
    base_scope: RootScope,
    vars: &BTreeMap<String, String>,
) -> Vec<ModuleDependency> {
    let trimmed = rhs.trim();
    let mut items = Vec::new();

    for seq_prefix in ["Seq(", "List(", "Vector(", "Set("] {
        if let Some(after) = trimmed.strip_prefix(seq_prefix)
            && let Some((body, _)) = extract_balanced_paren(
                trimmed,
                seq_prefix.len().saturating_sub(1),
            )
        {
            let _ = after;
            items = split_top_level_commas(&body);
            break;
        }
    }
    if items.is_empty() {
        items.push(trimmed.to_string());
    }

    let mut deps = Vec::new();
    for item in items {
        if let Some(dep) = parse_sbt_single_dep(&item, base_scope, vars) {
            deps.push(dep);
        }
    }
    deps
}

fn parse_sbt_single_dep(
    raw_expr: &str,
    base_scope: RootScope,
    vars: &BTreeMap<String, String>,
) -> Option<ModuleDependency> {
    // Strip trailing `.exclude(...)` / `.excludeAll(...)` / `.intransitive()` outside outer parens.
    let core_expr = strip_sbt_method_chains(raw_expr.trim());
    let unwrapped = unwrap_outer_parens(core_expr);

    // Extract optional `classifier "..."` suffix before `%` splitting.
    let (without_classifier, classifier) = extract_sbt_classifier(unwrapped, vars);

    let segments = split_sbt_percent_segments(without_classifier);
    if segments.len() < 3 {
        return None;
    }

    let group = resolve_sbt_token(segments.first()?, vars)?;
    let artifact = resolve_sbt_token(segments.get(1)?, vars)?;
    let version = resolve_sbt_token(segments.get(2)?, vars).unwrap_or_else(|| "*".to_string());

    let scope = if let Some(scope_tok) = segments.get(3) {
        classify_sbt_dep_scope(scope_tok)?
    } else {
        base_scope
    };

    Some(ModuleDependency::Maven {
        group,
        artifact,
        version,
        classifier,
        scope,
    })
}

fn strip_sbt_method_chains(expr: &str) -> &str {
    let bytes = expr.as_bytes();
    let mut depth = 0usize;
    let mut in_quote = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_quote = true,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'.' if depth == 0 => return expr.get(..i).unwrap_or(expr).trim(),
            _ => {}
        }
        i += 1;
    }
    expr
}

fn unwrap_outer_parens(expr: &str) -> &str {
    let mut s = expr.trim();
    while s.starts_with('(') && s.ends_with(')') {
        if let Some((inner, end_idx)) = extract_balanced_paren(s, 0)
            && end_idx == s.len()
        {
            let _ = inner;
            s = s.get(1..s.len() - 1).unwrap_or(s).trim();
        } else {
            break;
        }
    }
    s
}

fn extract_sbt_classifier<'a>(expr: &'a str, vars: &BTreeMap<String, String>) -> (&'a str, Option<String>) {
    if let Some(pos) = expr.find(" classifier ") {
        let head = expr.get(..pos).unwrap_or(expr).trim();
        let tail = expr.get(pos + " classifier ".len()..).unwrap_or("").trim();
        let cls = resolve_sbt_token(tail, vars);
        return (head, cls);
    }
    (expr, None)
}

fn split_sbt_percent_segments(expr: &str) -> Vec<&str> {
    let mut segs = Vec::new();
    let bytes = expr.as_bytes();
    let mut start = 0usize;
    let mut in_quote = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if b == b'%' {
            if let Some(seg) = expr.get(start..i) {
                segs.push(seg.trim());
            }
            while i < bytes.len() && bytes[i] == b'%' {
                i += 1;
            }
            start = i;
            continue;
        }
        i += 1;
    }
    if let Some(tail) = expr.get(start..) {
        let t = tail.trim();
        if !t.is_empty() {
            segs.push(t);
        }
    }
    segs
}

fn resolve_sbt_token(token: &str, vars: &BTreeMap<String, String>) -> Option<String> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(lit) = extract_scala_strings(t).into_iter().next() {
        let expanded = expand_scala_vars(&lit, vars);
        return (!expanded.is_empty()).then_some(expanded);
    }
    vars.get(t).cloned()
}

fn classify_sbt_dep_scope(raw_scope: &str) -> Option<RootScope> {
    let cleaned = raw_scope
        .trim()
        .trim_matches('"')
        .to_ascii_lowercase();
    let parts: Vec<&str> = cleaned.split([',', ';']).map(str::trim).collect();
    if parts
        .iter()
        .any(|p| matches!(*p, "compile" | "provided" | "optional" | "default"))
    {
        return Some(RootScope::Main);
    }
    if parts
        .iter()
        .any(|p| *p == "test" || *p == "it" || *p == "integrationtest" || p.starts_with("test->"))
    {
        return Some(RootScope::Test);
    }
    if parts.iter().any(|p| *p == "runtime" || p.starts_with("runtime->")) {
        return None;
    }
    Some(RootScope::Main)
}
