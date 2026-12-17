use std::{collections::BTreeMap, path::Path};

use ide::{
    ModuleDependency, Release, RootScope, parse_javac_options, parse_jbang_directives,
    parse_release_str,
};

use super::{DetectedVersionSpec, ManifestMetadata};

pub(super) fn introspect_jbang_properties(
    content: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let props = parse_properties_map(content);

    let java_release = props.get("java").and_then(|v| parse_release_str(v));
    let javac_opts_raw = props
        .get("javac-options")
        .or_else(|| props.get("javac.options"))
        .or_else(|| props.get("compile-options"));

    let (javac_release, javac_preview) = match javac_opts_raw {
        Some(raw) => {
            let tokens = split_shell_words(raw);
            parse_javac_options(&tokens)
        }
        None => (None, false),
    };

    if javac_preview {
        meta.preview = true;
    }

    if let Some(release) = javac_release.or(java_release) {
        version_specs.push(DetectedVersionSpec {
            source: "jbang.properties".to_string(),
            path: path.to_path_buf(),
            release,
            preview: javac_preview,
        });
    }

    if let Some(deps_raw) = props.get("deps") {
        for coord in split_deps_list(deps_raw) {
            let dep = ModuleDependency::parse(&coord, RootScope::Main, &[]);
            meta.add_dependency(".", dep);
        }
    }
}

pub(super) fn collect_jbang_source_directives(
    raw_java_files: &[(String, String)],
) -> (Option<Release>, bool) {
    let mut release = None;
    let mut preview = false;
    for (_, text) in raw_java_files {
        let (rel, prev) = parse_jbang_directives(text);
        if release.is_none() {
            release = rel;
        }
        preview |= prev;
    }
    (release, preview)
}

fn parse_properties_map(content: &str) -> BTreeMap<String, String> {
    let mut props = BTreeMap::new();
    let mut logical_lines = Vec::new();
    let mut pending = String::new();

    for raw in content.lines() {
        let line = if pending.is_empty() {
            raw
        } else {
            raw.trim_start()
        };
        if let Some(continued) = line.strip_suffix('\\') {
            pending.push_str(continued);
        } else {
            pending.push_str(line);
            logical_lines.push(std::mem::take(&mut pending));
        }
    }
    if !pending.is_empty() {
        logical_lines.push(pending);
    }

    for line in logical_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        let Some(sep_idx) = trimmed.find(['=', ':']) else {
            continue;
        };
        let key = trimmed[..sep_idx].trim();
        let val = trimmed[sep_idx + 1..].trim();
        if !key.is_empty() {
            props.entry(key.to_string()).or_insert_with(|| val.to_string());
        }
    }

    props
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn split_deps_list(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut brace_depth = 0usize;

    for ch in input.chars() {
        match ch {
            '{' => {
                brace_depth += 1;
                cur.push(ch);
            }
            '}' => {
                brace_depth = brace_depth.saturating_sub(1);
                cur.push(ch);
            }
            ',' | ' ' | '\t' | '\n' | '\r' if brace_depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
