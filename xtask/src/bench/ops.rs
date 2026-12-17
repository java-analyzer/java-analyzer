use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::{
    client::{self, LspClient, ServerCaps, path_to_file_uri},
    probes::{
        CompletionProbeSpec, EditProbeSpec, ProbeSpec, resolve_anchor_utf16,
        resolve_cursor_after_utf16,
    },
};

pub(super) struct OpOutcome {
    pub(super) elapsed_ms: f64,
    pub(super) error: bool,
    pub(super) hit: bool,
}

#[derive(Clone)]
pub(super) enum OpKind {
    Probe(ProbeSpec),
    Edit(EditProbeSpec),
    Completion(CompletionProbeSpec),
}

pub(super) struct PlannedOp {
    pub(super) id: String,
    pub(super) supported: bool,
    pub(super) kind: OpKind,
}

pub(super) fn execute_op(
    client: &mut LspClient,
    caps: &ServerCaps,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
    open_uris: &BTreeMap<String, String>,
    op: &PlannedOp,
    timeout: Duration,
) -> OpOutcome {
    let start = Instant::now();
    match &op.kind {
        OpKind::Probe(spec) => {
            execute_probe(client, repo_dir, file_cache, open_uris, &op.id, spec, timeout, start)
        }
        OpKind::Edit(spec) => {
            execute_edit(client, caps, repo_dir, file_cache, open_uris, &op.id, spec, timeout, start)
        }
        OpKind::Completion(spec) => execute_completion(
            client,
            repo_dir,
            file_cache,
            open_uris,
            op.id == "completion_resolve",
            spec,
            timeout,
            start,
        ),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "probe dispatch passes LSP client, cached files, and timing context"
)]
fn execute_probe(
    client: &mut LspClient,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
    open_uris: &BTreeMap<String, String>,
    op_id: &str,
    spec: &ProbeSpec,
    timeout: Duration,
    start: Instant,
) -> OpOutcome {
    let Some(text) = file_cache.get(&spec.file) else {
        return OpOutcome {
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            error: true,
            hit: false,
        };
    };
    let uri = match resolve_uri(repo_dir, open_uris, &spec.file) {
        Ok(u) => u,
        Err(_) => {
            return OpOutcome {
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                error: true,
                hit: false,
            };
        }
    };

    let expect = spec.expect.as_deref();
    match op_id {
        "hover_workspace" | "hover_jdk" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/hover",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            eval_response(start, res, |v| !v.is_null() && value_matches_expect(v, expect))
        }
        "def_workspace" | "def_jdk" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/definition",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "type_def" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/typeDefinition",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "doc_symbol_small" | "doc_symbol_large" => {
            let res = client.request(
                "textDocument/documentSymbol",
                json!({ "textDocument": { "uri": uri } }),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "workspace_symbol" => {
            let query = spec.query.as_deref().unwrap_or("");
            let res = client.request("workspace/symbol", json!({ "query": query }), timeout);
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "impl_simple" | "impl_deep" | "impl_wide" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/implementation",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "hierarchy_super" | "hierarchy_sub" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let prep = client.request(
                "textDocument/prepareTypeHierarchy",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            let items = match prep {
                Ok(v) => v,
                Err(_) => return fail_outcome(start),
            };
            let Some(first_item) = items.as_array().and_then(|arr| arr.first()).cloned() else {
                return OpOutcome {
                    elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    error: false,
                    hit: false,
                };
            };
            let method = if op_id == "hierarchy_super" {
                "typeHierarchy/supertypes"
            } else {
                "typeHierarchy/subtypes"
            };
            let res = client.request(method, json!({ "item": first_item }), timeout);
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "refs_local" | "refs_cross_file" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/references",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": ch },
                    "context": { "includeDeclaration": true }
                }),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "rename_local" | "rename_private" | "rename_public" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let new_name = spec.new_name.as_deref().unwrap_or("renamedSymbol");
            // Dry-run: `prepareRename` (optional) + `rename` returning WorkspaceEdit without touching disk.
            let _ = client.request(
                "textDocument/prepareRename",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            let res = client.request(
                "textDocument/rename",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": ch },
                    "newName": new_name
                }),
                timeout,
            );
            eval_response(start, res, has_workspace_edits)
        }
        "code_action_refactor" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let end_col = ch + u32::try_from(spec.symbol.encode_utf16().count()).unwrap_or(1);
            let res = client.request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": uri },
                    "range": {
                        "start": { "line": line, "character": ch },
                        "end": { "line": line, "character": end_col }
                    },
                    "context": { "diagnostics": [] }
                }),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v) && value_matches_expect(v, expect))
        }
        "signature_help" => {
            let Ok((line, ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let res = client.request(
                "textDocument/signatureHelp",
                td_pos_params(&uri, line, ch),
                timeout,
            );
            eval_response(start, res, |v| {
                v.get("signatures")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
            })
        }
        "semantic_tokens" => {
            let res = client.request(
                "textDocument/semanticTokens/full",
                json!({ "textDocument": { "uri": uri } }),
                timeout,
            );
            eval_response(start, res, |v| {
                v.get("data")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
            })
        }
        "inlay_hints" => {
            let Ok((s_line, s_ch)) = resolve_anchor_utf16(text, &spec.anchor, &spec.symbol) else {
                return fail_outcome(start);
            };
            let (e_line, e_ch) = match (spec.end_anchor.as_deref(), spec.end_symbol.as_deref()) {
                (Some(ea), es) => {
                    resolve_anchor_utf16(text, ea, es.unwrap_or("")).unwrap_or((s_line + 1, 0))
                }
                _ => (s_line + 1, 0),
            };
            let res = client.request(
                "textDocument/inlayHint",
                json!({
                    "textDocument": { "uri": uri },
                    "range": {
                        "start": { "line": s_line, "character": s_ch },
                        "end": { "line": e_line, "character": e_ch }
                    }
                }),
                timeout,
            );
            eval_response(start, res, |v| !is_empty_result(v))
        }
        "formatting" => {
            let res = client.request(
                "textDocument/formatting",
                json!({
                    "textDocument": { "uri": uri },
                    "options": { "tabSize": 4, "insertSpaces": true }
                }),
                timeout,
            );
            eval_response(start, res, |v| !v.is_null())
        }
        _ => fail_outcome(start),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "edit probe dispatch passes LSP client, cached files, and timing context"
)]
fn execute_edit(
    client: &mut LspClient,
    caps: &ServerCaps,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
    open_uris: &BTreeMap<String, String>,
    op_id: &str,
    spec: &EditProbeSpec,
    timeout: Duration,
    start: Instant,
) -> OpOutcome {
    let Some(orig_text) = file_cache.get(&spec.file) else {
        return fail_outcome(start);
    };
    let Ok(uri) = resolve_uri(repo_dir, open_uris, &spec.file) else {
        return fail_outcome(start);
    };
    let Some(edited_text) = replace_anchored_once(orig_text, &spec.anchor, &spec.replace, &spec.with)
    else {
        return fail_outcome(start);
    };

    let prev_seq = client.diagnostics_seq();
    if client.change_file(&uri, orig_text, &edited_text).is_err() {
        return fail_outcome(start);
    }

    let hover_anchor = spec.hover_anchor.as_deref().unwrap_or(&spec.with);
    let hover_sym = spec.hover_symbol.as_deref().unwrap_or(&spec.symbol);
    let outcome = if op_id == "code_action_fix" {
        let Ok((line, ch)) = resolve_anchor_utf16(&edited_text, hover_anchor, hover_sym) else {
            let _ = client.change_file(&uri, &edited_text, orig_text);
            return fail_outcome(start);
        };
        let _ = client.wait_diagnostics_after(&uri, prev_seq, Duration::from_millis(500));
        let end_col = ch + u32::try_from(hover_sym.encode_utf16().count()).unwrap_or(1);
        let res = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": line, "character": ch },
                    "end": { "line": line, "character": end_col }
                },
                "context": { "diagnostics": [] }
            }),
            timeout,
        );
        eval_response(start, res, |v| {
            !is_empty_result(v) && value_matches_expect(v, spec.expect.as_deref())
        })
    } else if caps.hover {
        let Ok((line, ch)) = resolve_anchor_utf16(&edited_text, hover_anchor, hover_sym) else {
            let _ = client.change_file(&uri, &edited_text, orig_text);
            return fail_outcome(start);
        };
        let res = client.request(
            "textDocument/hover",
            td_pos_params(&uri, line, ch),
            timeout,
        );
        let _ = client.wait_diagnostics_after(&uri, prev_seq, Duration::from_millis(200));
        eval_response(start, res, |v| {
            !v.is_null() && value_matches_expect(v, spec.expect.as_deref())
        })
    } else {
        let res = client.request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": uri } }),
            timeout,
        );
        let _ = client.wait_diagnostics_after(&uri, prev_seq, Duration::from_millis(200));
        eval_response(start, res, |v| !is_empty_result(v))
    };

    // Always restore original in-memory buffer.
    let _ = client.change_file(&uri, &edited_text, orig_text);
    outcome
}

