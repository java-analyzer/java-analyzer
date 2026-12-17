use std::{collections::HashMap, fs};

use ide::{Cancellable, Release, normalize_rel_path};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, CodeActionResponse,
    Diagnostic, NumberOrString, Position, Range, WorkspaceEdit,
};

use crate::{
    convert::{
        path_to_uri, text_range_to_range, text_range_to_range_with_index, uri_to_path,
    },
    workspace_config::{
        BuildToolKind, Conflict, DetectedBuildSpec, DetectedVersionSpec, ExplicitConfig,
        WorkspaceProbe, build_tool_name, is_reconcilable_version_source, parse_config_toml,
        plan_version_reconciliation, render_minimal_toml,
    },
};

use super::state::{
    CODE_BUILD_TOOL_CONFLICT, CODE_PACKAGE_MISMATCH, CODE_RELEASE_CONFLICT, GlobalStateSnapshot,
};

fn pos_le(a: Position, b: Position) -> bool {
    (a.line, a.character) <= (b.line, b.character)
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    pos_le(a.start, b.end) && pos_le(b.start, a.end)
}

fn matches_diagnostic(diag: &Diagnostic, code: &str, msg_prefix: &str) -> bool {
    diag.code.as_ref().is_some_and(|c| match c {
        NumberOrString::String(s) => s == code,
        NumberOrString::Number(_) => false,
    }) || diag.message.starts_with(msg_prefix)
}

fn filter_matching_diagnostics(
    diags: &[Diagnostic],
    code: &str,
    msg_prefix: &str,
) -> Vec<Diagnostic> {
    diags
        .iter()
        .filter(|d| matches_diagnostic(d, code, msg_prefix))
        .cloned()
        .collect()
}

fn quickfix_wanted(params: &CodeActionParams) -> bool {
    match &params.context.only {
        Some(only) if !only.is_empty() => only
            .iter()
            .any(|kind| CodeActionKind::QUICKFIX.as_str().starts_with(kind.as_str())),
        _ => true,
    }
}

#[expect(
    clippy::mutable_key_type,
    reason = "lsp_types::WorkspaceEdit::changes requires HashMap<Uri, Vec<TextEdit>>"
)]
fn changes_workspace_edit(
    entries: impl IntoIterator<Item = (lsp_types::Uri, Vec<lsp_types::TextEdit>)>,
) -> WorkspaceEdit {
    let changes: HashMap<lsp_types::Uri, Vec<lsp_types::TextEdit>> = entries.into_iter().collect();
    WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    }
}

impl GlobalStateSnapshot {
    pub(super) fn code_actions(
        &self,
        params: CodeActionParams,
    ) -> Cancellable<Option<CodeActionResponse>> {
        if !quickfix_wanted(&params) {
            return Ok(Some(Vec::new()));
        }
        let Some(&file_id) = self.files.get(&params.text_document.uri) else {
            return Ok(Some(Vec::new()));
        };
        let Some(probe) = self.workspace_probe.as_deref() else {
            return Ok(Some(Vec::new()));
        };

        let ctx_diags = &params.context.diagnostics;
        let has_ctx = !ctx_diags.is_empty();
        let pkg_diags = filter_matching_diagnostics(
            ctx_diags,
            CODE_PACKAGE_MISMATCH,
            "declared package '",
        );
        let rel_diags = filter_matching_diagnostics(
            ctx_diags,
            CODE_RELEASE_CONFLICT,
            "Conflicting Java release specifications",
        );
        let build_diags = filter_matching_diagnostics(
            ctx_diags,
            CODE_BUILD_TOOL_CONFLICT,
            "Conflicting build tool manifests",
        );

        let mut actions: CodeActionResponse = Vec::new();

        if (!has_ctx || !pkg_diags.is_empty())
            && let Some(action) = self.package_mismatch_code_action(
                probe,
                file_id,
                &params.text_document.uri,
                params.range,
                if has_ctx { Some(pkg_diags) } else { None },
            )?
        {
            actions.push(CodeActionOrCommand::CodeAction(action));
        }

        let conflict_in_range = ranges_overlap(params.range, Range::default());
        for conflict in &probe.conflicts {
            match conflict {
                Conflict::Release(specs)
                    if (!has_ctx && conflict_in_range) || (has_ctx && !rel_diags.is_empty()) =>
                {
                    let attached = if has_ctx {
                        Some(rel_diags.clone())
                    } else {
                        None
                    };
                    self.push_release_conflict_actions(probe, specs, attached, &mut actions);
                }
                Conflict::BuildTool(specs)
                    if (!has_ctx && conflict_in_range) || (has_ctx && !build_diags.is_empty()) =>
                {
                    let attached = if has_ctx {
                        Some(build_diags.clone())
                    } else {
                        None
                    };
                    self.push_build_tool_conflict_actions(probe, specs, attached, &mut actions);
                }
                _ => {}
            }
        }

        Ok(Some(actions))
    }

