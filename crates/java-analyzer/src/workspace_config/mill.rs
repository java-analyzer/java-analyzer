use std::{collections::BTreeMap, path::Path};

use ide::{RootScope, normalize_rel_path, parse_javac_options};

use super::{
    DetectedVersionSpec, ManifestMetadata,
    scala_lex::{
        collect_scala_val_strings, expand_scala_vars, extract_prefixed_scala_strings,
        extract_scala_strings, parse_colon_maven_coord, strip_scala_comments,
    },
};

#[derive(Debug, Clone)]
struct MillScope {
    brace_depth: usize,
    mod_dir: String,
    is_test: bool,
}

pub(super) fn introspect_mill_build(
    workspace_dir: &Path,
    content: &str,
    source_name: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let stripped = strip_scala_comments(content);
    let vars = collect_scala_val_strings(&stripped);
    let lines: Vec<&str> = stripped.lines().collect();

    let mut scope_stack: Vec<MillScope> = Vec::new();
    let mut declared_modules: Vec<String> = Vec::new();
    let mut brace_depth: usize = 0;
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        // Detect `object <name> extends ... {`
        if let Some((obj_name, is_root, is_test, is_trait)) = parse_mill_object_header(trimmed) {
            let parent_mod = scope_stack
                .last()
                .map(|s| s.mod_dir.as_str())
                .unwrap_or(".");
            let parent_test = scope_stack.last().is_some_and(|s| s.is_test);

            let mod_dir = if is_trait {
                ".".to_string()
            } else if is_root || is_test {
                parent_mod.to_string()
            } else if parent_mod == "." {
                normalize_rel_path(&obj_name)
            } else {
                normalize_rel_path(&format!("{parent_mod}/{obj_name}"))
            };

            if !is_trait && !is_test && !declared_modules.contains(&mod_dir) {
                declared_modules.push(mod_dir.clone());
            }

            let delta_depth = count_brace_delta(trimmed);
            if trimmed.contains('{') {
                let target_depth = brace_depth + delta_depth;
                scope_stack.push(MillScope {
                    brace_depth: brace_depth + 1,
                    mod_dir,
                    is_test: parent_test || is_test,
                });
                brace_depth = target_depth;
                pop_closed_scopes(&mut scope_stack, brace_depth);
                i += 1;
                continue;
            }
        }

        let current_mod = scope_stack
            .last()
            .map(|s| s.mod_dir.as_str())
            .unwrap_or(".");
        let current_test = scope_stack.last().is_some_and(|s| s.is_test);

        if let Some((def_name, rhs_first_line)) = parse_mill_def_start(trimmed) {
            let (rhs, next_idx) = collect_mill_rhs(&lines, i, rhs_first_line);
            handle_mill_def(
                &def_name,
                &rhs,
                current_mod,
                current_test,
                &vars,
                source_name,
                path,
                version_specs,
                meta,
            );
            for line_idx in i..next_idx {
                if let Some(l) = lines.get(line_idx) {
                    let opens = count_char_outside_quotes(l, '{');
                    let closes = count_char_outside_quotes(l, '}');
                    brace_depth = brace_depth.saturating_add(opens).saturating_sub(closes);
                    pop_closed_scopes(&mut scope_stack, brace_depth);
                }
            }
            i = next_idx;
            continue;
        }

        let opens = count_char_outside_quotes(trimmed, '{');
        let closes = count_char_outside_quotes(trimmed, '}');
        brace_depth = brace_depth.saturating_add(opens).saturating_sub(closes);
        pop_closed_scopes(&mut scope_stack, brace_depth);
        i += 1;
    }

    // Attach existing conventional Mill source/resource folders to their declared modules so
    // `<mod>/test/src` stays inside `<mod>` rather than spawning a separate `<mod>/test` module.
    for mod_dir in declared_modules {
        let prefix = if mod_dir == "." {
            String::new()
        } else {
            format!("{mod_dir}/")
        };
        for (rel, scope) in [
            (format!("{prefix}src"), RootScope::Main),
            (format!("{prefix}test/src"), RootScope::Test),
        ] {
            let norm = normalize_rel_path(&rel);
            if workspace_dir.join(&norm).is_dir() {
                meta.add_source_dir(&mod_dir, norm, scope);
            }
        }
        for rel in [
            format!("{prefix}resources"),
            format!("{prefix}test/resources"),
        ] {
            let norm = normalize_rel_path(&rel);
            if workspace_dir.join(&norm).is_dir() {
                meta.add_resource_dir(&mod_dir, norm);
            }
        }
    }
}

fn pop_closed_scopes(stack: &mut Vec<MillScope>, brace_depth: usize) {
    while let Some(top) = stack.last() {
        if brace_depth < top.brace_depth {
            stack.pop();
        } else {
            break;
        }
    }
}