#[expect(
    clippy::too_many_arguments,
    reason = "completion probe dispatch passes LSP client, cached files, and timing context"
)]
fn execute_completion(
    client: &mut LspClient,
    repo_dir: &Path,
    file_cache: &BTreeMap<String, String>,
    open_uris: &BTreeMap<String, String>,
    resolve_top: bool,
    spec: &CompletionProbeSpec,
    timeout: Duration,
    start: Instant,
) -> OpOutcome {
    let Some(orig_text) = file_cache.get(&spec.file) else {
        return fail_outcome(start);
    };
    let Ok(uri) = resolve_uri(repo_dir, open_uris, &spec.file) else {
        return fail_outcome(start);
    };
    let Some((edited_text, replace_idx)) =
        replace_anchored_once_with_offset(orig_text, &spec.anchor, &spec.replace, &spec.with)
    else {
        return fail_outcome(start);
    };

    let Ok((line, ch)) = resolve_completion_cursor_utf16(
        &edited_text,
        replace_idx,
        &spec.with,
        &spec.cursor_after,
    ) else {
        return fail_outcome(start);
    };

    if client.change_file(&uri, orig_text, &edited_text).is_err() {
        return fail_outcome(start);
    }

    let context = match spec.trigger_character.as_deref() {
        Some(tc) => json!({ "triggerKind": 2, "triggerCharacter": tc }),
        None => json!({ "triggerKind": 1 }),
    };

    let comp_res = client.request(
        "textDocument/completion",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": ch },
            "context": context
        }),
        timeout,
    );

    let outcome = if resolve_top {
        match comp_res {
            Ok(val) => {
                let first_item = extract_completion_items(&val).first().copied().cloned();
                if let Some(item) = first_item {
                    let resolve_start = Instant::now();
                    let res = client.request("completionItem/resolve", item, timeout);
                    eval_response(resolve_start, res, |v| !v.is_null())
                } else {
                    OpOutcome {
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                        error: false,
                        hit: false,
                    }
                }
            }
            Err(_) => fail_outcome(start),
        }
    } else {
        eval_response(start, comp_res, |v| {
            completion_matches_expect(v, spec.expect.as_deref())
        })
    };

    // Always restore original in-memory buffer.
    let _ = client.change_file(&uri, &edited_text, orig_text);
    outcome
}

