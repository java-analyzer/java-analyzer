mod context;
mod import_edit;
mod render;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use hir::{
    AccessCtx, AstId, BinaryOrigin, BinaryTarget, DefDatabase, FileId, FileItemTree,
    InScopeTypeCandidate, InScopeTypeOrigin, LocalKind, MatchScore, MemberKind, PrimitiveType,
    SmolStr, Ty, TypeKind, TypeMatchScore, VisibleScope, VisibleTypeOrigin,
};
use syntax::{SyntaxNode, TextRange, TextSize, syntax_kind::SyntaxKind::*};

use self::{
    context::{
        ClassifiedContext, CompletionContext, ModuleDirectiveKind, TypeClauseConstraint,
        classify_completion_context, enclosing_type_kind_for_body,
    },
    import_edit::{AutoImportPlan, compute_auto_import_edit},
    render::{
        MemberRenderOpts, format_sort_text, render_member_candidate, render_override_candidate,
        type_kind_to_completion_kind,
    },
};
use crate::binary;

const MAX_UNIMPORTED_TYPES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionItemKind {
    Method,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Enum,
    EnumMember,
    Struct,   // Record
    Module,   // Package / JPMS module
    Property, // Record component
    TypeParameter,
    Keyword,
    Snippet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: TextRange,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResolveTarget {
    pub workspace_decl: Option<(FileId, AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub label_detail: Option<String>,
    pub label_description: Option<String>,
    pub detail: Option<String>,
    pub kind: CompletionItemKind,
    pub lookup_filter: Option<String>,
    pub sort_text: String,
    pub plain_edit: TextEdit,
    pub snippet_edit: Option<TextEdit>,
    pub additional_edits: Vec<TextEdit>,
    pub deprecated: bool,
    pub resolve_target: Option<CompletionResolveTarget>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionList {
    pub is_incomplete: bool,
    pub items: Vec<CompletionItem>,
}

#[must_use]
pub fn completions(db: &dyn DefDatabase, file_id: FileId, offset: u32) -> Option<CompletionList> {
    let text = db.file_text(file_id);
    let root = db.syntax_tree(file_id);
    let classified = classify_completion_context(&root, &text, offset)?;

    let file_tree = db.file_item_tree(file_id);
    let scope = VisibleScope::for_file(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);

    let mut items = Vec::new();
    let mut is_incomplete = false;

    match &classified.kind {
        CompletionContext::ImportDecl {
            is_static,
            is_module,
            target_path,
        } => {
            collect_import_decl_items(
                db,
                file_id,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                *is_static,
                *is_module,
                target_path,
                &mut items,
            );
        }
        CompletionContext::ModuleDirective {
            directive,
            dotted_prefix,
        } => {
            collect_module_directive_items(
                &file_tree,
                &scope,
                &classified,
                *directive,
                dotted_prefix,
                &mut items,
            );
        }
        CompletionContext::ModuleBody => {
            for kw in ["requires", "exports", "opens", "uses", "provides"] {
                if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
                    items.push(keyword_item(kw, classified.replace_range, 6, TypeMatchScore::Neutral, ms, 0));
                }
            }
        }
        CompletionContext::DotAccess { receiver } => {
            let expected_ty = expected_type_with_fallback(db, file_id, &root, offset);
            let res = hir::collect_dot_candidates(db, file_id, receiver, offset);
            for cand in &res.members {
                let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
                    continue;
                };
                let tier = if cand.inheritance_depth == 0 { 2 } else { 3 };
                let origin_score = if cand.inheritance_depth == 0 {
                    0
                } else if cand.is_java_lang_object {
                    9
                } else {
                    u8::try_from(cand.inheritance_depth).unwrap_or(8).min(8)
                };
                let type_score =
                    hir::score_expected_type(db, file_id, &cand.ty, expected_ty.as_ref());
                items.push(render_member_candidate(
                    cand,
                    MemberRenderOpts {
                        replace_range: classified.replace_range,
                        has_following_lparen: classified.has_following_lparen,
                        emit_parens: true,
                        tier,
                        type_score,
                        match_score: ms,
                        origin_score,
                    },
                ));
            }
            push_subpackages_and_package_types(
                db,
                &scope,
                &res.subpackages,
                &res.package_types,
                &classified.prefix,
                classified.replace_range,
                &mut items,
            );
        }
        CompletionContext::QualifiedTypePath {
            segments,
            for_new_expr,
            for_annotation,
        } => {
            collect_qualified_type_path_items(
                db,
                &file_tree,
                &scope,
                &access,
                &classified,
                segments,
                *for_new_expr,
                *for_annotation,
                &mut items,
            );
        }
        CompletionContext::MethodRef { qualifier } => {
            let expected_ty = expected_type_with_fallback(db, file_id, &root, offset);
            let res = hir::collect_method_ref_candidates(db, file_id, qualifier, offset);
            if res.offers_new
                && let Some(ms) = hir::match_identifier(&classified.prefix, "new")
            {
                items.push(CompletionItem {
                    label: "new".to_string(),
                    label_detail: Some("()".to_string()),
                    label_description: None,
                    detail: Some("constructor reference".to_string()),
                    kind: CompletionItemKind::Constructor,
                    lookup_filter: None,
                    sort_text: format_sort_text(2, TypeMatchScore::Neutral, ms, 0, "new"),
                    plain_edit: TextEdit {
                        range: classified.replace_range,
                        new_text: "new".to_string(),
                    },
                    snippet_edit: None,
                    additional_edits: Vec::new(),
                    deprecated: false,
                    resolve_target: None,
                });
            }
            for cand in &res.methods {
                let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
                    continue;
                };
                let tier = if cand.inheritance_depth == 0 { 2 } else { 3 };
                let origin_score = if cand.inheritance_depth == 0 {
                    0
                } else if cand.is_java_lang_object {
                    9
                } else {
                    u8::try_from(cand.inheritance_depth).unwrap_or(8).min(8)
                };
                let type_score =
                    hir::score_expected_type(db, file_id, &cand.ty, expected_ty.as_ref());
                items.push(render_member_candidate(
                    cand,
                    MemberRenderOpts {
                        replace_range: classified.replace_range,
                        has_following_lparen: true,
                        emit_parens: false,
                        tier,
                        type_score,
                        match_score: ms,
                        origin_score,
                    },
                ));
            }
        }
        CompletionContext::Annotation => {
            is_incomplete = collect_annotation_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                &mut items,
            );
        }
        CompletionContext::NewExpr {
            new_expr,
            outer_receiver,
        } => {
            is_incomplete = collect_new_expr_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                new_expr,
                outer_receiver.as_ref(),
                &mut items,
            );
        }
        CompletionContext::TypePosition {
            constraint,
            allow_primitives,
            allow_void,
        } => {
            is_incomplete = collect_type_position_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                *constraint,
                *allow_primitives,
                *allow_void,
                &mut items,
            );
        }
        CompletionContext::ClassBodyMember {
            body_node,
            already_has_override,
            already_has_body_block,
            stub_replace_range,
        } => {
            is_incomplete = collect_class_body_member_items(
                db,
                file_id,
                &text,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                body_node,
                *already_has_override,
                *already_has_body_block,
                *stub_replace_range,
                &mut items,
            );
        }
        CompletionContext::UnqualifiedExprOrStmt => {
            is_incomplete = collect_unqualified_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                &mut items,
            );
        }
    }

    items.sort_by(|a, b| {
        a.sort_text
            .cmp(&b.sort_text)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.detail.cmp(&b.detail))
    });

    Some(CompletionList {
        is_incomplete,
        items,
    })
}

