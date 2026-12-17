//! Dot (`.`), method-reference (`::`), and static-import path completion candidates.

use std::collections::BTreeSet;

use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{
    SyntaxNode,
    ext::{has_direct_token, has_modifier},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    DefDatabase, FileId, MemberKind, Substitution, Ty, TypeArg, TypeKind, VisibleScope,
    VisibleTypeOrigin,
    hierarchy::linearized_supertypes_in_scope,
    infer::InferCtx,
    resolve::{self, ResolvedTarget, extract_dotted_name_chain, resolve_type_segments},
};

use super::{
    AccessCtx, CLASS_FQN, CompletionMemberCandidate, CompletionMemberKind,
    members::{
        MemberCollectOpts, MemberFilter, collect_members_for_ty, collect_owner_members_raw,
        is_fqn_interface,
    },
    resolved_target_fqn,
};

/// Semantic classification of a dot-completion receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DotReceiverKind {
    Value(Ty),
    Super(Ty),
    Type(String),
    Package(String),
}

/// Result of dot-completion candidate collection on a receiver node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DotCompletionResult {
    pub receiver_kind: Option<DotReceiverKind>,
    pub members: Vec<CompletionMemberCandidate>,
    pub subpackages: BTreeSet<SmolStr>,
    pub package_types: Vec<VisibleTypeOrigin>,
}

/// Collects accessible dot-completion candidates for `receiver` at `offset`.
#[must_use]
pub fn collect_dot_candidates(
    db: &dyn DefDatabase,
    file_id: FileId,
    receiver: &SyntaxNode,
    offset: u32,
) -> DotCompletionResult {
    let mut ctx = InferCtx::new(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);

    // 1. `super.` / `Type.super.`
    if receiver.kind() == SUPER_EXPR {
        let super_ty = ctx.infer_super_expr(receiver);
        if matches!(super_ty, Ty::Unknown) {
            return DotCompletionResult::default();
        }
        let members = collect_members_for_ty(
            &ctx,
            &access,
            &super_ty,
            MemberCollectOpts {
                include_instance: true,
                include_static: false,
                exclude_abstract: true,
                enforce_protected_receiver: false,
                include_nested_types: false,
            },
        );
        return DotCompletionResult {
            receiver_kind: Some(DotReceiverKind::Super(super_ty)),
            members,
            subpackages: BTreeSet::new(),
            package_types: Vec::new(),
        };
    }

    // 2. Dotted name chain: distinguish Value vs Type vs Package.
    if let Some(chain) = extract_dotted_name_chain(receiver)
        && let Some(kind) = classify_dotted_receiver(&mut ctx, receiver, &chain)
    {
        match kind {
            DotReceiverKind::Type(fqn) => {
                let members = collect_type_dot_members(&ctx, &access, &fqn, receiver);
                return DotCompletionResult {
                    receiver_kind: Some(DotReceiverKind::Type(fqn)),
                    members,
                    subpackages: BTreeSet::new(),
                    package_types: Vec::new(),
                };
            }
            DotReceiverKind::Package(pkg) => {
                let (subpackages, raw_types) =
                    ctx.scope.visible_subpackages_and_types(db, &ctx.file_tree, &pkg);
                let package_types = raw_types
                    .into_iter()
                    .filter(|orig| access.is_visible_type_accessible(db, &ctx.scope, orig))
                    .collect();
                return DotCompletionResult {
                    receiver_kind: Some(DotReceiverKind::Package(pkg)),
                    members: Vec::new(),
                    subpackages,
                    package_types,
                };
            }
            DotReceiverKind::Value(recv_ty) => {
                let members = collect_members_for_ty(
                    &ctx,
                    &access,
                    &recv_ty,
                    MemberCollectOpts {
                        include_instance: true,
                        include_static: true,
                        exclude_abstract: false,
                        enforce_protected_receiver: receiver.kind() != THIS_EXPR,
                        include_nested_types: false,
                    },
                );
                return DotCompletionResult {
                    receiver_kind: Some(DotReceiverKind::Value(recv_ty)),
                    members,
                    subpackages: BTreeSet::new(),
                    package_types: Vec::new(),
                };
            }
            DotReceiverKind::Super(_) => {}
        }
    }

    // 3. General value expression receiver (`box.getValue().`, `"abc".`, `arr.`, `this.`)
    let recv_ty = ctx.infer_expr(receiver, None);
    if matches!(recv_ty, Ty::Unknown) {
        return DotCompletionResult::default();
    }
    let members = collect_members_for_ty(
        &ctx,
        &access,
        &recv_ty,
        MemberCollectOpts {
            include_instance: true,
            include_static: true,
            exclude_abstract: false,
            enforce_protected_receiver: receiver.kind() != THIS_EXPR,
            include_nested_types: false,
        },
    );
    DotCompletionResult {
        receiver_kind: Some(DotReceiverKind::Value(recv_ty)),
        members,
        subpackages: BTreeSet::new(),
        package_types: Vec::new(),
    }
}

