use std::path::Path;

use serde_json::{Map, Value};

#[derive(Debug, Clone)]
struct YamlLine<'a> {
    indent: usize,
    text: &'a str,
}

pub(super) fn parse_lightweight_yaml(content: &str, path: &Path) -> Option<Value> {
    let mut lines = Vec::new();
    for raw in content.lines() {
        let no_comment = strip_yaml_comment(raw);
        let trimmed = no_comment.trim_end();
        let trimmed_start = trimmed.trim_start();
        if trimmed_start.is_empty() || trimmed_start == "---" || trimmed_start == "..." {
            continue;
        }
        let indent = trimmed.len() - trimmed_start.len();
        lines.push(YamlLine {
            indent,
            text: trimmed_start,
        });
    }

    if lines.is_empty() {
        return Some(Value::Object(Map::new()));
    }
    let mut idx = 0usize;
    let first_indent = lines.first().map(|l| l.indent).unwrap_or(0);
    let val = parse_yaml_block(&lines, &mut idx, first_indent);
    if val.is_null() {
        tracing::warn!(path = %path.display(), "failed to parse elide.yaml");
        None
    } else {
        Some(val)
    }
}

fn strip_yaml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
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
        } else if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return line.get(..i).unwrap_or(line);
        }
        i += 1;
    }
    line
}

fn parse_yaml_block(lines: &[YamlLine<'_>], idx: &mut usize, expected_indent: usize) -> Value {
    let Some(first) = lines.get(*idx) else {
        return Value::Object(Map::new());
    };
    if first.indent < expected_indent {
        return Value::Object(Map::new());
    }
    if first.text == "-" || first.text.starts_with("- ") {
        parse_yaml_seq(lines, idx, first.indent)
    } else if split_yaml_kv(first.text).is_some() {
        parse_yaml_map(lines, idx, first.indent)
    } else {
        let text = first.text;
        *idx += 1;
        parse_yaml_scalar_or_inline(text)
    }
}

fn parse_yaml_seq(lines: &[YamlLine<'_>], idx: &mut usize, seq_indent: usize) -> Value {
    let mut arr = Vec::new();
    while let Some(line) = lines.get(*idx) {
        if line.indent != seq_indent {
            break;
        }
        let rest = if line.text == "-" {
            ""
        } else if let Some(r) = line.text.strip_prefix("- ") {
            r.trim_start()
        } else {
            break;
        };
        *idx += 1;

        if rest.is_empty() {
            if let Some(next) = lines.get(*idx)
                && next.indent > seq_indent
            {
                arr.push(parse_yaml_block(lines, idx, next.indent));
            } else {
                arr.push(Value::Null);
            }
        } else if let Some((k, v)) = split_yaml_kv(rest) {
            let mut item_map = Map::new();
            let first_val = if v.is_empty() {
                if let Some(next) = lines.get(*idx)
                    && next.indent > seq_indent + 2
                {
                    parse_yaml_block(lines, idx, next.indent)
                } else {
                    Value::Object(Map::new())
                }
            } else {
                parse_yaml_scalar_or_inline(v)
            };
            item_map.insert(k, first_val);

            let item_indent = seq_indent + 2;
            while let Some(next) = lines.get(*idx) {
                if next.indent < item_indent || next.text == "-" || next.text.starts_with("- ") {
                    break;
                }
                if let Some((nk, nv)) = split_yaml_kv(next.text) {
                    let cur_indent = next.indent;
                    *idx += 1;
                    let nval = if nv.is_empty() {
                        if let Some(child) = lines.get(*idx)
                            && child.indent > cur_indent
                        {
                            parse_yaml_block(lines, idx, child.indent)
                        } else {
                            Value::Object(Map::new())
                        }
                    } else {
                        parse_yaml_scalar_or_inline(nv)
                    };
                    item_map.insert(nk, nval);
                } else {
                    break;
                }
            }
            arr.push(Value::Object(item_map));
        } else {
            arr.push(parse_yaml_scalar_or_inline(rest));
        }
    }
    Value::Array(arr)
}

fn parse_yaml_map(lines: &[YamlLine<'_>], idx: &mut usize, map_indent: usize) -> Value {
    let mut map = Map::new();
    while let Some(line) = lines.get(*idx) {
        if line.indent != map_indent || line.text == "-" || line.text.starts_with("- ") {
            break;
        }
        let Some((k, v)) = split_yaml_kv(line.text) else {
            break;
        };
        *idx += 1;
        let val = if v.is_empty() {
            if let Some(next) = lines.get(*idx)
                && next.indent > map_indent
            {
                parse_yaml_block(lines, idx, next.indent)
            } else {
                Value::Object(Map::new())
            }
        } else {
            parse_yaml_scalar_or_inline(v)
        };
        map.insert(k, val);
    }
    Value::Object(map)
}

fn split_yaml_kv(line: &str) -> Option<(String, &str)> {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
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
        } else if b == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            let raw_key = line.get(..i)?.trim();
            let key = unquote_scalar(raw_key);
            if key.is_empty() {
                return None;
            }
            let val = line.get(i + 1..)?.trim();
            return Some((key, val));
        }
        i += 1;
    }
    None
}

fn parse_yaml_scalar_or_inline(raw: &str) -> Value {
    let t = raw.trim();
    if t.starts_with('[') && t.ends_with(']') {
        let inner = t.get(1..t.len() - 1).unwrap_or("");
        let items = split_inline_items(inner)
            .into_iter()
            .map(|s| parse_yaml_scalar_or_inline(&s))
            .collect();
        return Value::Array(items);
    }
    if t.starts_with('{') && t.ends_with('}') {
        let inner = t.get(1..t.len() - 1).unwrap_or("");
        let mut map = Map::new();
        for item in split_inline_items(inner) {
            if let Some((k, v)) = split_yaml_kv(&item) {
                map.insert(k, parse_yaml_scalar_or_inline(v));
            }
        }
        return Value::Object(map);
    }
    if t == "true" {
        return Value::Bool(true);
    }
    if t == "false" {
        return Value::Bool(false);
    }
    if t == "null" || t == "~" {
        return Value::Null;
    }
    if !t.starts_with('"')
        && !t.starts_with('\'')
        && let Ok(num) = t.parse::<u64>()
    {
        return Value::Number(num.into());
    }
    Value::String(unquote_scalar(t))
}

fn split_inline_items(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let bytes = inner.as_bytes();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0;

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
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if let Some(seg) = inner.get(start..i) {
                    let s = seg.trim();
                    if !s.is_empty() {
                        items.push(s.to_string());
                    }
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(tail) = inner.get(start..) {
        let s = tail.trim();
        if !s.is_empty() {
            items.push(s.to_string());
        }
    }
    items
}

fn unquote_scalar(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t.get(1..t.len() - 1).unwrap_or(t).to_string()
    } else {
        t.to_string()
    }
}
