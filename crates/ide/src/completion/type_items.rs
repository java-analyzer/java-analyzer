use std::collections::{BTreeMap, BTreeSet};

use hir::{
    AccessCtx, AstId, BinaryOrigin, BinaryTarget, DefDatabase, FileId, FileItemTree,
    InScopeTypeCandidate, InScopeTypeOrigin, MatchScore, MemberKind, PrimitiveType, SmolStr, Ty,
    TypeKind, TypeMatchScore, VisibleScope, VisibleTypeOrigin,
};
use syntax::{SyntaxNode, TextRange, TextSize, syntax_kind::SyntaxKind::*};

use super::{
    CompletionItem, CompletionItemKind, CompletionResolveTarget, TextEdit,
    context::{ClassifiedContext, TypeClauseConstraint},
    import_edit::{AutoImportPlan, compute_auto_import_edit},
    render::{format_sort_text, type_kind_to_completion_kind},
};

pub(super) const MAX_UNIMPORTED_TYPES: usize = 100;

pub(super) fn should_query_unimported_in_expr(prefix: &str) -> bool {
    prefix.len() >= 2
        || (prefix.len() == 1 && prefix.starts_with(|c: char| c.is_ascii_uppercase()))
}

pub(super) fn expected_type_with_fallback(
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

pub(super) fn all_non_void_primitives() -> [PrimitiveType; 8] {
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

pub(super) fn keyword_item(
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

pub(super) fn push_subpackages_and_package_types(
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
pub(super) fn push_nested_types_for_fqn(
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

pub(super) struct TypeMeta {
    pub(super) kind: TypeKind,
    pub(super) is_abstract: bool,
    is_final: bool,
    is_deprecated: bool,
    has_type_params: bool,
    has_zero_arg_ctor: bool,
    has_non_zero_arg_ctor: bool,
    workspace_decl: Option<(FileId, AstId)>,
    binary_target: Option<BinaryTarget>,
}

pub(super) fn type_meta_for_fqn(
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

pub(super) fn is_instantiable_kind(kind: TypeKind) -> bool {
    matches!(
        kind,
        TypeKind::Class | TypeKind::Record | TypeKind::Interface
    )
}

pub(super) fn matches_type_clause_constraint(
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

pub(super) fn matches_type_meta_constraint(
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

pub(super) fn build_in_scope_map(in_scope: &[InScopeTypeCandidate]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for cand in in_scope {
        map.entry(cand.simple_name.to_string())
            .or_insert_with(|| cand.fqn.clone());
    }
    map
}

pub(super) fn score_type_candidate(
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

pub(super) fn render_in_scope_type_item(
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

pub(super) fn render_new_expr_in_scope_item(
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
pub(super) fn render_unimported_type_item(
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