fn classify_dotted_receiver(
    ctx: &mut InferCtx<'_>,
    receiver: &SyntaxNode,
    chain: &[SmolStr],
) -> Option<DotReceiverKind> {
    let first = chain.first()?;
    if chain.len() == 1 {
        if let Some(ref_node) = receiver.children().find(|n| n.kind() == NAME_REF)
            && resolve::find_local_decl_node(&ref_node, first).is_some()
        {
            let ty = ctx.infer_expr(receiver, None);
            return (!matches!(ty, Ty::Unknown)).then_some(DotReceiverKind::Value(ty));
        }
        if has_value_in_enclosing_or_static_import(ctx, receiver, first) {
            let ty = ctx.infer_expr(receiver, None);
            if !matches!(ty, Ty::Unknown) {
                return Some(DotReceiverKind::Value(ty));
            }
        }
        if let Some(fqn) = resolve_type_chain_fqn(ctx, receiver, chain) {
            return Some(DotReceiverKind::Type(fqn));
        }
        if ctx.scope.has_package_prefix(first) {
            return Some(DotReceiverKind::Package(first.to_string()));
        }
        return None;
    }

    // Multi-segment chain: check if `chain[0]` is a local/field value first.
    if let Some(first_node) = leftmost_name_ref_expr(receiver)
        && let Some(ref_node) = first_node.children().find(|n| n.kind() == NAME_REF)
        && (resolve::find_local_decl_node(&ref_node, first).is_some()
            || has_value_in_enclosing_or_static_import(ctx, &first_node, first))
    {
        let ty = ctx.infer_expr(receiver, None);
        if !matches!(ty, Ty::Unknown) {
            return Some(DotReceiverKind::Value(ty));
        }
    }

    if let Some(fqn) = resolve_type_chain_fqn(ctx, receiver, chain) {
        return Some(DotReceiverKind::Type(fqn));
    }
    let joined = chain.iter().map(SmolStr::as_str).collect::<Vec<_>>().join(".");
    if ctx.scope.has_package_prefix(&joined) {
        return Some(DotReceiverKind::Package(joined));
    }
    None
}

fn leftmost_name_ref_expr(node: &SyntaxNode) -> Option<SyntaxNode> {
    match node.kind() {
        NAME_REF_EXPR => Some(node.clone()),
        FIELD_ACCESS_EXPR => {
            let mut cur = node.children().next()?;
            while cur.kind() == FIELD_ACCESS_EXPR {
                cur = cur.children().next()?;
            }
            (cur.kind() == NAME_REF_EXPR).then_some(cur)
        }
        _ => None,
    }
}

