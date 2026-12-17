use std::path::Path;

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
enum PklTok {
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Eq,
    Comma,
    Str(String),
    Ident(String),
    Num(u64),
}

pub(super) fn parse_lightweight_pkl(content: &str, path: &Path) -> Option<Value> {
    let tokens = tokenize_pkl(content);
    let mut idx = 0usize;
    let map = parse_pkl_block_body(&tokens, &mut idx, false);
    if map.is_null() {
        tracing::warn!(path = %path.display(), "failed to parse elide.pkl");
        None
    } else {
        Some(map)
    }
}

fn tokenize_pkl(input: &str) -> Vec<PklTok> {
    let mut toks = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        match b {
            b'{' => {
                toks.push(PklTok::LBrace);
                i += 1;
            }
            b'}' => {
                toks.push(PklTok::RBrace);
                i += 1;
            }
            b'(' => {
                toks.push(PklTok::LParen);
                i += 1;
            }
            b')' => {
                toks.push(PklTok::RParen);
                i += 1;
            }
            b'[' => {
                toks.push(PklTok::LBracket);
                i += 1;
            }
            b']' => {
                toks.push(PklTok::RBracket);
                i += 1;
            }
            b'=' => {
                toks.push(PklTok::Eq);
                i += 1;
            }
            b',' => {
                toks.push(PklTok::Comma);
                i += 1;
            }
            b'"' => {
                if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                    i += 3;
                    let start = i;
                    while i < bytes.len() && bytes.get(i..i + 3) != Some(b"\"\"\"") {
                        i += 1;
                    }
                    toks.push(PklTok::Str(input.get(start..i).unwrap_or("").to_string()));
                    if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                        i += 3;
                    }
                } else {
                    i += 1;
                    let mut s = String::new();
                    while i < bytes.len() {
                        let c = bytes[i];
                        if c == b'\\' && i + 1 < bytes.len() {
                            if let Some(ch) = input.get(i + 1..).and_then(|rest| rest.chars().next())
                            {
                                s.push(ch);
                                i += 1 + ch.len_utf8();
                            } else {
                                i += 1;
                            }
                            continue;
                        }
                        if c == b'"' {
                            i += 1;
                            break;
                        }
                        if let Some(ch) = input.get(i..).and_then(|rest| rest.chars().next()) {
                            s.push(ch);
                            i += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    toks.push(PklTok::Str(s));
                }
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if let Ok(n) = input.get(start..i).unwrap_or("").parse::<u64>() {
                    toks.push(PklTok::Num(n));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' || c == b'`' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric()
                        || matches!(bytes[i], b'_' | b'-' | b'`'))
                {
                    i += 1;
                }
                let ident = input
                    .get(start..i)
                    .unwrap_or("")
                    .trim_matches('`')
                    .to_string();
                toks.push(PklTok::Ident(ident));
            }
            _ => {
                i += 1;
            }
        }
    }

    toks
}

fn parse_pkl_block_body(tokens: &[PklTok], idx: &mut usize, stop_at_rbrace: bool) -> Value {
    let mut map = Map::new();
    let mut arr = Vec::new();

    while let Some(tok) = tokens.get(*idx) {
        if stop_at_rbrace && *tok == PklTok::RBrace {
            *idx += 1;
            break;
        }
        if *tok == PklTok::Comma {
            *idx += 1;
            continue;
        }

        // Skip top-level Pkl headers: `amends "..."`, `import "..."`, `module ...`
        if let PklTok::Ident(kw) = tok
            && matches!(kw.as_str(), "amends" | "import" | "module")
        {
            *idx += 1;
            if matches!(tokens.get(*idx), Some(PklTok::Str(_) | PklTok::Ident(_))) {
                *idx += 1;
            }
            continue;
        }

        // `["key"] = value` or `["key"] { ... }`
        if *tok == PklTok::LBracket
            && let Some(PklTok::Str(k)) = tokens.get(*idx + 1)
            && tokens.get(*idx + 2) == Some(&PklTok::RBracket)
        {
            let key = k.clone();
            *idx += 3;
            if tokens.get(*idx) == Some(&PklTok::Eq) {
                *idx += 1;
                let v = parse_pkl_expr(tokens, idx);
                map.insert(key, v);
                continue;
            } else if tokens.get(*idx) == Some(&PklTok::LBrace) {
                *idx += 1;
                let v = parse_pkl_block_body(tokens, idx, true);
                map.insert(key, v);
                continue;
            }
        }

        // `ident = expr` or `ident { ... }`
        if let PklTok::Ident(name) = tok
            && name != "new"
        {
            if tokens.get(*idx + 1) == Some(&PklTok::Eq) {
                let key = name.clone();
                *idx += 2;
                let v = parse_pkl_expr(tokens, idx);
                map.insert(key, v);
                continue;
            }
            if tokens.get(*idx + 1) == Some(&PklTok::LBrace) {
                let key = name.clone();
                *idx += 2;
                let v = parse_pkl_block_body(tokens, idx, true);
                map.insert(key, v);
                continue;
            }
        }

        // Otherwise treat as a sequence/listing element expression
        let before = *idx;
        let v = parse_pkl_expr(tokens, idx);
        if *idx == before {
            *idx += 1;
        } else if !v.is_null() {
            arr.push(v);
        }
    }

    if !map.is_empty() {
        Value::Object(map)
    } else if !arr.is_empty() {
        Value::Array(arr)
    } else {
        Value::Object(Map::new())
    }
}

fn parse_pkl_expr(tokens: &[PklTok], idx: &mut usize) -> Value {
    let Some(tok) = tokens.get(*idx).cloned() else {
        return Value::Null;
    };
    match tok {
        PklTok::Str(s) => {
            *idx += 1;
            Value::String(s)
        }
        PklTok::Num(n) => {
            *idx += 1;
            Value::Number(n.into())
        }
        PklTok::LBrace => {
            *idx += 1;
            parse_pkl_block_body(tokens, idx, true)
        }
        PklTok::Ident(id) if id == "true" => {
            *idx += 1;
            Value::Bool(true)
        }
        PklTok::Ident(id) if id == "false" => {
            *idx += 1;
            Value::Bool(false)
        }
        PklTok::Ident(id) if id == "new" => {
            *idx += 1;
            // Optional type name like `Listing`, `Mapping`, `Dynamic` before `{`
            if matches!(tokens.get(*idx), Some(PklTok::Ident(_))) {
                *idx += 1;
            }
            if tokens.get(*idx) == Some(&PklTok::LBrace) {
                *idx += 1;
                parse_pkl_block_body(tokens, idx, true)
            } else {
                Value::Null
            }
        }
        PklTok::Ident(id) if matches!(id.as_str(), "List" | "Set") => {
            *idx += 1;
            if tokens.get(*idx) == Some(&PklTok::LParen) {
                *idx += 1;
                let mut arr = Vec::new();
                while let Some(t) = tokens.get(*idx) {
                    if *t == PklTok::RParen {
                        *idx += 1;
                        break;
                    }
                    if *t == PklTok::Comma {
                        *idx += 1;
                        continue;
                    }
                    let before = *idx;
                    let item = parse_pkl_expr(tokens, idx);
                    if *idx == before {
                        *idx += 1;
                    } else if !item.is_null() {
                        arr.push(item);
                    }
                }
                Value::Array(arr)
            } else {
                Value::String(id)
            }
        }
        PklTok::Ident(id) => {
            *idx += 1;
            Value::String(id)
        }
        _ => {
            *idx += 1;
            Value::Null
        }
    }
}
