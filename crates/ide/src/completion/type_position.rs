use std::collections::BTreeSet;

use hir::{
    AccessCtx, DefDatabase, FileId, FileItemTree, TypeKind, TypeMatchScore, VisibleScope,
    VisibleTypeOrigin,
};
use syntax::SyntaxNode;

use super::{
    CompletionItem,
    context::{ClassifiedContext, TypeClauseConstraint},
    type_items::{
        MAX_UNIMPORTED_TYPES, all_non_void_primitives, build_in_scope_map,
        expected_type_with_fallback, is_instantiable_kind, keyword_item,
        matches_type_clause_constraint, matches_type_meta_constraint, push_nested_types_for_fqn,
        push_subpackages_and_package_types, render_in_scope_type_item,
        render_new_expr_in_scope_item, render_unimported_type_item, score_type_candidate,
        type_meta_for_fqn,
    },
};

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
pub(super) fn collect_qualified_type_path_items(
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
pub(super) fn collect_annotation_items(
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
pub(super) fn collect_new_expr_items(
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
pub(super) fn collect_type_position_items(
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
        if !matches_type_clause_constraint(
            db,
            file_id,
            file_tree,
            scope,
            &cand.fqn,
            cand.kind,
            constraint,
        ) {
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