fn has_value_in_enclosing_or_static_import(
    ctx: &InferCtx<'_>,
    site_node: &SyntaxNode,
    name: &str,
) -> bool {
    for enc_node in site_node.ancestors().skip(1) {
        if TypeKind::from_syntax(enc_node.kind()).is_some()
            && let Some(fqn) = ctx.type_fqn_for_decl(&enc_node)
            && has_field_in_fqn_hierarchy(ctx.db, &ctx.scope, &fqn, name)
        {
            return true;
        }
    }
    if ctx.file_tree.top_level_members.iter().any(|&mid| {
        let m = &ctx.file_tree.members[mid];
        m.kind != MemberKind::Method && m.name == name
    }) {
        return true;
    }
    resolve::resolve_via_static_imports_pub(ctx.resolve_ctx(), name, None, false)
        .is_some_and(|t| {
            !matches!(
                t,
                ResolvedTarget::IndexedType(_, _)
                    | ResolvedTarget::BinaryType(_)
                    | ResolvedTarget::LocalType(_)
            )
        })
}

fn has_field_in_fqn_hierarchy(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    fqn: &str,
    name: &str,
) -> bool {
    let mut chain = vec![fqn.to_string()];
    chain.extend(linearized_supertypes_in_scope(db, scope, fqn));
    for owner in chain {
        if let Some((fid, tid)) = scope.get_workspace_type(&owner) {
            let tree = db.file_item_tree(fid);
            if tree.types[tid].members.iter().any(|&mid| {
                let m = &tree.members[mid];
                m.kind != MemberKind::Method && m.kind != MemberKind::Constructor && m.name == name
            }) {
                return true;
            }
        } else if let Some(bin) = scope.get_binary_type(&owner)
            && bin.members.iter().any(|m| {
                m.kind != MemberKind::Method && m.kind != MemberKind::Constructor && m.name == name
            })
        {
            return true;
        }
    }
    false
}

fn resolve_type_chain_fqn(
    ctx: &InferCtx<'_>,
    site_node: &SyntaxNode,
    chain: &[SmolStr],
) -> Option<String> {
    let segs: Vec<&str> = chain.iter().map(SmolStr::as_str).collect();
    let target = resolve_type_segments(ctx.resolve_ctx(), site_node, &segs)?;
    resolved_target_fqn(ctx.db, &ctx.file_tree, &target)
}

fn collect_type_dot_members(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    fqn: &str,
    site_node: &SyntaxNode,
) -> Vec<CompletionMemberCandidate> {
    let mut out = Vec::new();
    let mut seen_methods: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();
    let mut seen_non_methods: FxHashSet<SmolStr> = FxHashSet::default();

    // Direct + inherited static members (superclasses for static methods/fields, plus interfaces for static fields).
    let mut owners = vec![(fqn.to_string(), false, false)];
    let mut supertypes = linearized_supertypes_in_scope(ctx.db, &ctx.scope, fqn);
    // Do not suggest Object static methods via unrelated Type. unless Type == Object
    for (idx, sup) in supertypes.drain(..).enumerate() {
        let is_iface = is_fqn_interface(ctx.db, &ctx.scope, &sup);
        owners.push((sup, is_iface, idx > 0 || true));
    }

    for (depth, (owner_fqn, is_iface_super, is_super)) in owners.into_iter().enumerate() {
        let allow_static_methods = !is_super || !is_iface_super;
        collect_owner_members_raw(
            ctx,
            access,
            &owner_fqn,
            &Substitution::default(),
            false,
            None,
            depth,
            MemberFilter {
                include_instance: false,
                include_static: true,
                include_static_methods: allow_static_methods,
                exclude_abstract: false,
                include_nested_types: depth == 0,
            },
            &mut seen_methods,
            &mut seen_non_methods,
            &mut out,
        );
    }

    // `.class` literal
    out.push(CompletionMemberCandidate {
        name: SmolStr::new("class"),
        kind: CompletionMemberKind::ClassLiteral,
        ty: Ty::class(CLASS_FQN, vec![TypeArg::Type(Ty::raw_class(fqn))]),
        params: Vec::new(),
        type_params: Vec::new(),
        is_static: true,
        is_deprecated: false,
        is_java_lang_object: false,
        inheritance_depth: 0,
        owner_fqn: fqn.to_string(),
        workspace_decl: None,
        binary_target: None,
    });

    // `Outer.this` and `Outer.super` when `fqn` encloses `site_node` on a non-static path
    if is_enclosing_non_static_type(ctx, site_node, fqn) {
        let self_ty = ctx.parameterized_self_ty(fqn);
        out.push(CompletionMemberCandidate {
            name: SmolStr::new("this"),
            kind: CompletionMemberKind::ThisKeyword,
            ty: self_ty.clone(),
            params: Vec::new(),
            type_params: Vec::new(),
            is_static: false,
            is_deprecated: false,
            is_java_lang_object: false,
            inheritance_depth: 0,
            owner_fqn: fqn.to_string(),
            workspace_decl: None,
            binary_target: None,
        });
        if let Some(sup_ty) = ctx.direct_superclass_ty(&self_ty) {
            out.push(CompletionMemberCandidate {
                name: SmolStr::new("super"),
                kind: CompletionMemberKind::SuperKeyword,
                ty: sup_ty,
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: false,
                is_deprecated: false,
                is_java_lang_object: false,
                inheritance_depth: 0,
                owner_fqn: fqn.to_string(),
                workspace_decl: None,
                binary_target: None,
            });
        }
    }

    out
}