#[must_use]
pub fn resolve_completion_doc(
    db: &dyn DefDatabase,
    file_id: FileId,
    ast_id: AstId,
) -> Option<String> {
    let ast_range = db.ast_id_map(file_id).get(ast_id)?;
    let root = db.syntax_tree(file_id);
    let covering = root.covering_element(ast_range.full_range);
    let start_node = match covering {
        syntax::SyntaxElement::Node(n) => n,
        syntax::SyntaxElement::Token(t) => t.parent()?,
    };
    let mut decl_node = start_node
        .ancestors()
        .filter(|n| n.kind() != SOURCE_FILE && n.text_range() == ast_range.full_range)
        .last()?;
    if decl_node.kind() == VARIABLE_DECLARATOR
        && let Some(parent) = decl_node.parent()
        && parent.kind() == FIELD_DECL
    {
        decl_node = parent;
    }
    let raw_comment = binary::find_leading_doc_comment(&decl_node)?;
    binary::format_source_javadoc(&raw_comment)
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_import_decl_items(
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

fn collect_module_directive_items(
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

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_qualified_type_path_items(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    classified: &ClassifiedContext,
    segments: &[String],
    for_new_expr: bool,
    for_annotation: bool,
    items: &mut Vec<CompletionItem>,
) {
    let target_path = segments.join(".");
    let (subpackages, raw_types) = scope.visible_subpackages_and_types(db, file_tree, &target_path);
    let accessible_types: Vec<VisibleTypeOrigin> = raw_types
        .into_iter()
        .filter(|orig| access.is_visible_type_accessible(db, scope, orig))
        .filter(|orig| {
            let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
                return true;
            };
            if for_annotation {
                meta.kind == TypeKind::Annotation
            } else if for_new_expr {
                is_instantiable_kind(meta.kind)
            } else {
                true
            }
        })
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

    let kind_filter = if for_annotation {
        Some(TypeKind::Annotation)
    } else {
        None
    };
    push_nested_types_for_fqn(
        db,
        file_tree,
        scope,
        access,
        &target_path,
        &classified.prefix,
        classified.replace_range,
        kind_filter,
        items,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_annotation_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let in_scope = hir::collect_in_scope_types(db, file_id, offset);
    let in_scope_map = build_in_scope_map(&in_scope);
    let mut emitted_fqns = BTreeSet::new();

    for cand in &in_scope {
        if cand.kind != Some(TypeKind::Annotation) {
            continue;
        }
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.simple_name) else {
            continue;
        };
        emitted_fqns.insert(cand.fqn.clone());
        items.push(render_in_scope_type_item(
            cand,
            classified.replace_range,
            TypeMatchScore::Neutral,
            ms,
        ));
    }

    let (unimported, truncated) = scope.matching_visible_types(
        db,
        file_tree,
        &classified.prefix,
        MAX_UNIMPORTED_TYPES,
    );
    for (orig, ms) in unimported {
        if emitted_fqns.contains(orig.fqn()) {
            continue;
        }
        if !access.is_visible_type_accessible(db, scope, &orig) {
            continue;
        }
        let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
            continue;
        };
        if meta.kind != TypeKind::Annotation {
            continue;
        }
        emitted_fqns.insert(orig.fqn().to_string());
        items.push(render_unimported_type_item(
            db,
            root,
            file_tree,
            scope,
            &orig,
            &meta,
            &in_scope_map,
            classified.replace_range,
            TypeMatchScore::Neutral,
            ms,
            0,
            false,
            classified.has_following_lparen,
            classified.has_following_langle,
        ));
    }

    truncated
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_new_expr_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    new_expr: &SyntaxNode,
    outer_receiver: Option<&SyntaxNode>,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let expected_ty = hir::expected_type_for_node(db, file_id, new_expr)
        .or_else(|| expected_type_with_fallback(db, file_id, root, offset));

    if let Some(outer_expr) = outer_receiver {
        let outer_ty = hir::infer_expr_ty(db, file_id, outer_expr, None);
        if let Some(outer_fqn) = outer_ty.erased_fqn() {
            push_nested_types_for_fqn(
                db,
                file_tree,
                scope,
                access,
                outer_fqn,
                &classified.prefix,
                classified.replace_range,
                None,
                items,
            );
        }
        return false;
    }

    let in_scope = hir::collect_in_scope_types(db, file_id, offset);
    let in_scope_map = build_in_scope_map(&in_scope);
    let mut emitted_fqns = BTreeSet::new();

    for cand in &in_scope {
        let Some(kind) = cand.kind else {
            continue;
        };
        if !is_instantiable_kind(kind) {
            continue;
        }
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.simple_name) else {
            continue;
        };
        emitted_fqns.insert(cand.fqn.clone());
        let type_score = score_type_candidate(db, file_id, &cand.fqn, expected_ty.as_ref());
        let meta = type_meta_for_fqn(db, file_tree, scope, &cand.fqn);
        items.push(render_new_expr_in_scope_item(
            cand,
            meta.as_ref(),
            classified,
            type_score,
            ms,
        ));
    }

    // Primitive types for `new int[...]` array creation.
    for prim in all_non_void_primitives() {
        let kw = prim.keyword();
        if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
            items.push(keyword_item(
                kw,
                classified.replace_range,
                6,
                TypeMatchScore::Neutral,
                ms,
                1,
            ));
        }
    }

    let (unimported, truncated) = scope.matching_visible_types(
        db,
        file_tree,
        &classified.prefix,
        MAX_UNIMPORTED_TYPES,
    );
    for (orig, ms) in unimported {
        if emitted_fqns.contains(orig.fqn()) {
            continue;
        }
        if !access.is_visible_type_accessible(db, scope, &orig) {
            continue;
        }
        let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
            continue;
        };
        if !is_instantiable_kind(meta.kind) {
            continue;
        }
        emitted_fqns.insert(orig.fqn().to_string());
        let type_score = score_type_candidate(db, file_id, orig.fqn(), expected_ty.as_ref());
        let origin_score = if meta.is_abstract || meta.kind == TypeKind::Interface {
            1
        } else {
            0
        };
        items.push(render_unimported_type_item(
            db,
            root,
            file_tree,
            scope,
            &orig,
            &meta,
            &in_scope_map,
            classified.replace_range,
            type_score,
            ms,
            origin_score,
            true,
            classified.has_following_lparen,
            classified.has_following_langle,
        ));
    }

    truncated
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_type_position_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    constraint: TypeClauseConstraint,
    allow_primitives: bool,
    allow_void: bool,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let in_scope = hir::collect_in_scope_types(db, file_id, offset);
    let in_scope_map = build_in_scope_map(&in_scope);
    let mut emitted_fqns = BTreeSet::new();

    for cand in &in_scope {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.simple_name) else {
            continue;
        };
        if !matches_type_clause_constraint(db, file_id, file_tree, scope, &cand.fqn, cand.kind, constraint) {
            continue;
        }
        emitted_fqns.insert(cand.fqn.clone());
        items.push(render_in_scope_type_item(
            cand,
            classified.replace_range,
            TypeMatchScore::Neutral,
            ms,
        ));
    }

    if allow_primitives {
        for prim in all_non_void_primitives() {
            let kw = prim.keyword();
            if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
                items.push(keyword_item(
                    kw,
                    classified.replace_range,
                    6,
                    TypeMatchScore::Neutral,
                    ms,
                    1,
                ));
            }
        }
    }
    if allow_void && let Some(ms) = hir::match_identifier(&classified.prefix, "void") {
        items.push(keyword_item(
            "void",
            classified.replace_range,
            6,
            TypeMatchScore::Neutral,
            ms,
            1,
        ));
    }

    let (unimported, truncated) = scope.matching_visible_types(
        db,
        file_tree,
        &classified.prefix,
        MAX_UNIMPORTED_TYPES,
    );
    for (orig, ms) in unimported {
        if emitted_fqns.contains(orig.fqn()) {
            continue;
        }
        if !access.is_visible_type_accessible(db, scope, &orig) {
            continue;
        }
        let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
            continue;
        };
        if !matches_type_meta_constraint(db, file_id, orig.fqn(), &meta, constraint) {
            continue;
        }
        emitted_fqns.insert(orig.fqn().to_string());
        items.push(render_unimported_type_item(
            db,
            root,
            file_tree,
            scope,
            &orig,
            &meta,
            &in_scope_map,
            classified.replace_range,
            TypeMatchScore::Neutral,
            ms,
            0,
            false,
            classified.has_following_lparen,
            classified.has_following_langle,
        ));
    }

    truncated
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_class_body_member_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    text: &str,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    body_node: &SyntaxNode,
    already_has_override: bool,
    already_has_body_block: bool,
    stub_replace_range: TextRange,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let enclosing_kind = enclosing_type_kind_for_body(body_node);
    let overrides = hir::collect_override_candidates(db, file_id, body_node);
    for cand in &overrides {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
            continue;
        };
        items.push(render_override_candidate(
            cand,
            text,
            stub_replace_range,
            already_has_override,
            already_has_body_block,
            enclosing_kind,
            ms,
        ));
    }

    if already_has_override {
        return false;
    }

    const MEMBER_KEYWORDS: &[&str] = &[
        "public",
        "protected",
        "private",
        "static",
        "final",
        "abstract",
        "default",
        "synchronized",
        "native",
        "strictfp",
        "transient",
        "volatile",
        "sealed",
        "non-sealed",
        "void",
        "class",
        "interface",
        "enum",
        "record",
    ];
    for kw in MEMBER_KEYWORDS {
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
    for prim in all_non_void_primitives() {
        let kw = prim.keyword();
        if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
            items.push(keyword_item(
                kw,
                classified.replace_range,
                6,
                TypeMatchScore::Neutral,
                ms,
                1,
            ));
        }
    }

    let in_scope = hir::collect_in_scope_types(db, file_id, offset);
    let in_scope_map = build_in_scope_map(&in_scope);
    let mut emitted_fqns = BTreeSet::new();

    for cand in &in_scope {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.simple_name) else {
            continue;
        };
        emitted_fqns.insert(cand.fqn.clone());
        items.push(render_in_scope_type_item(
            cand,
            classified.replace_range,
            TypeMatchScore::Neutral,
            ms,
        ));
    }

    if should_query_unimported_in_expr(&classified.prefix) {
        let (unimported, truncated) = scope.matching_visible_types(
            db,
            file_tree,
            &classified.prefix,
            MAX_UNIMPORTED_TYPES,
        );
        for (orig, ms) in unimported {
            if emitted_fqns.contains(orig.fqn()) {
                continue;
            }
            if !access.is_visible_type_accessible(db, scope, &orig) {
                continue;
            }
            let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
                continue;
            };
            emitted_fqns.insert(orig.fqn().to_string());
            items.push(render_unimported_type_item(
                db,
                root,
                file_tree,
                scope,
                &orig,
                &meta,
                &in_scope_map,
                classified.replace_range,
                TypeMatchScore::Neutral,
                ms,
                0,
                false,
                classified.has_following_lparen,
                classified.has_following_langle,
            ));
        }
        return classified.prefix.len() < 2 || truncated;
    }

    classified.prefix.len() < 2
}

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
fn collect_unqualified_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    offset: u32,
    classified: &ClassifiedContext,
    items: &mut Vec<CompletionItem>,
) -> bool {
    let expected_ty = expected_type_with_fallback(db, file_id, root, offset);

    // 1. Lexical locals (tier 01).
    let locals = hir::collect_lexical_locals(db, file_id, offset);
    for local in &locals {
        let Some(ms) = hir::match_identifier(&classified.prefix, &local.name) else {
            continue;
        };
        let type_score = hir::score_expected_type(db, file_id, &local.ty, expected_ty.as_ref());
        let ty_str = if matches!(local.ty, Ty::Unknown | Ty::Void) {
            None
        } else {
            Some(local.ty.display_short())
        };
        let kind_desc = match local.kind {
            LocalKind::LocalVar => "local variable",
            LocalKind::Param => "parameter",
            LocalKind::LambdaParam => "lambda parameter",
            LocalKind::ForEachVar => "for-each variable",
            LocalKind::CatchParam => "catch parameter",
            LocalKind::ResourceVar => "resource variable",
            LocalKind::PatternVar => "pattern variable",
        };
        let detail = ty_str
            .as_ref()
            .map(|t| format!("{t} ({kind_desc})"))
            .or_else(|| Some(kind_desc.to_string()));
        let origin_score = u8::try_from(local.lexical_depth).unwrap_or(9).min(9);
        items.push(CompletionItem {
            label: local.name.to_string(),
            label_detail: None,
            label_description: ty_str,
            detail,
            kind: CompletionItemKind::Variable,
            lookup_filter: None,
            sort_text: format_sort_text(1, type_score, ms, origin_score, &local.name),
            plain_edit: TextEdit {
                range: classified.replace_range,
                new_text: local.name.to_string(),
            },
            snippet_edit: None,
            additional_edits: Vec::new(),
            deprecated: false,
            resolve_target: None,
        });
    }

    // 2. Direct & inherited enclosing members (tiers 02 / 03) and static imports (tier 04).
    let enc_and_static = hir::collect_enclosing_and_static_import_members(db, file_id, offset);
    for cand in &enc_and_static.enclosing_members {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
            continue;
        };
        let tier = if cand.inheritance_depth == 0 { 2 } else { 3 };
        let origin_score = if cand.inheritance_depth == 0 {
            0
        } else if cand.is_java_lang_object {
            9
        } else {
            u8::try_from(cand.inheritance_depth).unwrap_or(8).min(8)
        };
        let type_score = hir::score_expected_type(db, file_id, &cand.ty, expected_ty.as_ref());
        items.push(render_member_candidate(
            cand,
            MemberRenderOpts {
                replace_range: classified.replace_range,
                has_following_lparen: classified.has_following_lparen,
                emit_parens: true,
                tier,
                type_score,
                match_score: ms,
                origin_score,
            },
        ));
    }
    for cand in &enc_and_static.static_imported_members {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.name) else {
            continue;
        };
        let type_score = hir::score_expected_type(db, file_id, &cand.ty, expected_ty.as_ref());
        items.push(render_member_candidate(
            cand,
            MemberRenderOpts {
                replace_range: classified.replace_range,
                has_following_lparen: classified.has_following_lparen,
                emit_parens: true,
                tier: 4,
                type_score,
                match_score: ms,
                origin_score: 0,
            },
        ));
    }

    // 3. In-scope types (tier 05).
    let in_scope = hir::collect_in_scope_types(db, file_id, offset);
    let in_scope_map = build_in_scope_map(&in_scope);
    let mut emitted_fqns = BTreeSet::new();

    for cand in &in_scope {
        let Some(ms) = hir::match_identifier(&classified.prefix, &cand.simple_name) else {
            continue;
        };
        emitted_fqns.insert(cand.fqn.clone());
        let type_score = score_type_candidate(db, file_id, &cand.fqn, expected_ty.as_ref());
        items.push(render_in_scope_type_item(
            cand,
            classified.replace_range,
            type_score,
            ms,
        ));
    }

    // 4. Contextual keywords & primitives (tier 06).
    const EXPR_STMT_KEYWORDS: &[&str] = &[
        "return",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "default",
        "break",
        "continue",
        "try",
        "catch",
        "finally",
        "throw",
        "new",
        "var",
        "this",
        "super",
        "true",
        "false",
        "null",
        "instanceof",
        "yield",
        "assert",
        "synchronized",
    ];
    for kw in EXPR_STMT_KEYWORDS {
        let Some(ms) = hir::match_identifier(&classified.prefix, kw) else {
            continue;
        };
        let type_score = match *kw {
            "true" | "false" => hir::score_expected_type(
                db,
                file_id,
                &Ty::Primitive(PrimitiveType::Boolean),
                expected_ty.as_ref(),
            ),
            "null" => {
                hir::score_expected_type(db, file_id, &Ty::Null, expected_ty.as_ref())
            }
            _ => TypeMatchScore::Neutral,
        };
        items.push(keyword_item(
            kw,
            classified.replace_range,
            6,
            type_score,
            ms,
            0,
        ));
    }
    for prim in all_non_void_primitives() {
        let kw = prim.keyword();
        if let Some(ms) = hir::match_identifier(&classified.prefix, kw) {
            let type_score = hir::score_expected_type(
                db,
                file_id,
                &Ty::Primitive(prim),
                expected_ty.as_ref(),
            );
            items.push(keyword_item(
                kw,
                classified.replace_range,
                6,
                type_score,
                ms,
                1,
            ));
        }
    }
    if let Some(ms) = hir::match_identifier(&classified.prefix, "void") {
        items.push(keyword_item(
            "void",
            classified.replace_range,
            6,
            TypeMatchScore::Neutral,
            ms,
            1,
        ));
    }

    // 5. Unimported accessible types with auto-import (tiers 07 / 08 / 09).
    let mut is_incomplete = classified.prefix.len() < 2;
    if should_query_unimported_in_expr(&classified.prefix) {
        let (unimported, truncated) = scope.matching_visible_types(
            db,
            file_tree,
            &classified.prefix,
            MAX_UNIMPORTED_TYPES,
        );
        if truncated {
            is_incomplete = true;
        }
        for (orig, ms) in unimported {
            if emitted_fqns.contains(orig.fqn()) {
                continue;
            }
            if !access.is_visible_type_accessible(db, scope, &orig) {
                continue;
            }
            let Some(meta) = type_meta_for_fqn(db, file_tree, scope, orig.fqn()) else {
                continue;
            };
            emitted_fqns.insert(orig.fqn().to_string());
            let type_score = score_type_candidate(db, file_id, orig.fqn(), expected_ty.as_ref());
            items.push(render_unimported_type_item(
                db,
                root,
                file_tree,
                scope,
                &orig,
                &meta,
                &in_scope_map,
                classified.replace_range,
                type_score,
                ms,
                0,
                false,
                classified.has_following_lparen,
                classified.has_following_langle,
            ));
        }
    }

    is_incomplete
}

