//! jtreg header parser and parser-phase diagnostic allowlist classification for
//! `openjdk-langtools` (`test/langtools/tools/javac`).
//! See `docs/specs/0003-java-parser-conformance-testing.md`.

use std::collections::BTreeSet;

use syntax::{LanguageLevel, Release};

/// Derived expectation for a jtreg test file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expectation {
    /// `@compile` without `/fail`: must parse without errors.
    Valid,
    /// `@compile/fail/ref=*.out` whose `.out` file contains only parser-phase `compiler.err.*`
    /// codes: must produce at least one syntax error.
    Invalid,
    /// Not a syntax-only test (helper file, semantic `@compile/fail`, missing `.out`, etc.).
    Skipped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JtregCase {
    pub expectation: Expectation,
    pub level: LanguageLevel,
}

/// Parses `parser_errors.txt` into a set of `compiler.err.*` diagnostic keys.
pub fn parse_allowlist(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// Classifies a Java source file by its jtreg `@compile` tags and (for `@compile/fail/ref=*.out`)
/// the diagnostic codes in its referenced `.out` file.
pub fn classify(
    source: &str,
    mut read_ref: impl FnMut(&str) -> Option<String>,
    allowlist: &BTreeSet<String>,
) -> JtregCase {
    let directives = extract_compile_directives(source);
    let Some(first) = directives.first() else {
        return JtregCase {
            expectation: Expectation::Skipped("no @compile directive".to_string()),
            level: LanguageLevel::latest(),
        };
    };

    let level = parse_compile_level(&first.args);
    if !first.fail {
        if directives.iter().any(|d| d.fail) {
            return JtregCase {
                expectation: Expectation::Skipped(
                    "mixed @compile and @compile/fail directives".to_string(),
                ),
                level,
            };
        }
        return JtregCase {
            expectation: Expectation::Valid,
            level,
        };
    }

    let Some(ref_name) = &first.ref_out else {
        return JtregCase {
            expectation: Expectation::Skipped("@compile/fail without ref=*.out".to_string()),
            level,
        };
    };
    let Some(out_text) = read_ref(ref_name) else {
        return JtregCase {
            expectation: Expectation::Skipped(format!("missing reference file {ref_name}")),
            level,
        };
    };
    let codes = extract_error_codes(&out_text);
    if codes.is_empty() {
        return JtregCase {
            expectation: Expectation::Skipped(format!("no compiler.err.* codes in {ref_name}")),
            level,
        };
    }
    if let Some(non_parser) = codes.iter().find(|c| !allowlist.contains(c.as_str())) {
        return JtregCase {
            expectation: Expectation::Skipped(format!("non-parser error {non_parser}")),
            level,
        };
    }

    JtregCase {
        expectation: Expectation::Invalid,
        level,
    }
}

/// Returns `true` when `source` is a positive jtreg preview test targeting `target_release`.
///
/// Only block comments (`/* ... */` or `/** ... */`) outside string/text-block/char literals and
/// line comments that contain an `@test` tag are inspected. Helper files without `@test`, negative
/// `@compile/fail...` / `@run compile/fail...` tests, non-preview tests, and tests pinned to a
/// different explicit `-source`/`--release` version return `false`.
pub fn is_positive_preview_test(source: &str, target_release: Release) -> bool {
    let mut found_test_block = false;
    let mut preview_enabled = false;

    for comment in extract_block_comments(source) {
        let directives = extract_comment_directives(comment);
        if !directives
            .iter()
            .any(|d| d.tag == "test" || d.tag.starts_with("test/"))
        {
            continue;
        }
        found_test_block = true;

        for d in directives {
            if d.tag == "enablePreview" {
                preview_enabled = true;
                continue;
            }
            if d.tag == "compile" || d.tag.starts_with("compile/") {
                if d.tag.split('/').skip(1).any(|m| m == "fail") {
                    return false;
                }
                if d.args.iter().any(|a| a == "--enable-preview") {
                    preview_enabled = true;
                }
                if !compile_release_matches(&d.args, target_release) {
                    return false;
                }
                continue;
            }
            if d.tag == "run" || d.tag.starts_with("run/") {
                if d.args
                    .first()
                    .is_some_and(|a| a.starts_with("compile/fail"))
                {
                    return false;
                }
                let is_preview_run_action = d
                    .args
                    .first()
                    .and_then(|a| a.split('/').next())
                    .is_some_and(|kind| matches!(kind, "main" | "compile" | "junit" | "testng"));
                if is_preview_run_action && d.args.iter().any(|a| a == "--enable-preview") {
                    preview_enabled = true;
                }
            }
        }
    }

    found_test_block && preview_enabled
}

fn compile_release_matches(args: &[String], target_release: Release) -> bool {
    let mut i = 0;
    while i < args.len() {
        let ver = match args.get(i).map(String::as_str) {
            Some("-source" | "--source" | "--release") => {
                i += 1;
                args.get(i).map(String::as_str)
            }
            Some(arg) => arg
                .strip_prefix("--release=")
                .or_else(|| arg.strip_prefix("--source=")),
            None => None,
        };
        if let Some(ver) = ver
            && ver != "${jdk.version}"
        {
            let numeric = ver.strip_prefix("1.").unwrap_or(ver);
            if let Ok(v) = numeric.parse::<u16>()
                && Release::new(v) != target_release
            {
                return false;
            }
        }
        i += 1;
    }
    true
}

struct CommentDirective {
    tag: String,
    args: Vec<String>,
}

fn extract_block_comments(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut comments = Vec::new();
    let mut i = 0;

    while let Some(&b) = bytes.get(i) {
        match b {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while let Some(&c) = bytes.get(i) {
                    i += 1;
                    if c == b'\n' {
                        break;
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                let mut closed = false;
                while let Some(&c) = bytes.get(i) {
                    if c == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        i += 2;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if closed && let Some(slice) = source.get(start..i) {
                    comments.push(slice);
                }
            }
            b'"' if bytes.get(i + 1) == Some(&b'"') && bytes.get(i + 2) == Some(&b'"') => {
                i += 3;
                while let Some(&c) = bytes.get(i) {
                    if c == b'\\' {
                        i = (i + 2).min(len);
                        continue;
                    }
                    if c == b'"'
                        && bytes.get(i + 1) == Some(&b'"')
                        && bytes.get(i + 2) == Some(&b'"')
                    {
                        i += 3;
                        break;
                    }
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    i += 1;
                    if c == b'\\' {
                        if i < len {
                            i += 1;
                        }
                        continue;
                    }
                    if c == b'"' || c == b'\n' || c == b'\r' {
                        break;
                    }
                }
            }
            b'\'' => {
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    i += 1;
                    if c == b'\\' {
                        if i < len {
                            i += 1;
                        }
                        continue;
                    }
                    if c == b'\'' || c == b'\n' || c == b'\r' {
                        break;
                    }
                }
            }
            _ => {
                i += 1;
            }
        }
    }

    comments
}

fn clean_comment_line(raw_line: &str) -> &str {
    let mut s = raw_line.trim();
    if let Some(after_open) = s.strip_prefix("/*") {
        s = after_open;
    }
    if let Some(before_close) = s.strip_suffix("*/") {
        s = before_close;
    }
    s.trim_start().trim_start_matches('*').trim()
}

fn is_inline_jtreg_tag(token: &str) -> bool {
    let Some(rest) = token.strip_prefix('@') else {
        return false;
    };
    let name = rest.split('/').next().unwrap_or(rest);
    matches!(name, "test" | "enablePreview" | "compile" | "run")
}

fn extract_comment_directives(comment: &str) -> Vec<CommentDirective> {
    let mut out = Vec::new();
    let mut current: Option<CommentDirective> = None;

    for raw_line in comment.lines() {
        let trimmed = clean_comment_line(raw_line);
        if trimmed.is_empty() {
            continue;
        }
        let mut words = trimmed.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };

        if let Some(tag) = first.strip_prefix('@') {
            if let Some(prev) = current.take() {
                out.push(prev);
            }
            if tag.is_empty() {
                continue;
            }
            current = Some(CommentDirective {
                tag: tag.to_string(),
                args: Vec::new(),
            });
        } else if let Some(active) = &mut current {
            active.args.push(first.to_string());
        } else {
            continue;
        }

        for word in words {
            let in_prose_tag = current
                .as_ref()
                .is_some_and(|d| matches!(d.tag.as_str(), "summary" | "author" | "comment"));
            if !in_prose_tag && is_inline_jtreg_tag(word) {
                if let Some(prev) = current.take() {
                    out.push(prev);
                }
                if let Some(tag) = word.strip_prefix('@')
                    && !tag.is_empty()
                {
                    current = Some(CommentDirective {
                        tag: tag.to_string(),
                        args: Vec::new(),
                    });
                }
            } else if let Some(active) = &mut current {
                active.args.push(word.to_string());
            }
        }
    }

    if let Some(last) = current {
        out.push(last);
    }
    out
}

struct CompileDirective {
    fail: bool,
    ref_out: Option<String>,
    args: Vec<String>,
}

fn extract_compile_directives(source: &str) -> Vec<CompileDirective> {
    let mut out = Vec::new();
    let mut current: Option<CompileDirective> = None;

    for raw_line in source.lines() {
        let trimmed = raw_line
            .trim()
            .trim_start_matches("/*")
            .trim_end_matches("*/")
            .trim()
            .trim_start_matches('*')
            .trim();
        if let Some(rest) = trimmed.strip_prefix('@') {
            if let Some(prev) = current.take() {
                out.push(prev);
            }
            let mut words = rest.split_whitespace();
            let Some(tag) = words.next() else {
                continue;
            };
            if tag == "compile" || tag.starts_with("compile/") {
                let mut fail = false;
                let mut ref_out = None;
                for modifier in tag.split('/').skip(1) {
                    if modifier == "fail" {
                        fail = true;
                    } else if let Some(r) = modifier.strip_prefix("ref=") {
                        ref_out = Some(r.to_string());
                    }
                }
                current = Some(CompileDirective {
                    fail,
                    ref_out,
                    args: words.map(str::to_string).collect(),
                });
            }
        } else if let Some(active) = &mut current {
            if raw_line.contains("*/") {
                active
                    .args
                    .extend(trimmed.split_whitespace().map(str::to_string));
                if let Some(c) = current.take() {
                    out.push(c);
                }
            } else if raw_line.trim_start().starts_with('*') {
                active
                    .args
                    .extend(trimmed.split_whitespace().map(str::to_string));
            } else if let Some(c) = current.take() {
                out.push(c);
            }
        }
    }
    if let Some(last) = current {
        out.push(last);
    }
    out
}

fn parse_compile_level(args: &[String]) -> LanguageLevel {
    let mut release = Release::LATEST;
    let mut preview = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--enable-preview" => preview = true,
            "--release" | "-source" | "--source" => {
                if let Some(ver) = args.get(i + 1) {
                    if let Ok(parsed) = ver.parse::<Release>() {
                        release = parsed;
                    }
                    i += 1;
                }
            }
            arg => {
                if let Some(ver) = arg.strip_prefix("--release=")
                    && let Ok(parsed) = ver.parse::<Release>()
                {
                    release = parsed;
                }
            }
        }
        i += 1;
    }
    LanguageLevel::new(release, preview)
}

fn extract_error_codes(out_text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for line in out_text.lines() {
        for token in line.split(|c: char| c.is_whitespace() || c == ':' || c == ',') {
            if token.starts_with("compiler.err.") {
                codes.push(token.to_string());
            }
        }
    }
    codes
}