fn parse_mill_object_header(trimmed: &str) -> Option<(String, bool, bool, bool)> {
    let (is_trait, rest) = if let Some(r) = trimmed.strip_prefix("object ") {
        (false, r)
    } else {
        (true, trimmed.strip_prefix("trait ")?)
    };

    let name_raw = rest.split([' ', ':', '{', '(']).next()?.trim();
    let name = name_raw.trim_matches('`').to_string();
    if name.is_empty() {
        return None;
    }
    let is_root = trimmed.contains("RootModule") || (!is_trait && name == "build");
    let is_test = !is_trait
        && (name == "test"
            || trimmed.contains("JavaTests")
            || trimmed.contains("TestModule")
            || trimmed.contains("ScalaTests")
            || trimmed.contains("SbtTests")
            || trimmed.contains("Junit5")
            || trimmed.contains("TestNg")
            || trimmed.contains("Tests"));
    Some((name, is_root, is_test, is_trait))
}

fn parse_mill_def_start(trimmed: &str) -> Option<(String, &str)> {
    let rest = trimmed
        .strip_prefix("override def ")
        .or_else(|| trimmed.strip_prefix("def "))?;
    let (lhs, rhs) = rest.split_once('=')?;
    let name = lhs.split([':', '(', '[']).next()?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    Some((name, rhs.trim()))
}

fn collect_mill_rhs(lines: &[&str], start_idx: usize, first_rhs: &str) -> (String, usize) {
    let mut buf = first_rhs.to_string();
    let mut depth = paren_brace_bracket_delta(first_rhs);
    let mut idx = start_idx + 1;

    while depth > 0 && idx < lines.len() {
        let next = lines[idx];
        buf.push('\n');
        buf.push_str(next);
        depth += paren_brace_bracket_delta(next);
        idx += 1;
    }

    (buf, idx)
}

#[allow(clippy::too_many_arguments)]
fn handle_mill_def(
    def_name: &str,
    rhs: &str,
    mod_dir: &str,
    in_test: bool,
    vars: &BTreeMap<String, String>,
    source_name: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    match def_name {
        "javacOptions" => {
            let expanded_strings: Vec<String> = extract_scala_strings(rhs)
                .into_iter()
                .map(|s| expand_scala_vars(&s, vars))
                .collect();
            let (rel, prev) = parse_javac_options(&expanded_strings);
            if prev {
                meta.preview = true;
            }
            if let Some(release) = rel {
                version_specs.push(DetectedVersionSpec {
                    source: source_name.to_string(),
                    path: path.to_path_buf(),
                    release,
                    preview: prev,
                });
            }
        }
        "ivyDeps" | "mvnDeps" | "compileIvyDeps" | "compileMvnDeps" | "testIvyDeps"
        | "testMvnDeps" => {
            let scope = if in_test || def_name.starts_with("test") {
                RootScope::Test
            } else {
                RootScope::Main
            };
            for (prefix, raw) in extract_prefixed_scala_strings(rhs) {
                if prefix.is_empty() || matches!(prefix.as_str(), "ivy" | "mvn" | "dep") {
                    let expanded = expand_scala_vars(&raw, vars);
                    if let Some(dep) = parse_colon_maven_coord(&expanded, scope) {
                        meta.add_dependency(mod_dir, dep);
                    }
                }
            }
        }
        "moduleDeps" | "compileModuleDeps" => {
            let scope = if in_test {
                RootScope::Test
            } else {
                RootScope::Main
            };
            for target in extract_mill_module_refs(rhs) {
                if target != mod_dir {
                    meta.add_workspace_dep(mod_dir, target, scope, false);
                }
            }
        }
        _ => {}
    }
}

fn extract_mill_module_refs(rhs: &str) -> Vec<String> {
    let inner = if let (Some(open), Some(close)) = (rhs.find('('), rhs.rfind(')'))
        && close > open
    {
        rhs.get(open + 1..close).unwrap_or(rhs)
    } else {
        rhs
    };

    let mut refs = Vec::new();
    for raw_part in inner.split(',') {
        let token = raw_part.trim();
        if token.is_empty()
            || token.starts_with("super.")
            || matches!(token, "Seq.empty" | "Nil" | "None" | "Agg.empty")
        {
            continue;
        }
        let cleaned = token
            .trim_start_matches("build.")
            .trim_start_matches("this.")
            .trim_matches('`')
            .replace('.', "/");
        let norm = normalize_rel_path(&cleaned);
        if norm != "."
            && norm
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
        {
            refs.push(norm);
        }
    }
    refs
}

fn count_brace_delta(s: &str) -> usize {
    let opens = count_char_outside_quotes(s, '{');
    let closes = count_char_outside_quotes(s, '}');
    opens.saturating_sub(closes)
}

fn paren_brace_bracket_delta(s: &str) -> isize {
    let mut delta: isize = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_quote = false;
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
            b'(' | b'[' | b'{' => delta += 1,
            b')' | b']' | b'}' => delta -= 1,
            _ => {}
        }
        i += 1;
    }
    delta
}

fn count_char_outside_quotes(s: &str, target: char) -> usize {
    let mut count = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut in_quote = false;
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
        } else if b as char == target {
            count += 1;
        }
        i += 1;
    }
    count
}