fn should_query_unimported_in_expr(prefix: &str) -> bool {
    prefix.len() >= 2
        || (prefix.len() == 1 && prefix.starts_with(|c: char| c.is_ascii_uppercase()))
}

fn expected_type_with_fallback(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    offset: u32,
) -> Option<Ty> {
    if let Some(ty) = hir::expected_type_at_offset(db, file_id, offset) {
        return Some(ty);
    }
    let offset_size = TextSize::from(offset);
    let mut cursor = if offset_size > TextSize::from(0) {
        root.token_at_offset(offset_size).left_biased()
    } else {
        None
    };
    while let Some(tok) = cursor {
        if tok.text_range().end() <= offset_size && !tok.kind().is_trivia() {
            if matches!(
                tok.kind(),
                RETURN_KW | THROW_KW | EQ | L_PAREN | COMMA | BANG | AMP2 | PIPE2 | ARROW
            ) {
                return hir::expected_type_at_offset(db, file_id, u32::from(tok.text_range().end()));
            }
            break;
        }
        cursor = tok.prev_token();
    }
    None
}

fn all_non_void_primitives() -> [PrimitiveType; 8] {
    [
        PrimitiveType::Boolean,
        PrimitiveType::Byte,
        PrimitiveType::Short,
        PrimitiveType::Int,
        PrimitiveType::Long,
        PrimitiveType::Char,
        PrimitiveType::Float,
        PrimitiveType::Double,
    ]
}

