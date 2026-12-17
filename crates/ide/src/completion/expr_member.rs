use std::collections::BTreeSet;

use hir::{
    AccessCtx, DefDatabase, FileId, FileItemTree, LocalKind, PrimitiveType, Ty, TypeMatchScore,
    VisibleScope,
};
use syntax::{SyntaxNode, TextRange};

use super::{
    CompletionItem, CompletionItemKind, TextEdit,
    context::{ClassifiedContext, enclosing_type_kind_for_body},
    render::{
        MemberRenderOpts, format_sort_text, render_member_candidate, render_override_candidate,
    },
    type_items::{
        MAX_UNIMPORTED_TYPES, all_non_void_primitives, build_in_scope_map,
        expected_type_with_fallback, keyword_item, push_subpackages_and_package_types,
        render_in_scope_type_item, render_unimported_type_item, score_type_candidate,
        should_query_unimported_in_expr, type_meta_for_fqn,
    },
};

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
pub(super) fn collect_dot_access_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    scope: &VisibleScope,
    offset: u32,
    classified: &ClassifiedContext,
    receiver: &SyntaxNode,
    items: &mut Vec<CompletionItem>,
) {
    let expected_ty = expected_type_with_fallback(db, file_id, root, offset);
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
    push_subpackages_and_package_types(
        db,
        scope,
        &res.subpackages,
        &res.package_types,
        &classified.prefix,
        classified.replace_range,
        items,
    );
}

pub(super) fn collect_method_ref_items(
    db: &dyn DefDatabase,
    file_id: FileId,
    root: &SyntaxNode,
    offset: u32,
    classified: &ClassifiedContext,
    qualifier: &SyntaxNode,
    items: &mut Vec<CompletionItem>,
) {
    let expected_ty = expected_type_with_fallback(db, file_id, root, offset);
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
        let type_score = hir::score_expected_type(db, file_id, &cand.ty, expected_ty.as_ref());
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

#[expect(
    clippy::too_many_arguments,
    reason = "context handler passes shared classification and scope inputs"
)]
pub(super) fn collect_class_body_member_items(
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
pub(super) fn collect_unqualified_items(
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
            "null" => hir::score_expected_type(db, file_id, &Ty::Null, expected_ty.as_ref()),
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
