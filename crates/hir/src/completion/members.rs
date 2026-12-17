//! Shared member collection, generic substitution, and signature deduplication helpers.

use rustc_hash::FxHashSet;
use smol_str::{SmolStr, format_smolstr};

use crate::{
    AstId, BinaryTarget, DefDatabase, FileId, MemberKind, Nullability, NullnessScope, ParamSummary,
    PrimitiveType, Substitution, Ty, TypeKind, Visibility, VisibleScope,
    hierarchy::linearized_supertypes_in_scope,
    infer::{InferCtx, erase_type_vars_to_bound, is_raw_class_ty_in_scope},
    ty::{
        effective_nullness_scope_for_binary_member, effective_nullness_scope_for_member_in_scope,
        resolve_binary_type_ref_for_member, resolve_type_ref_in_file_for_member,
        supertype_substitution_for_ty_in_scope, type_param_bounds_of_fqn_in_scope,
    },
};

use super::{
    AccessCtx, CompletionMemberCandidate, CompletionMemberKind, CompletionParam, OBJECT_FQN,
    access::{binary_origin_module, binary_top_level_fqn, workspace_top_level_fqn},
};

#[derive(Clone, Copy)]
pub(super) struct MemberCollectOpts {
    pub(super) include_instance: bool,
    pub(super) include_static: bool,
    pub(super) exclude_abstract: bool,
    pub(super) enforce_protected_receiver: bool,
    pub(super) include_nested_types: bool,
}

#[derive(Clone, Copy)]
pub(super) struct MemberFilter {
    pub(super) include_instance: bool,
    pub(super) include_static: bool,
    pub(super) include_static_methods: bool,
    pub(super) exclude_abstract: bool,
    pub(super) include_nested_types: bool,
}