fn keyword_item(
    kw: &str,
    replace_range: TextRange,
    tier: u8,
    type_score: TypeMatchScore,
    match_score: MatchScore,
    origin_score: u8,
) -> CompletionItem {
    CompletionItem {
        label: kw.to_string(),
        label_detail: None,
        label_description: None,
        detail: None,
        kind: CompletionItemKind::Keyword,
        lookup_filter: None,
        sort_text: format_sort_text(tier, type_score, match_score, origin_score, kw),
        plain_edit: TextEdit {
            range: replace_range,
            new_text: kw.to_string(),
        },
        snippet_edit: None,
        additional_edits: Vec::new(),
        deprecated: false,
        resolve_target: None,
    }
}

fn push_subpackages_and_package_types(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    subpackages: &BTreeSet<SmolStr>,
    package_types: &[VisibleTypeOrigin],
    prefix: &str,
    replace_range: TextRange,
    items: &mut Vec<CompletionItem>,
) {
    for subpkg in subpackages {
        let Some(ms) = hir::match_identifier(prefix, subpkg) else {
            continue;
        };
        items.push(CompletionItem {
            label: subpkg.to_string(),
            label_detail: None,
            label_description: Some("package".to_string()),
            detail: Some(format!("package {subpkg}")),
            kind: CompletionItemKind::Module,
            lookup_filter: None,
            sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 1, subpkg),
            plain_edit: TextEdit {
                range: replace_range,
                new_text: subpkg.to_string(),
            },
            snippet_edit: None,
            additional_edits: Vec::new(),
            deprecated: false,
            resolve_target: None,
        });
    }

    for orig in package_types {
        let simple = orig.simple_name();
        let Some(ms) = hir::match_identifier(prefix, simple) else {
            continue;
        };
        let (kind, deprecated, resolve_target) = match orig {
            VisibleTypeOrigin::Workspace {
                file_id, type_id, ..
            } => {
                let tree = db.file_item_tree(*file_id);
                let ty = &tree.types[*type_id];
                (
                    type_kind_to_completion_kind(ty.kind),
                    ty.is_deprecated,
                    Some(CompletionResolveTarget {
                        workspace_decl: Some((*file_id, ty.ast_id)),
                        binary_target: None,
                    }),
                )
            }
            VisibleTypeOrigin::Binary { fqn, .. } => {
                if let Some(bin) = scope.get_binary_type(fqn) {
                    (
                        type_kind_to_completion_kind(bin.kind),
                        bin.is_deprecated,
                        Some(CompletionResolveTarget {
                            workspace_decl: None,
                            binary_target: Some(bin.to_target(None)),
                        }),
                    )
                } else {
                    (CompletionItemKind::Class, false, None)
                }
            }
        };
        items.push(CompletionItem {
            label: simple.to_string(),
            label_detail: None,
            label_description: (!orig.package().is_empty()).then(|| orig.package().to_string()),
            detail: Some(orig.fqn().to_string()),
            kind,
            lookup_filter: None,
            sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, simple),
            plain_edit: TextEdit {
                range: replace_range,
                new_text: simple.to_string(),
            },
            snippet_edit: None,
            additional_edits: Vec::new(),
            deprecated,
            resolve_target,
        });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper pushes accessible nested types of a qualified outer type"
)]
fn push_nested_types_for_fqn(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    owner_fqn: &str,
    prefix: &str,
    replace_range: TextRange,
    kind_filter: Option<TypeKind>,
    items: &mut Vec<CompletionItem>,
) {
    if let Some((fid, tid)) = scope.lookup_type_by_fqn(file_tree, owner_fqn) {
        let tree = if fid == file_tree.file_id {
            None
        } else {
            Some(db.file_item_tree(fid))
        };
        let tree_ref = tree.as_deref().unwrap_or(file_tree);
        for nested in &tree_ref.types[tid].nested_types {
            let nested_fqn = format!("{owner_fqn}.{nested}");
            let Some((nfid, ntid)) = scope.lookup_type_by_fqn(file_tree, &nested_fqn) else {
                continue;
            };
            if !access.is_workspace_type_accessible(db, scope, nfid, ntid) {
                continue;
            }
            let ntree = db.file_item_tree(nfid);
            let nty = &ntree.types[ntid];
            if kind_filter.is_some_and(|k| nty.kind != k) {
                continue;
            }
            let Some(ms) = hir::match_identifier(prefix, &nty.name) else {
                continue;
            };
            items.push(CompletionItem {
                label: nty.name.to_string(),
                label_detail: None,
                label_description: Some(owner_fqn.to_string()),
                detail: Some(nty.qualified_name.clone()),
                kind: type_kind_to_completion_kind(nty.kind),
                lookup_filter: None,
                sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, &nty.name),
                plain_edit: TextEdit {
                    range: replace_range,
                    new_text: nty.name.to_string(),
                },
                snippet_edit: None,
                additional_edits: Vec::new(),
                deprecated: nty.is_deprecated,
                resolve_target: Some(CompletionResolveTarget {
                    workspace_decl: Some((nfid, nty.ast_id)),
                    binary_target: None,
                }),
            });
        }
    } else if let Some(bin) = scope.get_binary_type(owner_fqn) {
        for nested in &bin.nested_types {
            let nested_fqn = format!("{owner_fqn}.{nested}");
            let Some(nbin) = scope.get_binary_type(&nested_fqn) else {
                continue;
            };
            if !access.is_binary_type_accessible(db, scope, nbin) {
                continue;
            }
            if kind_filter.is_some_and(|k| nbin.kind != k) {
                continue;
            }
            let Some(ms) = hir::match_identifier(prefix, &nbin.name) else {
                continue;
            };
            items.push(CompletionItem {
                label: nbin.name.to_string(),
                label_detail: None,
                label_description: Some(owner_fqn.to_string()),
                detail: Some(nbin.qualified_name.clone()),
                kind: type_kind_to_completion_kind(nbin.kind),
                lookup_filter: None,
                sort_text: format_sort_text(5, TypeMatchScore::Neutral, ms, 0, &nbin.name),
                plain_edit: TextEdit {
                    range: replace_range,
                    new_text: nbin.name.to_string(),
                },
                snippet_edit: None,
                additional_edits: Vec::new(),
                deprecated: nbin.is_deprecated,
                resolve_target: Some(CompletionResolveTarget {
                    workspace_decl: None,
                    binary_target: Some(nbin.to_target(None)),
                }),
            });
        }
    }
}