fn is_enclosing_non_static_type(ctx: &InferCtx<'_>, site_node: &SyntaxNode, target_fqn: &str) -> bool {
    let mut hit_static = false;
    for ancestor in site_node.ancestors().skip(1) {
        match ancestor.kind() {
            METHOD_DECL if has_modifier(&ancestor, STATIC_KW) => hit_static = true,
            FIELD_DECL | INITIALIZER
                if has_modifier(&ancestor, STATIC_KW) || has_direct_token(&ancestor, STATIC_KW) =>
            {
                hit_static = true;
            }
            k if TypeKind::from_syntax(k).is_some() => {
                if let Some(fqn) = ctx.type_fqn_for_decl(&ancestor) {
                    if fqn == target_fqn {
                        return !hit_static;
                    }
                    if has_modifier(&ancestor, STATIC_KW)
                        || matches!(k, INTERFACE_DECL | ENUM_DECL | RECORD_DECL | ANNOTATION_TYPE_DECL)
                    {
                        hit_static = true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Result of `::` method-reference candidate collection on a qualifier node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodRefCompletionResult {
    pub is_type_qualifier: bool,
    pub offers_new: bool,
    pub qualifier_ty: Ty,
    pub methods: Vec<CompletionMemberCandidate>,
}

/// Collects accessible method-reference candidates for `qualifier` at `offset`.
#[must_use]
pub fn collect_method_ref_candidates(
    db: &dyn DefDatabase,
    file_id: FileId,
    qualifier: &SyntaxNode,
    offset: u32,
) -> MethodRefCompletionResult {
    let mut ctx = InferCtx::new(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);
    let (is_type_qualifier, qualifier_ty) = ctx.classify_method_ref_qualifier(qualifier);

    if matches!(qualifier_ty, Ty::Unknown) {
        return MethodRefCompletionResult {
            is_type_qualifier,
            offers_new: false,
            qualifier_ty,
            methods: Vec::new(),
        };
    }

    if matches!(qualifier_ty, Ty::Array { .. }) {
        return MethodRefCompletionResult {
            is_type_qualifier: true,
            offers_new: true,
            qualifier_ty,
            methods: Vec::new(),
        };
    }

    let offers_new = if is_type_qualifier {
        qualifier_ty
            .erased_fqn()
            .is_some_and(|fqn| is_type_instantiable(db, &ctx.scope, fqn))
    } else {
        false
    };

    let all_members = collect_members_for_ty(
        &ctx,
        &access,
        &qualifier_ty,
        MemberCollectOpts {
            include_instance: true,
            include_static: is_type_qualifier,
            exclude_abstract: false,
            enforce_protected_receiver: !is_type_qualifier && qualifier.kind() != THIS_EXPR,
            include_nested_types: false,
        },
    );
    let methods = all_members
        .into_iter()
        .filter(|m| {
            matches!(
                m.kind,
                CompletionMemberKind::Method | CompletionMemberKind::RecordComponent
            )
        })
        .collect();

    MethodRefCompletionResult {
        is_type_qualifier,
        offers_new,
        qualifier_ty,
        methods,
    }
}

fn is_type_instantiable(db: &dyn DefDatabase, scope: &VisibleScope, fqn: &str) -> bool {
    if let Some((fid, tid)) = scope.get_workspace_type(fqn) {
        let tree = db.file_item_tree(fid);
        let ty = &tree.types[tid];
        return matches!(ty.kind, TypeKind::Class | TypeKind::Record) && !ty.is_abstract;
    }
    if let Some(bin) = scope.get_binary_type(fqn) {
        return matches!(bin.kind, TypeKind::Class | TypeKind::Record) && !bin.is_abstract;
    }
    false
}

/// Result of `import static <path>.` completion candidate collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticImportPathResult {
    pub members: Vec<CompletionMemberCandidate>,
    pub subpackages: BTreeSet<SmolStr>,
    pub package_types: Vec<VisibleTypeOrigin>,
}

/// Collects static members/nested types (if `target_path` resolves to a type) or subpackages/types
/// (if `target_path` is a package prefix) for `import static <target_path>.`.
#[must_use]
pub fn collect_static_import_path_candidates(
    db: &dyn DefDatabase,
    file_id: FileId,
    target_path: &str,
    offset: u32,
) -> StaticImportPathResult {
    let file_tree = db.file_item_tree(file_id);
    let scope = VisibleScope::for_file(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);
    let ctx = InferCtx::new(db, file_id);

    if !target_path.is_empty()
        && let Some(fqn) = resolve_known_type_for_static_import(&ctx, &access, target_path)
    {
        let mut members = Vec::new();
        let mut seen_methods = FxHashSet::default();
        let mut seen_non_methods = FxHashSet::default();
        let mut owners = vec![(fqn.clone(), false, false)];
        for sup in linearized_supertypes_in_scope(db, &scope, &fqn) {
            let is_iface = is_fqn_interface(db, &scope, &sup);
            owners.push((sup, is_iface, true));
        }
        for (depth, (owner_fqn, is_iface_super, is_super)) in owners.into_iter().enumerate() {
            collect_owner_members_raw(
                &ctx,
                &access,
                &owner_fqn,
                &Substitution::default(),
                false,
                None,
                depth,
                MemberFilter {
                    include_instance: false,
                    include_static: true,
                    include_static_methods: !is_super || !is_iface_super,
                    exclude_abstract: false,
                    include_nested_types: true,
                },
                &mut seen_methods,
                &mut seen_non_methods,
                &mut members,
            );
        }
        return StaticImportPathResult {
            members,
            subpackages: BTreeSet::new(),
            package_types: Vec::new(),
        };
    }

    let (subpackages, raw_types) =
        scope.visible_subpackages_and_types(db, &file_tree, target_path);
    let package_types = raw_types
        .into_iter()
        .filter(|orig| access.is_visible_type_accessible(db, &scope, orig))
        .collect();
    StaticImportPathResult {
        members: Vec::new(),
        subpackages,
        package_types,
    }
}

fn resolve_known_type_for_static_import(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    target_path: &str,
) -> Option<String> {
    if let Some((fid, tid)) = ctx.scope.lookup_type_by_fqn(&ctx.file_tree, target_path)
        && access.is_workspace_type_accessible(ctx.db, &ctx.scope, fid, tid)
    {
        return Some(target_path.to_string());
    }
    if let Some(bin) = ctx.scope.get_binary_type(target_path)
        && access.is_binary_type_accessible(ctx.db, &ctx.scope, bin)
    {
        return Some(bin.qualified_name.clone());
    }
    None
}