pub(super) fn collect_members_for_ty(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    recv_ty: &Ty,
    opts: MemberCollectOpts,
) -> Vec<CompletionMemberCandidate> {
    let mut out = Vec::new();
    let mut seen_methods: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();
    let mut seen_non_methods: FxHashSet<SmolStr> = FxHashSet::default();

    if let Ty::Array { .. } = recv_ty {
        if opts.include_instance {
            seen_non_methods.insert(SmolStr::new("length"));
            out.push(CompletionMemberCandidate {
                name: SmolStr::new("length"),
                kind: CompletionMemberKind::Field,
                ty: Ty::Primitive(PrimitiveType::Int),
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: false,
                is_deprecated: false,
                is_java_lang_object: false,
                inheritance_depth: 0,
                owner_fqn: String::new(),
                workspace_decl: None,
                binary_target: None,
            });
            seen_methods.insert((SmolStr::new("clone"), Vec::new()));
            out.push(CompletionMemberCandidate {
                name: SmolStr::new("clone"),
                kind: CompletionMemberKind::Method,
                ty: recv_ty.clone(),
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: false,
                is_deprecated: false,
                is_java_lang_object: false,
                inheritance_depth: 0,
                owner_fqn: String::new(),
                workspace_decl: None,
                binary_target: None,
            });
        }
        collect_owner_members_raw(
            ctx,
            access,
            OBJECT_FQN,
            &Substitution::default(),
            false,
            opts.enforce_protected_receiver.then_some(recv_ty),
            1,
            MemberFilter {
                include_instance: opts.include_instance,
                include_static: false,
                include_static_methods: false,
                exclude_abstract: opts.exclude_abstract,
                include_nested_types: false,
            },
            &mut seen_methods,
            &mut seen_non_methods,
            &mut out,
        );
        return out;
    }

    let mut roots: Vec<(String, usize)> = Vec::new();
    match recv_ty {
        Ty::TypeVar { bounds, .. } => {
            if bounds.is_empty() {
                roots.push((OBJECT_FQN.to_string(), 0));
            } else {
                for b in bounds {
                    if let Some(fqn) = b.erased_fqn() {
                        roots.push((fqn.to_string(), 0));
                    }
                }
            }
        }
        Ty::Intersection(members) => {
            for m in members {
                if let Some(fqn) = m.erased_fqn() {
                    roots.push((fqn.to_string(), 0));
                }
            }
        }
        _ => {
            if let Some(fqn) = recv_ty.erased_fqn() {
                roots.push((fqn.to_string(), 0));
            }
        }
    }

    let mut visited = FxHashSet::default();
    let mut ordered_owners: Vec<(String, usize, bool)> = Vec::new();
    for (root, base_depth) in roots {
        if visited.insert(root.clone()) {
            ordered_owners.push((root.clone(), base_depth, false));
        }
        for (i, sup) in linearized_supertypes_in_scope(ctx.db, &ctx.scope, &root)
            .into_iter()
            .enumerate()
        {
            if visited.insert(sup.clone()) {
                ordered_owners.push((sup, base_depth + i + 1, true));
            }
        }
    }

    let is_raw = is_raw_class_ty_in_scope(ctx.db, &ctx.scope, recv_ty);
    let recv_for_access = opts.enforce_protected_receiver.then_some(recv_ty);

    for (owner_fqn, depth, is_super) in ordered_owners {
        let subst =
            supertype_substitution_for_ty_in_scope(ctx.db, &ctx.scope, recv_ty, &owner_fqn)
                .unwrap_or_default();
        let is_iface_super = is_super && is_fqn_interface(ctx.db, &ctx.scope, &owner_fqn);
        collect_owner_members_raw(
            ctx,
            access,
            &owner_fqn,
            &subst,
            is_raw,
            recv_for_access,
            depth,
            MemberFilter {
                include_instance: opts.include_instance,
                include_static: opts.include_static,
                include_static_methods: opts.include_static && (!is_super || !is_iface_super),
                exclude_abstract: opts.exclude_abstract,
                include_nested_types: opts.include_nested_types && depth == 0,
            },
            &mut seen_methods,
            &mut seen_non_methods,
            &mut out,
        );
    }

    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared member collector passes inference context, access context, substitution, filter, and dedup sets"
)]
pub(super) fn collect_owner_members_raw(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    owner_fqn: &str,
    subst: &Substitution,
    is_raw: bool,
    recv_for_access: Option<&Ty>,
    depth: usize,
    filter: MemberFilter,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
    out: &mut Vec<CompletionMemberCandidate>,
) {
    let is_object = owner_fqn == OBJECT_FQN;
    let owner_scope = type_param_bounds_of_fqn_in_scope(ctx.db, &ctx.scope, owner_fqn);

    if let Some((fid, tid)) = ctx.scope.lookup_type_by_fqn(&ctx.file_tree, owner_fqn) {
        let tree = if fid == ctx.file_tree.file_id {
            ctx.file_tree.clone()
        } else {
            ctx.db.file_item_tree(fid)
        };
        let ty_item = &tree.types[tid];
        let pkg = tree.package.as_deref().unwrap_or("");
        let owner_mod = ctx.scope.file_module(fid);
        let top_fqn = workspace_top_level_fqn(ctx.db, &ctx.scope, &tree, ty_item);

        for &mid in &ty_item.members {
            let m = &tree.members[mid];
            if m.kind == MemberKind::Constructor {
                continue;
            }
            if !member_passes_filter(m.kind, m.is_static, m.is_abstract, filter) {
                continue;
            }
            if !access.is_member_accessible(
                ctx.db,
                &ctx.scope,
                owner_fqn,
                pkg,
                owner_mod,
                Some(top_fqn.as_str()),
                m.visibility,
                m.is_static,
                recv_for_access,
            ) {
                continue;
            }
            let mut m_scope = owner_scope.clone();
            for tp in &m.type_params {
                m_scope.insert(
                    tp.clone(),
                    m.type_param_bounds.get(tp).cloned().unwrap_or_default(),
                );
            }
            let resolve_fn = |raw: &str| {
                resolve_type_ref_in_file_for_member(
                    ctx.db,
                    fid,
                    Some(owner_fqn),
                    m.nullness_scope,
                    raw,
                    &m_scope,
                )
            };
            let eff_scope = effective_nullness_scope_for_member_in_scope(
                ctx.db,
                &ctx.scope,
                owner_fqn,
                m.nullness_scope,
            );
            push_member_candidate(
                MemberCandidateInput {
                    name: &m.name,
                    kind: m.kind,
                    is_static: m.is_static,
                    is_deprecated: m.is_deprecated,
                    is_java_lang_object: is_object,
                    depth,
                    owner_fqn,
                    type_ref: m.type_ref.as_deref(),
                    params: &m.params,
                    type_params: &m.type_params,
                    eff_scope,
                    subst,
                    is_raw,
                    workspace_decl: Some((fid, m.ast_id)),
                    binary_target: None,
                },
                &resolve_fn,
                seen_methods,
                seen_non_methods,
                out,
            );
        }

        if filter.include_nested_types {
            for nested in &ty_item.nested_types {
                let nested_fqn = format!("{owner_fqn}.{nested}");
                if let Some((nfid, ntid)) = ctx.scope.lookup_type_by_fqn(&tree, &nested_fqn)
                    && access.is_workspace_type_accessible(ctx.db, &ctx.scope, nfid, ntid)
                    && seen_non_methods.insert(nested.clone())
                {
                    let ntree = if nfid == tree.file_id {
                        &tree
                    } else {
                        &ctx.db.file_item_tree(nfid)
                    };
                    let nty = &ntree.types[ntid];
                    out.push(CompletionMemberCandidate {
                        name: nested.clone(),
                        kind: CompletionMemberKind::NestedType(nty.kind),
                        ty: Ty::raw_class(nested_fqn),
                        params: Vec::new(),
                        type_params: nty.type_params.clone(),
                        is_static: nty.is_static,
                        is_deprecated: nty.is_deprecated,
                        is_java_lang_object: false,
                        inheritance_depth: depth,
                        owner_fqn: owner_fqn.to_string(),
                        workspace_decl: Some((nfid, nty.ast_id)),
                        binary_target: None,
                    });
                }
            }
        }
        return;
    }

    if let Some(bin) = ctx.scope.get_binary_type(owner_fqn) {
        let owner_mod = binary_origin_module(&bin.origin);
        let top_fqn = binary_top_level_fqn(ctx.scope.classpath(), bin);
        for m in &bin.members {
            if m.kind == MemberKind::Constructor {
                continue;
            }
            if !member_passes_filter(m.kind, m.is_static, m.is_abstract, filter) {
                continue;
            }
            let vis = if m.is_public {
                Visibility::Public
            } else {
                Visibility::Protected
            };
            if !access.is_member_accessible(
                ctx.db,
                &ctx.scope,
                owner_fqn,
                &bin.package,
                owner_mod,
                Some(top_fqn.as_str()),
                vis,
                m.is_static,
                recv_for_access,
            ) {
                continue;
            }
            let mut m_scope = owner_scope.clone();
            for tp in &m.type_params {
                m_scope.insert(
                    tp.clone(),
                    m.type_param_bounds.get(tp).cloned().unwrap_or_default(),
                );
            }
            let resolve_fn = |raw: &str| {
                resolve_binary_type_ref_for_member(
                    ctx.scope.classpath(),
                    bin,
                    m.nullness_scope,
                    raw,
                    &m_scope,
                )
            };
            let eff_scope = effective_nullness_scope_for_binary_member(
                ctx.scope.classpath(),
                bin,
                m.nullness_scope,
            );
            push_member_candidate(
                MemberCandidateInput {
                    name: &m.name,
                    kind: m.kind,
                    is_static: m.is_static,
                    is_deprecated: m.is_deprecated,
                    is_java_lang_object: is_object,
                    depth,
                    owner_fqn,
                    type_ref: m.type_ref.as_deref(),
                    params: &m.params,
                    type_params: &m.type_params,
                    eff_scope,
                    subst,
                    is_raw,
                    workspace_decl: None,
                    binary_target: Some(bin.to_target(Some(m.name.clone()))),
                },
                &resolve_fn,
                seen_methods,
                seen_non_methods,
                out,
            );
        }

        if filter.include_nested_types {
            for nested in &bin.nested_types {
                let nested_fqn = format!("{owner_fqn}.{nested}");
                if let Some(nbin) = ctx.scope.get_binary_type(&nested_fqn)
                    && access.is_binary_type_accessible(ctx.db, &ctx.scope, nbin)
                    && seen_non_methods.insert(nested.clone())
                {
                    out.push(CompletionMemberCandidate {
                        name: nested.clone(),
                        kind: CompletionMemberKind::NestedType(nbin.kind),
                        ty: Ty::raw_class(nested_fqn),
                        params: Vec::new(),
                        type_params: nbin.type_params.clone(),
                        is_static: nbin.is_static,
                        is_deprecated: nbin.is_deprecated,
                        is_java_lang_object: false,
                        inheritance_depth: depth,
                        owner_fqn: owner_fqn.to_string(),
                        workspace_decl: None,
                        binary_target: Some(nbin.to_target(None)),
                    });
                }
            }
        }
    }
}