struct TypeMeta {
    kind: TypeKind,
    is_abstract: bool,
    is_final: bool,
    is_deprecated: bool,
    has_type_params: bool,
    has_zero_arg_ctor: bool,
    has_non_zero_arg_ctor: bool,
    workspace_decl: Option<(FileId, AstId)>,
    binary_target: Option<BinaryTarget>,
}

fn type_meta_for_fqn(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    fqn: &str,
) -> Option<TypeMeta> {
    if let Some((fid, tid)) = scope.lookup_type_by_fqn(file_tree, fqn) {
        let owned;
        let tree = if fid == file_tree.file_id {
            file_tree
        } else {
            owned = db.file_item_tree(fid);
            &owned
        };
        let ty = &tree.types[tid];
        let ctors: Vec<_> = ty
            .members
            .iter()
            .map(|&mid| &tree.members[mid])
            .filter(|m| m.kind == MemberKind::Constructor)
            .collect();
        let has_zero_arg_ctor = ctors.is_empty() || ctors.iter().any(|c| c.params.is_empty());
        let has_non_zero_arg_ctor = ctors.iter().any(|c| !c.params.is_empty());
        return Some(TypeMeta {
            kind: ty.kind,
            is_abstract: ty.is_abstract,
            is_final: ty.is_final,
            is_deprecated: ty.is_deprecated,
            has_type_params: !ty.type_params.is_empty(),
            has_zero_arg_ctor,
            has_non_zero_arg_ctor,
            workspace_decl: Some((fid, ty.ast_id)),
            binary_target: None,
        });
    }

    if let Some(bin) = scope.get_binary_type(fqn) {
        let ctors: Vec<_> = bin
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::Constructor)
            .collect();
        let has_zero_arg_ctor = ctors.is_empty() || ctors.iter().any(|c| c.params.is_empty());
        let has_non_zero_arg_ctor = ctors.iter().any(|c| !c.params.is_empty());
        return Some(TypeMeta {
            kind: bin.kind,
            is_abstract: bin.is_abstract,
            is_final: bin.is_final,
            is_deprecated: bin.is_deprecated,
            has_type_params: !bin.type_params.is_empty(),
            has_zero_arg_ctor,
            has_non_zero_arg_ctor,
            workspace_decl: None,
            binary_target: Some(bin.to_target(None)),
        });
    }

    None
}

