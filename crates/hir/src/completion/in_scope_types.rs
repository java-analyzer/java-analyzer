//! In-scope type and type-parameter candidate collection in Java shadowing precedence order.

use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{
    SyntaxNode, TextSize,
    ext::{has_direct_token, has_modifier},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    AstId, BinaryTarget, DefDatabase, FileId, TypeKind, VisibleScope, VisibleTypeOrigin,
    hierarchy::linearized_supertypes_in_scope,
    item_tree::FileItemTree,
    resolve::rev_children,
    symbols::{ImportKind, extract_local_type_symbol, node_ident_text},
};

use super::{AccessCtx, token_at_completion_offset};

/// Source category of a type already in unqualified scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InScopeTypeOrigin {
    TypeParam,
    LocalType,
    EnclosingOrNested,
    SingleImport,
    SamePackage,
    JavaLang,
    OnDemandImport,
    ModuleImport,
}

/// A type or type parameter in unqualified lexical/import scope at `offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InScopeTypeCandidate {
    pub simple_name: SmolStr,
    pub fqn: String,
    pub kind: Option<TypeKind>,
    pub is_deprecated: bool,
    pub origin: InScopeTypeOrigin,
    pub workspace_decl: Option<(FileId, AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

/// Collects all types and type parameters in unqualified scope at `offset`, deduplicated by
/// simple name in Java shadowing precedence order.
#[must_use]
pub fn collect_in_scope_types(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Vec<InScopeTypeCandidate> {
    let root = db.syntax_tree(file_id);
    let offset_size = TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return Vec::new();
    }

    let file_tree = db.file_item_tree(file_id);
    let ast_id_map = db.ast_id_map(file_id);
    let scope = VisibleScope::for_file(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);
    let start_node = token_at_completion_offset(&root, offset_size)
        .and_then(|t| t.parent())
        .unwrap_or(root);

    let mut out = Vec::new();
    let mut seen_names: FxHashSet<SmolStr> = FxHashSet::default();
    let mut allow_type_params = true;

    let push_type_params = |node: &SyntaxNode, out: &mut Vec<InScopeTypeCandidate>, seen: &mut FxHashSet<SmolStr>| {
        if let Some(tps) = node.children().find(|n| n.kind() == TYPE_PARAMS) {
            for tp in tps.children().filter(|n| n.kind() == TYPE_PARAM) {
                if let Some(name_node) = tp.children().find(|n| n.kind() == NAME) {
                    let name = node_ident_text(&name_node);
                    if seen.insert(name.clone()) {
                        out.push(InScopeTypeCandidate {
                            simple_name: name.clone(),
                            fqn: name.to_string(),
                            kind: None,
                            is_deprecated: false,
                            origin: InScopeTypeOrigin::TypeParam,
                            workspace_decl: None,
                            binary_target: None,
                        });
                    }
                }
            }
        }
    };

    // 1. Walk enclosing scopes innermost-to-outermost.
    for ancestor in start_node.ancestors() {
        match ancestor.kind() {
            BLOCK => {
                for ty_node in
                    rev_children(&ancestor).filter(|n| TypeKind::from_syntax(n.kind()).is_some())
                {
                    if let Some(name_node) = ty_node.children().find(|n| n.kind() == NAME)
                        && name_node.text_range().end() <= offset_size
                        && let Some(local_ty) = extract_local_type_symbol(file_id, &ty_node)
                        && seen_names.insert(local_ty.name.clone())
                    {
                        out.push(InScopeTypeCandidate {
                            simple_name: local_ty.name,
                            fqn: local_ty.qualified_name,
                            kind: Some(local_ty.kind),
                            is_deprecated: local_ty.is_deprecated,
                            origin: InScopeTypeOrigin::LocalType,
                            workspace_decl: None,
                            binary_target: None,
                        });
                    }
                }
            }
            METHOD_DECL | CONSTRUCTOR_DECL => {
                if allow_type_params {
                    push_type_params(&ancestor, &mut out, &mut seen_names);
                }
                if ancestor.kind() == METHOD_DECL && has_modifier(&ancestor, STATIC_KW) {
                    allow_type_params = false;
                }
            }
            FIELD_DECL | INITIALIZER
                if has_modifier(&ancestor, STATIC_KW) || has_direct_token(&ancestor, STATIC_KW) =>
            {
                allow_type_params = false;
            }
            k if TypeKind::from_syntax(k).is_some() => {
                if allow_type_params {
                    push_type_params(&ancestor, &mut out, &mut seen_names);
                }
                if let Some((tid, ty)) = ast_id_map
                    .find_by_full(ancestor.text_range())
                    .and_then(|id| file_tree.find_type_by_ast_id(id))
                {
                    if seen_names.insert(ty.name.clone()) {
                        out.push(InScopeTypeCandidate {
                            simple_name: ty.name.clone(),
                            fqn: ty.qualified_name.clone(),
                            kind: Some(ty.kind),
                            is_deprecated: ty.is_deprecated,
                            origin: InScopeTypeOrigin::EnclosingOrNested,
                            workspace_decl: Some((file_id, ty.ast_id)),
                            binary_target: None,
                        });
                    }
                    let mut owners = vec![ty.qualified_name.clone()];
                    owners.extend(linearized_supertypes_in_scope(db, &scope, &ty.qualified_name));
                    for owner_fqn in owners {
                        collect_nested_types_of_fqn(
                            db,
                            &file_tree,
                            &scope,
                            &access,
                            &owner_fqn,
                            InScopeTypeOrigin::EnclosingOrNested,
                            &mut seen_names,
                            &mut out,
                        );
                    }
                    let _ = tid;
                    if ty.is_static
                        || matches!(
                            ty.kind,
                            TypeKind::Interface
                                | TypeKind::Enum
                                | TypeKind::Record
                                | TypeKind::Annotation
                        )
                    {
                        allow_type_params = false;
                    }
                } else if let Some(local_ty) = extract_local_type_symbol(file_id, &ancestor) {
                    if seen_names.insert(local_ty.name.clone()) {
                        out.push(InScopeTypeCandidate {
                            simple_name: local_ty.name.clone(),
                            fqn: local_ty.qualified_name.clone(),
                            kind: Some(local_ty.kind),
                            is_deprecated: local_ty.is_deprecated,
                            origin: InScopeTypeOrigin::EnclosingOrNested,
                            workspace_decl: None,
                            binary_target: None,
                        });
                    }
                    if local_ty.is_static
                        || matches!(
                            local_ty.kind,
                            TypeKind::Interface
                                | TypeKind::Enum
                                | TypeKind::Record
                                | TypeKind::Annotation
                        )
                    {
                        allow_type_params = false;
                    }
                }
            }
            _ => {}
        }
    }

    // Top-level types in the same file (may include siblings if cursor is outside/inside another).
    for (_, ty) in file_tree.types.iter() {
        if ty.enclosing_type.is_none() && seen_names.insert(ty.name.clone()) {
            out.push(InScopeTypeCandidate {
                simple_name: ty.name.clone(),
                fqn: ty.qualified_name.clone(),
                kind: Some(ty.kind),
                is_deprecated: ty.is_deprecated,
                origin: InScopeTypeOrigin::SamePackage,
                workspace_decl: Some((file_id, ty.ast_id)),
                binary_target: None,
            });
        }
    }

    // 2. SingleType & 3. StaticSingle imports resolving to types.
    for kind in [ImportKind::SingleType, ImportKind::StaticSingle] {
        for (_, imp) in file_tree.imports.iter() {
            if imp.kind == kind && !imp.path.is_empty() {
                let fqn = imp.path.join(".");
                if let Some(simple) = imp.path.last()
                    && !seen_names.contains(simple.as_str())
                {
                    push_fqn_if_accessible(
                        db,
                        &file_tree,
                        &scope,
                        &access,
                        &fqn,
                        InScopeTypeOrigin::SingleImport,
                        &mut seen_names,
                        &mut out,
                    );
                }
            }
        }
    }

    // 4. Same-package types.
    let same_pkg = file_tree.package.as_deref().unwrap_or("");
    push_package_types(
        db,
        &file_tree,
        &scope,
        &access,
        same_pkg,
        InScopeTypeOrigin::SamePackage,
        &mut seen_names,
        &mut out,
    );

    // 5. Implicit `java.lang.*`.
    push_package_types(
        db,
        &file_tree,
        &scope,
        &access,
        "java.lang",
        InScopeTypeOrigin::JavaLang,
        &mut seen_names,
        &mut out,
    );

    // 6. TypeOnDemand imports (`import a.b.*;`).
    for (_, imp) in file_tree.imports.iter() {
        if imp.kind == ImportKind::TypeOnDemand && !imp.path.is_empty() {
            let pkg = imp.path.join(".");
            push_package_types(
                db,
                &file_tree,
                &scope,
                &access,
                &pkg,
                InScopeTypeOrigin::OnDemandImport,
                &mut seen_names,
                &mut out,
            );
        }
    }

    // 7. StaticOnDemand imports (`import static a.b.Outer.*;`) nested types.
    for (_, imp) in file_tree.imports.iter() {
        if imp.kind == ImportKind::StaticOnDemand && !imp.path.is_empty() {
            let owner_fqn = imp.path.join(".");
            collect_nested_types_of_fqn(
                db,
                &file_tree,
                &scope,
                &access,
                &owner_fqn,
                InScopeTypeOrigin::OnDemandImport,
                &mut seen_names,
                &mut out,
            );
        }
    }

    // 8. `import module M;`
    for (_, imp) in file_tree.imports.iter() {
        if imp.kind == ImportKind::Module && !imp.path.is_empty() {
            let mod_name = imp.path.join(".");
            for pkg in scope.module_import_exported_packages(&mod_name) {
                push_package_types(
                    db,
                    &file_tree,
                    &scope,
                    &access,
                    &pkg,
                    InScopeTypeOrigin::ModuleImport,
                    &mut seen_names,
                    &mut out,
                );
            }
        }
    }

    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper pushes accessible nested types while preserving deduplication order"
)]
fn collect_nested_types_of_fqn(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    owner_fqn: &str,
    origin: InScopeTypeOrigin,
    seen_names: &mut FxHashSet<SmolStr>,
    out: &mut Vec<InScopeTypeCandidate>,
) {
    if let Some((fid, tid)) = scope.lookup_type_by_fqn(file_tree, owner_fqn) {
        let owned_tree;
        let tree = if fid == file_tree.file_id {
            file_tree
        } else {
            owned_tree = db.file_item_tree(fid);
            &owned_tree
        };
        for nested in &tree.types[tid].nested_types {
            if seen_names.contains(nested) {
                continue;
            }
            let nested_fqn = format!("{owner_fqn}.{nested}");
            push_fqn_if_accessible(
                db,
                file_tree,
                scope,
                access,
                &nested_fqn,
                origin,
                seen_names,
                out,
            );
        }
    } else if let Some(bin) = scope.get_binary_type(owner_fqn) {
        for nested in &bin.nested_types {
            if seen_names.contains(nested) {
                continue;
            }
            let nested_fqn = format!("{owner_fqn}.{nested}");
            push_fqn_if_accessible(
                db,
                file_tree,
                scope,
                access,
                &nested_fqn,
                origin,
                seen_names,
                out,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper checks type accessibility and records candidate into deduplicated list"
)]
fn push_fqn_if_accessible(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    fqn: &str,
    origin: InScopeTypeOrigin,
    seen_names: &mut FxHashSet<SmolStr>,
    out: &mut Vec<InScopeTypeCandidate>,
) {
    if let Some((fid, tid)) = scope.lookup_type_by_fqn(file_tree, fqn) {
        if access.is_workspace_type_accessible(db, scope, fid, tid) {
            let owned_tree;
            let tree = if fid == file_tree.file_id {
                file_tree
            } else {
                owned_tree = db.file_item_tree(fid);
                &owned_tree
            };
            let ty = &tree.types[tid];
            if seen_names.insert(ty.name.clone()) {
                out.push(InScopeTypeCandidate {
                    simple_name: ty.name.clone(),
                    fqn: ty.qualified_name.clone(),
                    kind: Some(ty.kind),
                    is_deprecated: ty.is_deprecated,
                    origin,
                    workspace_decl: Some((fid, ty.ast_id)),
                    binary_target: None,
                });
            }
        }
        return;
    }
    if let Some(bin) = scope.get_binary_type(fqn)
        && access.is_binary_type_accessible(db, scope, bin)
        && seen_names.insert(bin.name.clone())
    {
        out.push(InScopeTypeCandidate {
            simple_name: bin.name.clone(),
            fqn: bin.qualified_name.clone(),
            kind: Some(bin.kind),
            is_deprecated: bin.is_deprecated,
            origin,
            workspace_decl: None,
            binary_target: Some(bin.to_target(None)),
        });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "helper populates visible accessible types for a package"
)]
fn push_package_types(
    db: &dyn DefDatabase,
    file_tree: &FileItemTree,
    scope: &VisibleScope,
    access: &AccessCtx,
    pkg: &str,
    origin: InScopeTypeOrigin,
    seen_names: &mut FxHashSet<SmolStr>,
    out: &mut Vec<InScopeTypeCandidate>,
) {
    let (_, types) = scope.visible_subpackages_and_types(db, file_tree, pkg);
    for vis_orig in types {
        if seen_names.contains(vis_orig.simple_name()) {
            continue;
        }
        if !access.is_visible_type_accessible(db, scope, &vis_orig) {
            continue;
        }
        match vis_orig {
            VisibleTypeOrigin::Workspace {
                file_id,
                type_id,
                fqn,
                simple_name,
                ..
            } => {
                let owned_tree;
                let tree = if file_id == file_tree.file_id {
                    file_tree
                } else {
                    owned_tree = db.file_item_tree(file_id);
                    &owned_tree
                };
                let ty = &tree.types[type_id];
                if seen_names.insert(simple_name.clone()) {
                    out.push(InScopeTypeCandidate {
                        simple_name,
                        fqn,
                        kind: Some(ty.kind),
                        is_deprecated: ty.is_deprecated,
                        origin,
                        workspace_decl: Some((file_id, ty.ast_id)),
                        binary_target: None,
                    });
                }
            }
            VisibleTypeOrigin::Binary {
                fqn, simple_name, ..
            } => {
                if let Some(bin) = scope.get_binary_type(&fqn)
                    && seen_names.insert(simple_name.clone())
                {
                    out.push(InScopeTypeCandidate {
                        simple_name,
                        fqn,
                        kind: Some(bin.kind),
                        is_deprecated: bin.is_deprecated,
                        origin,
                        workspace_decl: None,
                        binary_target: Some(bin.to_target(None)),
                    });
                }
            }
        }
    }
}