fn replace_anchored_once(text: &str, anchor: &str, replace: &str, with: &str) -> Option<String> {
    replace_anchored_once_with_offset(text, anchor, replace, with).map(|(out, _)| out)
}

fn replace_anchored_once_with_offset(
    text: &str,
    anchor: &str,
    replace: &str,
    with: &str,
) -> Option<(String, usize)> {
    let idx = if anchor.is_empty() {
        text.find(replace)?
    } else {
        let anchor_pos = text.find(anchor)?;
        let search_slice = text.get(anchor_pos..)?;
        if let Some(rel) = search_slice.find(replace) {
            anchor_pos + rel
        } else {
            text.find(replace)?
        }
    };
    let mut out = String::with_capacity(text.len() + with.len());
    out.push_str(text.get(..idx)?);
    out.push_str(with);
    out.push_str(text.get(idx + replace.len()..)?);
    Some((out, idx))
}

fn resolve_completion_cursor_utf16(
    edited_text: &str,
    replace_idx: usize,
    with_str: &str,
    cursor_after: &str,
) -> Result<(u32, u32), String> {
    if !cursor_after.is_empty()
        && let Some(rel) = with_str.find(cursor_after)
    {
        let cursor_byte = replace_idx + rel + cursor_after.len();
        let before = edited_text
            .get(..cursor_byte)
            .ok_or_else(|| "cursor byte offset out of bounds".to_string())?;
        let line_idx = before.bytes().filter(|&b| b == b'\n').count();
        let line_start = before.rfind('\n').map_or(0, |p| p + 1);
        let line_prefix = before
            .get(line_start..)
            .ok_or_else(|| "line prefix out of bounds".to_string())?;
        let utf16_col = line_prefix.encode_utf16().count();
        let line_u32 = u32::try_from(line_idx).map_err(|_| "line index overflow".to_string())?;
        let col_u32 =
            u32::try_from(utf16_col).map_err(|_| "utf16 column index overflow".to_string())?;
        return Ok((line_u32, col_u32));
    }
    resolve_cursor_after_utf16(edited_text, with_str, cursor_after)
}