fn is_instantiable_kind(kind: TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Class | TypeKind::Record | TypeKind::Interface
    )
}

fn matches_type_clause_constraint(
    db: &dyn DefDatabase,
    file_id: FileId,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    fqn: &str,
    cand_kind: Option<TypeKind>,
    constraint: TypeClauseConstraint,
) -> bool {
    if let Some(meta) = type_meta_for_fqn(db, file_tree, scope, fqn) {
        return matches_type_meta_constraint(db, file_id, fqn, &meta, constraint);
    }
    match constraint {
        TypeClauseConstraint::Any => true,
        TypeClauseConstraint::ExtendsClass => cand_kind == Some(TypeKind::Class),
        TypeClauseConstraint::InterfaceOnly => cand_kind == Some(TypeKind::Interface),
        TypeClauseConstraint::Permits => matches!(
            cand_kind,
            Some(TypeKind::Class | TypeKind::Interface | TypeKind::Record)
        ),
        TypeClauseConstraint::Throwable => {
            hir::score_expected_type(
                db,
                file_id,
                &Ty::raw_class(fqn),
                Some(&Ty::raw_class("java.lang.Throwable")),
            ) != TypeMatchScore::Neutral
        }
    }
}

fn matches_type_meta_constraint(
    db: &dyn DefDatabase,
    file_id: FileId,
    fqn: &str,
    meta: &TypeMeta,
    constraint: TypeClauseConstraint,
) -> bool {
    match constraint {
        TypeClauseConstraint::Any => true,
        TypeClauseConstraint::ExtendsClass => meta.kind == TypeKind::Class && !meta.is_final,
        TypeClauseConstraint::InterfaceOnly => meta.kind == TypeKind::Interface,
        TypeClauseConstraint::Permits => matches!(
            meta.kind,
            TypeKind::Class | TypeKind::Interface | TypeKind::Record
        ),
        TypeClauseConstraint::Throwable => {
            hir::score_expected_type(
                db,
                file_id,
                &Ty::raw_class(fqn),
                Some(&Ty::raw_class("java.lang.Throwable")),
            ) != TypeMatchScore::Neutral
        }
    }
}

