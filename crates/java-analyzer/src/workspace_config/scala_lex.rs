use std::collections::BTreeMap;

use ide::{ModuleDependency, RootScope};

/// Strips `//` line comments and `/* ... */` block comments from Scala build files while
/// preserving `"..."` and `"""..."""` string literals (including `ivy"..."` / `mvn"..."`).
pub(super) fn strip_scala_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        // Triple-quoted string literal
        if b == b'"' && bytes.get(i..i + 3) == Some(b"\"\"\"") {
            out.push_str("\"\"\"");
            i += 3;
            while i < bytes.len() {
                if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                    out.push_str("\"\"\"");
                    i += 3;
                    break;
                }
                if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
                    out.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            continue;
        }
        // Single-line string literal
        if b == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'\\' && i + 1 < bytes.len() {
                    out.push('\\');
                    if let Some(next_ch) = input.get(i + 1..).and_then(|s| s.chars().next()) {
                        out.push(next_ch);
                        i += 1 + next_ch.len_utf8();
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if c == b'"' {
                    out.push('"');
                    i += 1;
                    break;
                }
                if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
                    out.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            continue;
        }
        // Line comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }

        if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

/// Collects simple `val <name> = "<value>"` string constants from a stripped Scala file.
pub(super) fn collect_scala_val_strings(stripped: &str) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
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
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let strings = extract_scala_strings(rhs);
        if strings.len() == 1
            && let Some(val) = strings.into_iter().next()
        {
            vars.insert(name.to_string(), val);
        }
    }
    vars
}

/// Extracts all `"..."` and `"""..."""` string literal contents from `expr`.
pub(super) fn extract_scala_strings(expr: &str) -> Vec<String> {
    extract_prefixed_scala_strings(expr)
        .into_iter()
        .map(|(_, s)| s)
        .collect()
}

/// Extracts `(prefix, content)` pairs for `"..."` and `"""..."""` literals (e.g. `("ivy", "g:a:v")`).
pub(super) fn extract_prefixed_scala_strings(expr: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut prefix_start = i;
            while prefix_start > 0
                && (bytes[prefix_start - 1].is_ascii_alphanumeric()
                    || bytes[prefix_start - 1] == b'_')
            {
                prefix_start -= 1;
            }
            let prefix = expr.get(prefix_start..i).unwrap_or("").to_string();

            if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                i += 3;
                let start = i;
                while i < bytes.len() && bytes.get(i..i + 3) != Some(b"\"\"\"") {
                    i += 1;
                }
                if let Some(val) = expr.get(start..i) {
                    out.push((prefix, val.to_string()));
                }
                if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                    i += 3;
                }
                continue;
            }

            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                let c = bytes[i];
                if c == b'\\' && i + 1 < bytes.len() {
                    if let Some(next_ch) = expr.get(i + 1..).and_then(|s| s.chars().next()) {
                        val.push(next_ch);
                        i += 1 + next_ch.len_utf8();
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if c == b'"' {
                    i += 1;
                    break;
                }
                if let Some(ch) = expr.get(i..).and_then(|s| s.chars().next()) {
                    val.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push((prefix, val));
            continue;
        }
        i += 1;
    }

    out
}

/// Expands `$name` and `${name}` interpolations using `vars`.
pub(super) fn expand_scala_vars(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut result = input.to_string();
    for (k, v) in vars {
        let braced = format!("${{{k}}}");
        if result.contains(&braced) {
            result = result.replace(&braced, v);
        }
        let plain = format!("${k}");
        if result.contains(&plain) {
            result = result.replace(&plain, v);
        }
    }
    result
}

/// Parses a colon-separated Mill/Ivy coordinate (`g:a:v`, `g::a:v`, `g:::a:v`, `g:a`, or `g:a:v;classifier=...`).
pub(super) fn parse_colon_maven_coord(raw: &str, scope: RootScope) -> Option<ModuleDependency> {
    let mut parts_semi = raw.trim().split(';');
    let coord_part = parts_semi.next()?.trim();
    let mut classifier: Option<String> = None;
    for param in parts_semi {
        if let Some(cls) = param.trim().strip_prefix("classifier=")
            && !cls.is_empty()
        {
            classifier = Some(cls.to_string());
        }
    }

    let normalized = coord_part.replace(":::", ":").replace("::", ":");
    let segs: Vec<&str> = normalized.split(':').collect();
    match segs.as_slice() {
        [g, a] if !g.is_empty() && !a.is_empty() => Some(ModuleDependency::Maven {
            group: (*g).to_string(),
            artifact: (*a).to_string(),
            version: "*".to_string(),
            classifier,
            scope,
        }),
        [g, a, v] if !g.is_empty() && !a.is_empty() => Some(ModuleDependency::Maven {
            group: (*g).to_string(),
            artifact: (*a).to_string(),
            version: if v.is_empty() {
                "*".to_string()
            } else {
                (*v).to_string()
            },
            classifier,
            scope,
        }),
        [g, a, v, c] if !g.is_empty() && !a.is_empty() => Some(ModuleDependency::Maven {
            group: (*g).to_string(),
            artifact: (*a).to_string(),
            version: if v.is_empty() {
                "*".to_string()
            } else {
                (*v).to_string()
            },
            classifier: (!c.is_empty()).then(|| (*c).to_string()).or(classifier),
            scope,
        }),
        _ => None,
    }
}
