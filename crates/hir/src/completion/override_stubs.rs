//! Override / implement stub candidate collection for class, enum, and anonymous bodies.

use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::{SmolStr, format_smolstr};
use syntax::{
    SyntaxNode,
    ext::{has_direct_token, path_segments},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    AstId, BinaryTarget, DefDatabase, FileId, MemberKind, Nullability, NullnessScope, ParamSummary,
    Substitution, Ty, TypeKind, Visibility,
    hierarchy::{linearized_supertypes_in_scope, parse_type_ref_segments},
    infer::{InferCtx, infer_expr_ty},
    resolve::resolve_type_segments,
    symbols::{extract_local_type_symbol, extract_method_or_ctor, node_ident_text},
    ty::{
        effective_nullness_scope_for_binary_member, effective_nullness_scope_for_member_in_scope,
        resolve_binary_type_ref_for_member, resolve_type_ref_in_file_for_member,
        supertype_substitution_for_ty_in_scope, type_param_bounds_of_fqn_in_scope,
    },
};

use super::{
    AccessCtx, OBJECT_FQN,
    access::{binary_origin_module, binary_top_level_fqn, workspace_top_level_fqn},
    members::erased_ty_key,
    resolved_target_fqn,
};

/// An overridable or abstract supertype method candidate for a class/enum/anonymous body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideCandidate {
    pub name: SmolStr,
    pub visibility: Visibility,
    pub type_params: Vec<SmolStr>,
    pub return_ty: Ty,
    pub params: Vec<(SmolStr, Ty, bool)>,
    pub owner_fqn: String,
    pub must_implement: bool,
    pub is_deprecated: bool,
    pub workspace_decl: Option<(FileId, AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

/// Collects accessible, non-final, non-static, non-private supertype methods not yet declared on
/// `body_node` (`CLASS_BODY` or `ENUM_BODY`).
#[must_use]
pub fn collect_override_candidates(
    db: &dyn DefDatabase,
    file_id: FileId,
    body_node: &SyntaxNode,
) -> Vec<OverrideCandidate> {
    let Some(parent) = body_node.parent() else {
        return Vec::new();
    };
    let ctx = InferCtx::new(db, file_id);
    let offset = body_node.text_range().start().into();
    let access = AccessCtx::for_offset(db, file_id, offset);

    // 1. Collect signatures already declared directly on `body_node`.
    let mut declared_sigs: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();
    for member_node in body_node.children() {
        if member_node.kind() == METHOD_DECL
            && let Some(m) = extract_method_or_ctor(file_id, &member_node, None, MemberKind::Method)
        {
            let mut m_scope = std::collections::BTreeMap::new();
            for tp in &m.type_params {
                m_scope.insert(
                    tp.clone(),
                    m.type_param_bounds.get(tp).cloned().unwrap_or_default(),
                );
            }
            let sig: Vec<String> = m
                .params
                .iter()
                .map(|p| {
                    let ty = ctx.resolve_type_str(&p.type_ref, &member_node);
                    erased_ty_key(&ty, &p.type_ref)
                })
                .collect();
            declared_sigs.insert((m.name, sig));
        }
    }
    if parent.kind() == RECORD_DECL
        && let Some(comp_list) = parent.children().find(|n| n.kind() == RECORD_COMPONENT_LIST)
    {
        for comp in comp_list.children().filter(|n| n.kind() == RECORD_COMPONENT) {
            if let Some(name_node) = comp.children().find(|n| n.kind() == NAME) {
                declared_sigs.insert((node_ident_text(&name_node), Vec::new()));
            }
        }
    }

    // 2. Determine base `self_ty` and supertype linearization list.
    let (base_ty, supertypes): (Ty, Vec<String>) = match parent.kind() {
        NEW_EXPR => {
            let Some(path_type) = parent.children().find(|n| n.kind() == PATH_TYPE) else {
                return Vec::new();
            };
            let base_ty = if has_direct_token(&parent, DOT) {
                if let Some(outer_expr) = parent.children().next() {
                    let outer_ty = infer_expr_ty(db, file_id, &outer_expr, None);
                    if let Some(outer_fqn) = outer_ty.erased_fqn() {
                        let segs = path_segments(&path_type);
                        let mut fqn = outer_fqn.to_string();
                        for seg in segs {
                            fqn = format!("{fqn}.{seg}");
                        }
                        Ty::raw_class(fqn)
                    } else {
                        Ty::Unknown
                    }
                } else {
                    Ty::Unknown
                }
            } else {
                ctx.resolve_type_node(&path_type, &parent)
            };
            let Some(base_fqn) = base_ty.erased_fqn() else {
                return Vec::new();
            };
            let mut sups = vec![base_fqn.to_string()];
            for s in linearized_supertypes_in_scope(db, &ctx.scope, base_fqn) {
                if !sups.contains(&s) {
                    sups.push(s);
                }
            }
            if !sups.iter().any(|s| s == OBJECT_FQN) {
                sups.push(OBJECT_FQN.to_string());
            }
            (base_ty, sups)
        }
        ENUM_CONSTANT => {
            let Some(enum_decl) = parent.parent().and_then(|eb| eb.parent()) else {
                return Vec::new();
            };
            let Some(fqn) = ctx.type_fqn_for_decl(&enum_decl) else {
                return Vec::new();
            };
            let self_ty = ctx.parameterized_self_ty(&fqn);
            let mut sups = vec![fqn.clone()];
            sups.extend(linearized_supertypes_in_scope(db, &ctx.scope, &fqn));
            (self_ty, sups)
        }
        k if TypeKind::from_syntax(k).is_some() => {
            if let Some(fqn) = ctx.type_fqn_for_decl(&parent) {
                let self_ty = ctx.parameterized_self_ty(&fqn);
                let sups = linearized_supertypes_in_scope(db, &ctx.scope, &fqn);
                (self_ty, sups)
            } else if let Some(local_ty) = extract_local_type_symbol(file_id, &parent) {
                let mut visited = FxHashSet::default();
                let mut sups = Vec::new();
                for raw in local_ty.extends.iter().chain(local_ty.implements.iter()) {
                    if let Some(segs) = parse_type_ref_segments(raw) {
                        let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
                        if let Some(t) = resolve_type_segments(ctx.resolve_ctx(), &parent, &seg_refs)
                            && let Some(sfqn) = resolved_target_fqn(db, &ctx.file_tree, &t)
                        {
                            if visited.insert(sfqn.clone()) {
                                sups.push(sfqn.clone());
                            }
                            for s in linearized_supertypes_in_scope(db, &ctx.scope, &sfqn) {
                                if visited.insert(s.clone()) {
                                    sups.push(s);
                                }
                            }
                        }
                    }
                }
                if visited.insert(OBJECT_FQN.to_string()) {
                    sups.push(OBJECT_FQN.to_string());
                }
                (Ty::raw_class(local_ty.qualified_name), sups)
            } else {
                return Vec::new();
            }
        }
        _ => return Vec::new(),
    };

    // 3. Walk supertypes in linearization order, collecting overridable methods.
    let mut results: Vec<OverrideCandidate> = Vec::new();
    let mut index_by_sig: FxHashMap<(SmolStr, Vec<String>), usize> = FxHashMap::default();
    let mut blocked_final_sigs: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();

    for sup_fqn in supertypes {
        let subst =
            supertype_substitution_for_ty_in_scope(db, &ctx.scope, &base_ty, &sup_fqn)
                .unwrap_or_default();
        let owner_scope = type_param_bounds_of_fqn_in_scope(db, &ctx.scope, &sup_fqn);

        if let Some((fid, tid)) = ctx.scope.lookup_type_by_fqn(&ctx.file_tree, &sup_fqn) {
            let tree = if fid == ctx.file_tree.file_id {
                ctx.file_tree.clone()
            } else {
                db.file_item_tree(fid)
            };
            let ty_item = &tree.types[tid];
            let pkg = tree.package.as_deref().unwrap_or("");
            let owner_mod = ctx.scope.file_module(fid);
            let top_fqn = workspace_top_level_fqn(db, &ctx.scope, &tree, ty_item);

            for &mid in &ty_item.members {
                let m = &tree.members[mid];
                if m.kind != MemberKind::Method || m.is_static || m.visibility == Visibility::Private
                {
                    continue;
                }
                if !access.is_member_accessible(
                    db,
                    &ctx.scope,
                    &sup_fqn,
                    pkg,
                    owner_mod,
                    Some(top_fqn.as_str()),
                    m.visibility,
                    false,
                    None,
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
                        db,
                        fid,
                        Some(&sup_fqn),
                        m.nullness_scope,
                        raw,
                        &m_scope,
                    )
                };
                let eff_scope = effective_nullness_scope_for_member_in_scope(
                    db,
                    &ctx.scope,
                    &sup_fqn,
                    m.nullness_scope,
                );
                process_override_method(
                    OverrideMethodInput {
                        name: &m.name,
                        visibility: m.visibility,
                        is_final: m.is_final,
                        is_abstract: m.is_abstract,
                        is_deprecated: m.is_deprecated,
                        type_params: &m.type_params,
                        type_ref: m.type_ref.as_deref(),
                        params: &m.params,
                        eff_scope,
                        subst: &subst,
                        owner_fqn: &sup_fqn,
                        workspace_decl: Some((fid, m.ast_id)),
                        binary_target: None,
                    },
                    &resolve_fn,
                    &declared_sigs,
                    &mut blocked_final_sigs,
                    &mut index_by_sig,
                    &mut results,
                );
            }
        } else if let Some(bin) = ctx.scope.get_binary_type(&sup_fqn) {
            let owner_mod = binary_origin_module(&bin.origin);
            let top_fqn = binary_top_level_fqn(ctx.scope.classpath(), bin);

            for m in &bin.members {
                if m.kind != MemberKind::Method || m.is_static {
                    continue;
                }
                let vis = if m.is_public {
                    Visibility::Public
                } else {
                    Visibility::Protected
                };
                if !access.is_member_accessible(
                    db,
                    &ctx.scope,
                    &sup_fqn,
                    &bin.package,
                    owner_mod,
                    Some(top_fqn.as_str()),
                    vis,
                    false,
                    None,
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
                process_override_method(
                    OverrideMethodInput {
                        name: &m.name,
                        visibility: vis,
                        is_final: m.is_final,
                        is_abstract: m.is_abstract,
                        is_deprecated: m.is_deprecated,
                        type_params: &m.type_params,
                        type_ref: m.type_ref.as_deref(),
                        params: &m.params,
                        eff_scope,
                        subst: &subst,
                        owner_fqn: &sup_fqn,
                        workspace_decl: None,
                        binary_target: Some(bin.to_target(Some(m.name.clone()))),
                    },
                    &resolve_fn,
                    &declared_sigs,
                    &mut blocked_final_sigs,
                    &mut index_by_sig,
                    &mut results,
                );
            }
        }
    }

    results
        .into_iter()
        .filter(|cand| {
            let sig: Vec<String> = cand
                .params
                .iter()
                .map(|(_, ty, _)| erased_ty_key(ty, ""))
                .collect();
            !blocked_final_sigs.contains(&(cand.name.clone(), sig))
        })
        .collect()
}

struct OverrideMethodInput<'a> {
    name: &'a SmolStr,
    visibility: Visibility,
    is_final: bool,
    is_abstract: bool,
    is_deprecated: bool,
    type_params: &'a [SmolStr],
    type_ref: Option<&'a str>,
    params: &'a [ParamSummary],
    eff_scope: NullnessScope,
    subst: &'a Substitution,
    owner_fqn: &'a str,
    workspace_decl: Option<(FileId, AstId)>,
    binary_target: Option<BinaryTarget>,
}