fn build_in_scope_map(in_scope: &[InScopeTypeCandidate]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for cand in in_scope {
        map.entry(cand.simple_name.to_string())
            .or_insert_with(|| cand.fqn.clone());
    }
    map
}

fn score_type_candidate(
    db: &dyn DefDatabase,
    file_id: FileId,
    fqn: &str,
    expected_ty: Option<&Ty>,
) -> TypeMatchScore {
    let Some(expected) = expected_ty else {
        return TypeMatchScore::Neutral;
    };
    if !fqn.contains('.') {
        // Type parameter name (`T`, `E`, ...).
        let tv = Ty::TypeVar {
            name: SmolStr::new(fqn),
            bounds: Vec::new(),
            nullability: hir::Nullability::Unspecified,
        };
        return hir::score_expected_type(db, file_id, &tv, Some(expected));
    }
    hir::score_expected_type(db, file_id, &Ty::raw_class(fqn), Some(expected))
}

fn in_scope_origin_score(origin: InScopeTypeOrigin) -> u8 {
    match origin {
        InScopeTypeOrigin::TypeParam => 0,
        InScopeTypeOrigin::LocalType => 1,
        InScopeTypeOrigin::EnclosingOrNested => 2,
        InScopeTypeOrigin::SingleImport => 3,
        InScopeTypeOrigin::SamePackage => 4,
        InScopeTypeOrigin::JavaLang => 5,
        InScopeTypeOrigin::OnDemandImport => 6,
        InScopeTypeOrigin::ModuleImport => 7,
    }
}