fn resolve_uri(
    repo_dir: &Path,
    open_uris: &BTreeMap<String, String>,
    rel: &str,
) -> Result<String, String> {
    if let Some(uri) = open_uris.get(rel) {
        return Ok(uri.clone());
    }
    path_to_file_uri(&repo_dir.join(rel))
}

fn td_pos_params(uri: &str, line: u32, ch: u32) -> Value {
    json!({
        "textDocument": { "uri": uri },
        "position": { "line": line, "character": ch }
    })
}

fn fail_outcome(start: Instant) -> OpOutcome {
    OpOutcome {
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        error: true,
        hit: false,
    }
}

fn eval_response<F>(
    start: Instant,
    res: Result<Value, client::RequestError>,
    check_hit: F,
) -> OpOutcome
where
    F: FnOnce(&Value) -> bool,
{
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    match res {
        Ok(val) => OpOutcome {
            elapsed_ms,
            error: false,
            hit: check_hit(&val),
        },
        Err(_) => OpOutcome {
            elapsed_ms,
            error: true,
            hit: false,
        },
    }
}

pub(super) fn is_empty_result(val: &Value) -> bool {
    match val {
        Value::Null => true,
        Value::Array(arr) => arr.is_empty(),
        Value::Object(obj) => obj.is_empty(),
        _ => false,
    }
}

fn value_matches_expect(val: &Value, expect: Option<&str>) -> bool {
    let Some(exp) = expect else {
        return true;
    };
    if exp.is_empty() {
        return true;
    }
    val.to_string().contains(exp)
}

fn has_workspace_edits(val: &Value) -> bool {
    let has_changes = val
        .get("changes")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty());
    let has_doc_changes = val
        .get("documentChanges")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    has_changes || has_doc_changes
}

fn extract_completion_items(val: &Value) -> Vec<&Value> {
    if let Some(arr) = val.as_array() {
        return arr.iter().collect();
    }
    if let Some(arr) = val.get("items").and_then(Value::as_array) {
        return arr.iter().collect();
    }
    Vec::new()
}

fn completion_matches_expect(val: &Value, expect: Option<&str>) -> bool {
    let items = extract_completion_items(val);
    if items.is_empty() {
        return false;
    }
    let Some(exp) = expect else {
        return true;
    };
    if exp.is_empty() {
        return true;
    }
    items.iter().any(|item| {
        item.get("label")
            .and_then(Value::as_str)
            .is_some_and(|lbl| lbl.contains(exp))
    })
}
