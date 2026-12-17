use hir::{
    AccessCtx, DefDatabase, FileId, FileItemTree, MatchScore, TypeMatchScore, VisibleScope,
    VisibleTypeOrigin,
};

use super::{
    CompletionItem, CompletionItemKind, TextEdit,
    context::{ClassifiedContext, ModuleDirectiveKind},
    render::{MemberRenderOpts, format_sort_text, render_member_candidate},
    type_items::{keyword_item, push_nested_types_for_fqn, push_subpackages_and_package_types},
};

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
pub(super) fn collect_import_decl_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    is_static: bool,
    is_module: bool,
    target_path: &str,
    items: &mut Vec<CompletionItem>,
) {
    if is_module {
        let path_prefix = if target_path.is_empty() {
            String::new()
        } else {
            format!("{target_path}.")
        };
        for mod_name in scope.visible_jpms_modules() {
            let candidate_text = if path_prefix.is_empty() {
                mod_name.as_str()
            } else if let Some(rest) = mod_name.strip_prefix(&path_prefix) {
                rest
            } else {
                continue;
            };
            let Some(ms) = hir::match_identifier(&classified.prefix, candidate_text) else {
                continue;
            };
            items.push(CompletionItem {
                label: candidate_text.to_string(),
                label_detail: None,
                label_description: (!path_prefix.is_empty()).then(|| mod_name.to_string()),
                detail: Some(format!("module {mod_name}")),
                kind: CompletionItemKind::Module,
                lookup_filter: None,
                sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, candidate_text),
                plain_edit: TextEdit {
                    range: classified.replace_range,
                    new_text: candidate_text.to_string(),
                },
                snippet_edit: None,
                additional_edits: Vec::new(),
                deprecated: false,
                resolve_target: None,
            });
        }
        return;
    }

    if is_static {
        let res = hir::collect_static_import_path_candidates(db, file_id, target_path, offset);
        for cand in &res.members {
            let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
                continue;
            };
            items.push(render_member_candidate(
                cand,
                MemberRenderOpts {
                    replace_range: classified.replace_range,
                    has_following_lparen: true,
                    emit_parens: false,
                    tier: 4,
                    type_score: TypeMatchScore::Neutral,
                    match_score: ms,
                    origin_score: 0,
                },
            ));
        }
        push_subpackages_and_package_types(
            db,
            scope,
            &res.subpackages,
            &res.package_types,
            &classified.prefix,
            classified.replace_range,
            items,
        );
        if classified.prefix.is_empty() && !target_path.is_empty() {
            items.push(keyword_item(
                "*",
                classified.replace_range,
                6,
                TypeMatchScore::Neutral,
                MatchScore::ExactPrefix,
                0,
            ));
        }
        return;
    }

    if target_path.is_empty() {
        for kw in ["static", "module"] {
            if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
                items.push(keyword_item(
                    kw,
                    classified.replace_range,
                    6,
                    TypeMatchScore::Neutral,
                    ms,
                    0,
                ));
            }
        }
    }

    let (subpackages, raw_types) = scope.visible_subpackages_and_types(db, file_tree, target_path);
    let accessible_types: Vec<VisibleTypeOrigin> = raw_types
        .into_iter()
        .filter(|orig| access.is_visible_type_accessible(db, scope, orig))
        .collect();
    push_subpackages_and_package_types(
        db,
        scope,
        &subpackages,
        &accessible_types,
        &classified.prefix,
        classified.replace_range,
        items,
    );

    // Also support nested types under an outer type path (e.g. `import java.util.Map.<cursor>`).
    if !target_path.is_empty() {
        push_nested_types_for_fqn(
            db,
            file_tree,
            scope,
            access,
            target_path,
            &classified.prefix,
            classified.replace_range,
            None,
            items,
        );
    }

    if classified.prefix.is_empty() && !target_path.is_empty() {
        items.push(keyword_item(
            "*",
            classified.replace_range,
            6,
            TypeMatchScore::Neutral,
            MatchScore::ExactPrefix,
            0,
        ));
    }
}

pub(super) fn collect_module_directive_items(
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    classified: &ClassifiedContext,
    directive: ModuleDirectiveKind,
    dotted_prefix: &str,
    items: &mut Vec<CompletionItem>,
) {
    match directive {
        ModuleDirectiveKind::Requires => {
            if dotted_prefix.is_empty() {
                for kw in ["transitive", "static"] {
                    if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
                        items.push(keyword_item(
                            kw,
                            classified.replace_range,
                            6,
                            TypeMatchScore::Neutral,
                            ms,
                            0,
                        ));
                    }
                }
            }
            for mod_name in scope.visible_jpms_modules() {
                let candidate_text = if dotted_prefix.is_empty() {
                    mod_name.as_str()
                } else if let Some(rest) = mod_name.strip_prefix(dotted_prefix) {
                    rest
                } else {
                    continue;
                };
                let Some(ms) = hir::match_identifier(&classified.prefix, candidate_text) else {
                    continue;
                };
                items.push(CompletionItem {
                    label: candidate_text.to_string(),
                    label_detail: None,
                    label_description: (!dotted_prefix.is_empty()).then(|| mod_name.to_string()),
                    detail: Some(format!("module {mod_name}")),
                    kind: CompletionItemKind::Module,
                    lookup_filter: None,
                    sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, candidate_text),
                    plain_edit: TextEdit {
                        range: classified.replace_range,
                        new_text: candidate_text.to_string(),
                    },
                    snippet_edit: None,
                    additional_edits: Vec::new(),
                    deprecated: false,
                    resolve_target: None,
                });
            }
        }
        ModuleDirectiveKind::ExportsOrOpens => {
            for pkg in scope.own_module_packages(file_tree) {
                let candidate_text = if dotted_prefix.is_empty() {
                    pkg.as_str()
                } else if let Some(rest) = pkg.strip_prefix(dotted_prefix) {
                    rest
                } else {
                    continue;
                };
                let Some(ms) = hir::match_identifier(&classified.prefix, candidate_text) else {
                    continue;
                };
                items.push(CompletionItem {
                    label: candidate_text.to_string(),
                    label_detail: None,
                    label_description: (!dotted_prefix.is_empty()).then(|| pkg.clone()),
                    detail: Some(format!("package {pkg}")),
                    kind: CompletionItemKind::Module,
                    lookup_filter: None,
                    sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, candidate_text),
                    plain_edit: TextEdit {
                        range: classified.replace_range,
                        new_text: candidate_text.to_string(),
                    },
                    snippet_edit: None,
                    additional_edits: Vec::new(),
                    deprecated: false,
                    resolve_target: None,
                });
            }
        }
        ModuleDirectiveKind::Other => {}
    }
}

pub(super) fn collect_module_body_items(
    classified: &ClassifiedContext,
    items: &mut Vec<CompletionItem>,
) {
    for kw in ["requires", "exports", "opens", "uses", "provides"] {
        if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
            items.push(keyword_item(
                kw,
                classified.replace_range,
                6,
                TypeMatchScore::Neutral,
                ms,
                0,
            ));
        }
    }
}