fn render_in_scope_type_item(
    cand: &InScopeTypeCandidate,
    replace_range: TextRange,
    type_score: TypeMatchScore,
    match_score: MatchScore,
) -> CompletionItem {
    let kind = match cand.origin {
        InScopeTypeOrigin::TypeParam => CompletionItemKind::TypeParameter,
        _ => cand
            .kind
            .map_or(CompletionItemKind::Class, type_kind_to_completion_kind),
    };
    let pkg = cand
        .fqn
        .rsplit_once('.')
        .map(|(p, _)| p.to_string())
        .filter(|p| !p.is_empty());
    let resolve_target = (cand.workspace_decl.is_some() || cand.binary_target.is_some()).then(
        || CompletionResolveTarget {
            workspace_decl: cand.workspace_decl,
            binary_target: cand.binary_target.clone(),
        },
    );

    CompletionItem {
        label: cand.simple_name.to_string(),
        label_detail: None,
        label_description: pkg.or_else(|| {
            (cand.origin == InScopeTypeOrigin::TypeParam).then(|| "type parameter".to_string())
        }),
        detail: Some(cand.fqn.clone()),
        kind,
        lookup_filter: None,
        sort_text: format_sort_text(
            5,
            type_score,
            match_score,
            in_scope_origin_score(cand.origin),
            &cand.simple_name,
        ),
        plain_edit: TextEdit {
            range: replace_range,
            new_text: cand.simple_name.to_string(),
        },
        snippet_edit: None,
        additional_edits: Vec::new(),
        deprecated: cand.is_deprecated,
        resolve_target,
    }
}

fn render_new_expr_in_scope_item(
    cand: &InScopeTypeCandidate,
    meta: Option<&TypeMeta>,
    classified: &ClassifiedContext,
    type_score: TypeMatchScore,
    match_score: MatchScore,
) -> CompletionItem {
    let mut item = render_in_scope_type_item(cand, classified.replace_range, type_score, match_score);
    if let Some(meta) = meta {
        let (plain_text, snippet_text) = format_new_expr_edits(
            &cand.simple_name,
            meta,
            classified.has_following_lparen,
            classified.has_following_langle,
        );
        item.plain_edit.new_text = plain_text;
        item.snippet_edit = snippet_text.map(|new_text| TextEdit {
            range: classified.replace_range,
            new_text,
        });
    }
    item
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper formats unimported type completion with auto-import and optional constructor snippet"
)]
fn render_unimported_type_item(
    db: &dyn DefDatabase,
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    orig: &VisibleTypeOrigin,
    meta: &TypeMeta,
    in_scope_map: &BTreeMap<String, String>,
    replace_range: TextRange,
    type_score: TypeMatchScore,
    match_score: MatchScore,
    origin_score: u8,
    for_new_expr: bool,
    has_following_lparen: bool,
    has_following_langle: bool,
) -> CompletionItem {
    let tier = match orig {
        VisibleTypeOrigin::Workspace { .. } => 7,
        VisibleTypeOrigin::Binary { fqn, package, .. } => {
            let is_jar = scope
                .get_binary_type(fqn)
                .is_some_and(|b| matches!(b.origin, BinaryOrigin::Jar { .. }));
            let is_common_jdk = package.starts_with("java.util")
                || package.starts_with("java.io")
                || package.starts_with("java.nio")
                || package.starts_with("java.time")
                || package.starts_with("java.math");
            if is_jar || is_common_jdk { 8 } else { 9 }
        }
    };

    let plan = compute_auto_import_edit(root, file_tree, orig.fqn(), in_scope_map);
    let (insert_base, additional_edits) = match plan {
        AutoImportPlan::AlreadyInScope { insert_text }
        | AutoImportPlan::QualifyInline { insert_text } => (insert_text, Vec::new()),
        AutoImportPlan::ImportEdit { insert_text, edit } => (insert_text, vec![edit]),
    };

    let (plain_text, snippet_text) = if for_new_expr {
        format_new_expr_edits(
            &insert_base,
            meta,
            has_following_lparen,
            has_following_langle,
        )
    } else {
        (insert_base, None)
    };

    let resolve_target = (meta.workspace_decl.is_some() || meta.binary_target.is_some()).then(
        || CompletionResolveTarget {
            workspace_decl: meta.workspace_decl,
            binary_target: meta.binary_target.clone(),
        },
    );

    let _ = db;
    CompletionItem {
        label: orig.simple_name().to_string(),
        label_detail: None,
        label_description: (!orig.package().is_empty()).then(|| orig.package().to_string()),
        detail: Some(orig.fqn().to_string()),
        kind: type_kind_to_completion_kind(meta.kind),
        lookup_filter: None,
        sort_text: format_sort_text(tier, type_score, match_score, origin_score, orig.simple_name()),
        plain_edit: TextEdit {
            range: replace_range,
            new_text: plain_text,
        },
        snippet_edit: snippet_text.map(|new_text| TextEdit {
            range: replace_range,
            new_text,
        }),
        additional_edits,
        deprecated: meta.is_deprecated,
        resolve_target,
    }
}

fn format_new_expr_edits(
    base_name: &str,
    meta: &TypeMeta,
    has_following_lparen: bool,
    has_following_langle: bool,
) -> (String, Option<String>) {
    if has_following_lparen || has_following_langle {
        return (base_name.to_string(), None);
    }
    if meta.is_abstract || meta.kind == TypeKind::Interface {
        return (base_name.to_string(), None);
    }
    if meta.has_type_params {
        let plain = if meta.has_zero_arg_ctor {
            format!("{base_name}<>()")
        } else {
            format!("{base_name}<>")
        };
        let snippet = if meta.has_zero_arg_ctor && !meta.has_non_zero_arg_ctor {
            format!("{base_name}<>()$0")
        } else {
            format!("{base_name}<>($1)$0")
        };
        return (plain, Some(snippet));
    }
    let plain = if meta.has_zero_arg_ctor {
        format!("{base_name}()")
    } else {
        base_name.to_string()
    };
    let snippet = if meta.has_zero_arg_ctor && !meta.has_non_zero_arg_ctor {
        format!("{base_name}()$0")
    } else {
        format!("{base_name}($1)$0")
    };
    (plain, Some(snippet))
}