fn process_override_method(
    input: OverrideMethodInput<'_>,
    resolve_fn: &dyn Fn(&str) -> Ty,
    declared_sigs: &FxHashSet<(SmolStr, Vec<String>)>,
    blocked_final_sigs: &mut FxHashSet<(SmolStr, Vec<String>)>,
    index_by_sig: &mut FxHashMap<(SmolStr, Vec<String>), usize>,
    results: &mut Vec<OverrideCandidate>,
) {
    let mut sub_params = Vec::with_capacity(input.params.len());
    let mut erased_sig = Vec::with_capacity(input.params.len());

    for (idx, p) in input.params.iter().enumerate() {
        let raw_ty = resolve_fn(&p.type_ref);
        let base_ty = input.subst.apply_covariant(&raw_ty);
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
        sub_params.push((pname, param_ty, p.is_varargs));
    }

    let sig_key = (input.name.clone(), erased_sig);
    if declared_sigs.contains(&sig_key) || blocked_final_sigs.contains(&sig_key) {
        return;
    }
    if input.is_final {
        blocked_final_sigs.insert(sig_key);
        return;
    }
    if let Some(&existing_idx) = index_by_sig.get(&sig_key) {
        if !input.is_abstract && let Some(existing) = results.get_mut(existing_idx) {
            existing.must_implement = false;
        }
        return;
    }

    let return_ty = match input.type_ref {
        Some("void") | None => Ty::Void,
        Some(raw) => input.subst.apply_covariant(&resolve_fn(raw)),
    };
    let out_vis = match input.visibility {
        Visibility::Public => Visibility::Public,
        _ => Visibility::Protected,
    };

    index_by_sig.insert(sig_key, results.len());
    results.push(OverrideCandidate {
        name: input.name.clone(),
        visibility: out_vis,
        type_params: input.type_params.to_vec(),
        return_ty,
        params: sub_params,
        owner_fqn: input.owner_fqn.to_string(),
        must_implement: input.is_abstract,
        is_deprecated: input.is_deprecated,
        workspace_decl: input.workspace_decl,
        binary_target: input.binary_target,
    });
}
