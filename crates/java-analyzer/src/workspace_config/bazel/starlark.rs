use std::collections::BTreeMap;

pub(super) fn strip_starlark_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut triple = false;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b as char);
            if b == b'\\' && !triple && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if triple && bytes.get(i..i + 3) == Some(&[q, q, q]) {
                out.push(q as char);
                out.push(q as char);
                i += 2;
                quote = None;
                triple = false;
            } else if !triple && b == q {
                quote = None;
            }
            i += 1;
            continue;
        }

        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if (b == b'"' || b == b'\'') && bytes.get(i..i + 3) == Some(&[b, b, b]) {
            quote = Some(b);
            triple = true;
            out.push(b as char);
            out.push(b as char);
            out.push(b as char);
            i += 3;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            triple = false;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

pub(super) fn extract_rule_calls(src: &str, rule_names: &[&str]) -> Vec<(String, String)> {
    let mut calls = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }

        let prev_is_ident = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'.');
        if !prev_is_ident && let Some(rest) = src.get(i..) {
            let matched_rule = rule_names.iter().copied().find(|name| {
                if let Some(after) = rest.strip_prefix(name) {
                    after.trim_start().starts_with('(')
                } else {
                    false
                }
            });
            if let Some(rule) = matched_rule
                && let Some(paren_rel) = rest[rule.len()..].find('(')
            {
                let open_idx = i + rule.len() + paren_rel;
                if let Some((body, end_idx)) = extract_balanced_paren(src, open_idx) {
                    calls.push((rule.to_string(), body));
                    i = end_idx;
                    continue;
                }
            }
        }
        i += 1;
    }
    calls
}

pub(crate) fn extract_balanced_paren(src: &str, open_idx: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let open = *bytes.get(open_idx)?;
    let close = match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = open_idx;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == open {
            depth += 1;
        } else if b == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some((src[open_idx + 1..i].to_string(), i + 1));
            }
        }
        i += 1;
    }
    None
}

pub(super) fn parse_starlark_kwargs(body: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for item in split_top_level_commas(body) {
        if let Some((key, val)) = split_top_level_eq(&item) {
            let k = key.trim();
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                map.insert(k.to_string(), val.trim().to_string());
            }
        }
    }
    map
}

pub(crate) fn split_top_level_commas(src: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let bytes = src.as_bytes();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if let Some(seg) = src.get(start..i) {
                    let t = seg.trim();
                    if !t.is_empty() {
                        parts.push(t.to_string());
                    }
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(tail) = src.get(start..) {
        let t = tail.trim();
        if !t.is_empty() {
            parts.push(t.to_string());
        }
    }
    parts
}

fn split_top_level_eq(src: &str) -> Option<(&str, &str)> {
    let bytes = src.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 => {
                if bytes.get(i + 1) == Some(&b'=') {
                    i += 2;
                    continue;
                }
                return Some((src.get(..i)?, src.get(i + 1..)?));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn extract_starlark_src_strings(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let glob_calls = extract_rule_calls(expr, &["glob"]);
    if glob_calls.is_empty() {
        return extract_starlark_strings(expr);
    }
    for (_, glob_body) in glob_calls {
        // First positional arg of glob([...], exclude = [...]) holds the included source patterns.
        if let Some(first_arg) = split_top_level_commas(&glob_body).into_iter().next() {
            out.extend(extract_starlark_strings(&first_arg));
        }
    }
    // Also pick up any explicit string literals outside `glob(...)` (e.g. `glob(...) + ["Extra.java"]`).
    let without_globs = strip_glob_calls(expr);
    out.extend(extract_starlark_strings(&without_globs));
    out
}

fn strip_glob_calls(expr: &str) -> String {
    let mut out = String::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(rest) = expr.get(i..)
            && let Some(after) = rest.strip_prefix("glob")
            && after.trim_start().starts_with('(')
            && let Some(paren_rel) = after.find('(')
            && let Some((_, end_idx)) = extract_balanced_paren(expr, i + 4 + paren_rel)
        {
            i = end_idx;
            continue;
        }
        if let Some(ch) = expr[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn extract_top_level_list_strings(expr: &str) -> Vec<String> {
    let trimmed = expr.trim();
    let inner = if trimmed.starts_with('[') && trimmed.ends_with(']') {
        trimmed.get(1..trimmed.len() - 1).unwrap_or(trimmed)
    } else {
        trimmed
    };
    let mut out = Vec::new();
    for item in split_top_level_commas(inner) {
        let item_t = item.trim();
        if (item_t.starts_with('"') && item_t.ends_with('"'))
            || (item_t.starts_with('\'') && item_t.ends_with('\''))
        {
            out.extend(extract_starlark_strings(item_t));
        }
    }
    out
}

pub(super) fn extract_starlark_strings(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'\\' && i + 1 < bytes.len() {
                    val.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if c == quote {
                    i += 1;
                    break;
                }
                val.push(c as char);
                i += 1;
            }
            out.push(val);
            continue;
        }
        i += 1;
    }
    out
}