fn member_passes_filter(
    kind: MemberKind,
    is_static: bool,
    is_abstract: bool,
    filter: MemberFilter,
) -> bool {
    if filter.exclude_abstract && is_abstract {
        return false;
    }
    if is_static {
        if !filter.include_static {
            return false;
        }
        if kind == MemberKind::Method && !filter.include_static_methods {
            return false;
        }
        true
    } else {
        filter.include_instance
    }
}

pub(super) struct MemberCandidateInput<'a> {
    pub(super) name: &'a SmolStr,
    pub(super) kind: MemberKind,
    pub(super) is_static: bool,
    pub(super) is_deprecated: bool,
    pub(super) is_java_lang_object: bool,
    pub(super) depth: usize,
    pub(super) owner_fqn: &'a str,
    pub(super) type_ref: Option<&'a str>,
    pub(super) params: &'a [ParamSummary],
    pub(super) type_params: &'a [SmolStr],
    pub(super) eff_scope: NullnessScope,
    pub(super) subst: &'a Substitution,
    pub(super) is_raw: bool,
    pub(super) workspace_decl: Option<(FileId, AstId)>,
    pub(super) binary_target: Option<BinaryTarget>,
}

pub(super) fn push_member_candidate(
    input: MemberCandidateInput<'_>,
    resolve_fn: &dyn Fn(&str) -> Ty,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
    out: &mut Vec<CompletionMemberCandidate>,
) {
    let apply = |ty: &Ty| -> Ty {
        if input.is_static {
            ty.clone()
        } else if input.is_raw {
            erase_type_vars_to_bound(ty)
        } else {
            input.subst.apply_covariant(ty)
        }
    };

    match input.kind {
        MemberKind::Method => {
            let mut sub_params = Vec::with_capacity(input.params.len());
            let mut erased_sig = Vec::with_capacity(input.params.len());
            for (idx, p) in input.params.iter().enumerate() {
                let raw_ty = resolve_fn(&p.type_ref);
                let base_ty = apply(&raw_ty);
                let param_ty = if p.is_varargs && !matches!(base_ty, Ty::Unknown | Ty::Void) {
                    let arr = Ty::array(base_ty);
                    if let Some((n, _)) = p.decl_nullability {
                        arr.with_nullability(n)
                    } else if matches!(input.eff_scope, NullnessScope::NonNullByDefault(_)) {
                        arr.with_nullability(Nullability::NonNull)
                    } else {
                        arr
                    }
                } else {
                    base_ty
                };
                erased_sig.push(erased_ty_key(&param_ty, &p.type_ref));
                let pname = p
                    .name
                    .clone()
                    .unwrap_or_else(|| format_smolstr!("arg{idx}"));
                sub_params.push(CompletionParam {
                    name: pname,
                    ty: param_ty,
                    is_varargs: p.is_varargs,
                });
            }
            if !seen_methods.insert((input.name.clone(), erased_sig)) {
                return;
            }
            let return_ty = match input.type_ref {
                Some("void") | None => Ty::Void,
                Some(raw) => apply(&resolve_fn(raw)),
            };
            out.push(CompletionMemberCandidate {
                name: input.name.clone(),
                kind: CompletionMemberKind::Method,
                ty: return_ty,
                params: sub_params,
                type_params: input.type_params.to_vec(),
                is_static: input.is_static,
                is_deprecated: input.is_deprecated,
                is_java_lang_object: input.is_java_lang_object,
                inheritance_depth: input.depth,
                owner_fqn: input.owner_fqn.to_string(),
                workspace_decl: input.workspace_decl,
                binary_target: input.binary_target,
            });
        }
        MemberKind::RecordComponent => {
            if !seen_methods.insert((input.name.clone(), Vec::new())) {
                return;
            }
            let return_ty = input.type_ref.map_or(Ty::Unknown, |raw| apply(&resolve_fn(raw)));
            out.push(CompletionMemberCandidate {
                name: input.name.clone(),
                kind: CompletionMemberKind::RecordComponent,
                ty: return_ty,
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: false,
                is_deprecated: input.is_deprecated,
                is_java_lang_object: false,
                inheritance_depth: input.depth,
                owner_fqn: input.owner_fqn.to_string(),
                workspace_decl: input.workspace_decl,
                binary_target: input.binary_target,
            });
        }
        MemberKind::Field => {
            if !seen_non_methods.insert(input.name.clone()) {
                return;
            }
            let field_ty = input.type_ref.map_or(Ty::Unknown, |raw| apply(&resolve_fn(raw)));
            out.push(CompletionMemberCandidate {
                name: input.name.clone(),
                kind: CompletionMemberKind::Field,
                ty: field_ty,
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: input.is_static,
                is_deprecated: input.is_deprecated,
                is_java_lang_object: false,
                inheritance_depth: input.depth,
                owner_fqn: input.owner_fqn.to_string(),
                workspace_decl: input.workspace_decl,
                binary_target: input.binary_target,
            });
        }
        MemberKind::EnumConstant => {
            if !seen_non_methods.insert(input.name.clone()) {
                return;
            }
            let mut ty = Ty::raw_class(input.owner_fqn);
            if matches!(input.eff_scope, NullnessScope::NonNullByDefault(_)) {
                ty = ty.with_nullability(Nullability::NonNull);
            }
            out.push(CompletionMemberCandidate {
                name: input.name.clone(),
                kind: CompletionMemberKind::EnumConstant,
                ty,
                params: Vec::new(),
                type_params: Vec::new(),
                is_static: true,
                is_deprecated: input.is_deprecated,
                is_java_lang_object: false,
                inheritance_depth: input.depth,
                owner_fqn: input.owner_fqn.to_string(),
                workspace_decl: input.workspace_decl,
                binary_target: input.binary_target,
            });
        }
        MemberKind::Constructor => {}
    }
}