    fn package_mismatch_code_action(
        &self,
        probe: &WorkspaceProbe,
        file_id: ide::FileId,
        uri: &lsp_types::Uri,
        requested_range: Range,
        attached_diags: Option<Vec<Diagnostic>>,
    ) -> Cancellable<Option<CodeAction>> {
        let Some(file_path) = uri_to_path(uri) else {
            return Ok(None);
        };
        let Ok(rel) = file_path.strip_prefix(&probe.workspace_dir) else {
            return Ok(None);
        };
        let norm = normalize_rel_path(&rel.to_string_lossy());
        let Some(fix) = self
            .analysis
            .package_mismatch_fix(file_id, &probe.layout, &norm)?
        else {
            return Ok(None);
        };

        let text = self.analysis.file_text(file_id)?;
        let index = self.line_index(file_id, &text);
        if attached_diags.is_none() {
            let diag_range = text_range_to_range_with_index(
                &index,
                &text,
                fix.diagnostic_range.start().into(),
                fix.diagnostic_range.end().into(),
            );
            if !ranges_overlap(requested_range, diag_range) {
                return Ok(None);
            }
        }

        let edit_range = text_range_to_range_with_index(
            &index,
            &text,
            fix.edit.range.start().into(),
            fix.edit.range.end().into(),
        );
        let edit = changes_workspace_edit([(
            uri.clone(),
            vec![lsp_types::TextEdit {
                range: edit_range,
                new_text: fix.edit.new_text,
            }],
        )]);
        Ok(Some(CodeAction {
            title: fix.title,
            kind: Some(CodeActionKind::QUICKFIX),
            diagnostics: attached_diags,
            is_preferred: Some(true),
            edit: Some(edit),
            ..Default::default()
        }))
    }

    fn push_release_conflict_actions(
        &self,
        probe: &WorkspaceProbe,
        specs: &[DetectedVersionSpec],
        attached_diags: Option<Vec<Diagnostic>>,
        out: &mut CodeActionResponse,
    ) {
        let target = probe.resolved_level.release;

        let mut distinct_releases: Vec<Release> = Vec::new();
        for spec in specs {
            if !distinct_releases.contains(&spec.release) {
                distinct_releases.push(spec.release);
            }
        }
        distinct_releases.sort_by_key(|r| std::cmp::Reverse(r.number()));

        let mut reconcilable_plans = Vec::new();
        for &rel in &distinct_releases {
            let all_reconcilable = specs
                .iter()
                .all(|s| s.release == rel || is_reconcilable_version_source(&s.source));
            if !all_reconcilable {
                continue;
            }
            let edits = plan_version_reconciliation(&probe.workspace_dir, rel);
            if !edits.is_empty() {
                reconcilable_plans.push((rel, edits));
            }
        }

        let preferred_release = if reconcilable_plans.iter().any(|(r, _)| *r == target) {
            Some(target)
        } else {
            reconcilable_plans.first().map(|(r, _)| *r)
        };

        for (rel, planned_edits) in reconcilable_plans {
            let entries: Vec<(lsp_types::Uri, Vec<lsp_types::TextEdit>)> = planned_edits
                .into_iter()
                .filter_map(|planned| {
                    let file_uri = path_to_uri(&planned.path)?;
                    let old_text = self
                        .files
                        .get(&file_uri)
                        .and_then(|&id| self.analysis.file_text(id).ok())
                        .map(|arc| arc.to_string())
                        .unwrap_or(planned.old_content);
                    let range = text_range_to_range(&old_text, 0, old_text.len() as u32);
                    Some((
                        file_uri,
                        vec![lsp_types::TextEdit {
                            range,
                            new_text: planned.new_content,
                        }],
                    ))
                })
                .collect();
            if !entries.is_empty() {
                out.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("Reconcile external version files to Java {}", rel.number()),
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: attached_diags.clone(),
                    is_preferred: (Some(rel) == preferred_release).then_some(true),
                    edit: Some(changes_workspace_edit(entries)),
                    ..Default::default()
                }));
            }
        }

        if let Some(edit) = self.toml_override_edit(probe, |cfg| {
            cfg.release = Some(target);
        }) {
            out.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: format!("Set `release = {}` in .java-analyzer.toml", target.number()),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: attached_diags,
                edit: Some(edit),
                ..Default::default()
            }));
        }
    }

    fn push_build_tool_conflict_actions(
        &self,
        probe: &WorkspaceProbe,
        specs: &[DetectedBuildSpec],
        attached_diags: Option<Vec<Diagnostic>>,
        out: &mut CodeActionResponse,
    ) {
        let mut kinds: Vec<BuildToolKind> = Vec::new();
        for spec in specs {
            if !kinds.contains(&spec.kind) {
                kinds.push(spec.kind);
            }
        }
        for kind in kinds {
            let name = build_tool_name(kind);
            if let Some(edit) = self.toml_override_edit(probe, |cfg| {
                cfg.build = Some(kind);
            }) {
                out.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("Set `build = \"{name}\"` in .java-analyzer.toml"),
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: attached_diags.clone(),
                    edit: Some(edit),
                    ..Default::default()
                }));
            }
        }
    }

    fn toml_override_edit(
        &self,
        probe: &WorkspaceProbe,
        mutate: impl FnOnce(&mut ExplicitConfig),
    ) -> Option<WorkspaceEdit> {
        let config_path = probe
            .config_file
            .clone()
            .unwrap_or_else(|| probe.workspace_dir.join(".java-analyzer.toml"));
        let config_uri = path_to_uri(&config_path)?;
        let existing_text = self
            .files
            .get(&config_uri)
            .and_then(|&id| self.analysis.file_text(id).ok())
            .map(|arc| arc.to_string())
            .or_else(|| fs::read_to_string(&config_path).ok())
            .unwrap_or_default();

        let mut desired = if existing_text.is_empty() {
            ExplicitConfig::default()
        } else {
            parse_config_toml(&existing_text)
        };
        mutate(&mut desired);

        let new_text = render_minimal_toml(probe, &desired);
        if new_text == existing_text {
            return None;
        }
        let range = text_range_to_range(&existing_text, 0, existing_text.len() as u32);
        Some(changes_workspace_edit([(
            config_uri,
            vec![lsp_types::TextEdit { range, new_text }],
        )]))
    }
}