pub(super) fn erased_ty_key(ty: &Ty, fallback_raw: &str) -> String {
    erased_ty_key_depth(ty, fallback_raw, 0)
}

fn erased_ty_key_depth(ty: &Ty, fallback_raw: &str, depth: usize) -> String {
    if depth >= 32 {
        return OBJECT_FQN.to_string();
    }
    match ty {
        Ty::Primitive(p) => p.keyword().to_string(),
        Ty::Void => "void".to_string(),
        Ty::Null => "null".to_string(),
        Ty::Class { fqn, .. } => fqn.clone(),
        Ty::Array { elem, .. } => format!("{}[]", erased_ty_key_depth(elem, fallback_raw, depth + 1)),
        Ty::TypeVar { bounds, .. } => bounds
            .first()
            .map_or_else(|| OBJECT_FQN.to_string(), |b| erased_ty_key_depth(b, fallback_raw, depth + 1)),
        Ty::Intersection(members) => members
            .first()
            .map_or_else(|| OBJECT_FQN.to_string(), |m| erased_ty_key_depth(m, fallback_raw, depth + 1)),
        Ty::Unknown => fallback_raw.trim().to_string(),
    }
}

pub(super) fn is_fqn_interface(db: &dyn DefDatabase, scope: &VisibleScope, fqn: &str) -> bool {
    if let Some((fid, tid)) = scope.get_workspace_type(fqn) {
        matches!(
            db.file_item_tree(fid).types[tid].kind,
            TypeKind::Interface | TypeKind::Annotation
        )
    } else if let Some(bin) = scope.get_binary_type(fqn) {
        matches!(bin.kind, TypeKind::Interface | TypeKind::Annotation)
    } else {
        false
    }
}
