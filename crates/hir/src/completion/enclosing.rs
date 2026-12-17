//! Enclosing-type and static-import member completion candidates.

use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{
    SyntaxNode, TextSize,
    ext::{has_direct_token, has_modifier},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    DefDatabase, FileId, MemberKind, Substitution, Ty, TypeKind,
    hierarchy::linearized_supertypes_in_scope,
    infer::InferCtx,
    symbols::{ImportKind, extract_field_decl, extract_local_type_symbol, extract_method_or_ctor},
    ty::resolve_type_ref_in_file_for_member,
};

use super::{
    AccessCtx, CompletionMemberCandidate, CompletionMemberKind,
    members::{
        MemberCandidateInput, MemberCollectOpts, MemberFilter, collect_members_for_ty,
        collect_owner_members_raw, erased_ty_key, is_fqn_interface, push_member_candidate,
    },
    token_at_completion_offset,
};

/// Accessible enclosing-type members (direct + inherited) and static-imported members at an offset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnclosingAndStaticMembers {
    pub enclosing_members: Vec<CompletionMemberCandidate>,
    pub static_imported_members: Vec<CompletionMemberCandidate>,
}

/// Collects accessible direct & inherited members of enclosing types (respecting `static`
/// boundaries) and static-imported members visible at `offset`.
#[must_use]
pub fn collect_enclosing_and_static_import_members(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> EnclosingAndStaticMembers {
    let root = db.syntax_tree(file_id);
    let offset_size = TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return EnclosingAndStaticMembers::default();
    }

    let ctx = InferCtx::new(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);
    let start_node = token_at_completion_offset(&root, offset_size)
        .and_then(|t| t.parent())
        .unwrap_or(root);

    let mut enclosing_members = Vec::new();
    let mut seen_enc_methods: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();
    let mut seen_enc_non_methods: FxHashSet<SmolStr> = FxHashSet::default();
    let mut only_static = false;

    for ancestor in start_node.ancestors() {
        match ancestor.kind() {
            METHOD_DECL if has_modifier(&ancestor, STATIC_KW) => {
                only_static = true;
            }
            FIELD_DECL | INITIALIZER
                if has_modifier(&ancestor, STATIC_KW) || has_direct_token(&ancestor, STATIC_KW) =>
            {
                only_static = true;
            }
            NEW_EXPR
                if ancestor
                    .children()
                    .find(|n| n.kind() == CLASS_BODY)
                    .is_some_and(|b| b.text_range().contains_inclusive(offset_size)) =>
            {
                if let Some(body) = ancestor.children().find(|n| n.kind() == CLASS_BODY) {
                    collect_anonymous_body_members(
                        &ctx,
                        &body,
                        only_static,
                        &mut seen_enc_methods,
                        &mut seen_enc_non_methods,
                        &mut enclosing_members,
                    );
                }
                if let Some(path_type) = ancestor.children().find(|n| n.kind() == PATH_TYPE) {
                    let base_ty = ctx.resolve_type_node(&path_type, &ancestor);
                    if !matches!(base_ty, Ty::Unknown) {
                        for mut cand in collect_members_for_ty(
                            &ctx,
                            &access,
                            &base_ty,
                            MemberCollectOpts {
                                include_instance: !only_static,
                                include_static: true,
                                exclude_abstract: false,
                                enforce_protected_receiver: false,
                                include_nested_types: false,
                            },
                        ) {
                            cand.inheritance_depth += 1;
                            if dedup_member_candidate(
                                &cand,
                                &mut seen_enc_methods,
                                &mut seen_enc_non_methods,
                            ) {
                                enclosing_members.push(cand);
                            }
                        }
                    }
                }
            }
            k if TypeKind::from_syntax(k).is_some() => {
                if let Some(fqn) = ctx.type_fqn_for_decl(&ancestor) {
                    let self_ty = ctx.parameterized_self_ty(&fqn);
                    for cand in collect_members_for_ty(
                        &ctx,
                        &access,
                        &self_ty,
                        MemberCollectOpts {
                            include_instance: !only_static,
                            include_static: true,
                            exclude_abstract: false,
                            enforce_protected_receiver: false,
                            include_nested_types: false,
                        },
                    ) {
                        if dedup_member_candidate(
                            &cand,
                            &mut seen_enc_methods,
                            &mut seen_enc_non_methods,
                        ) {
                            enclosing_members.push(cand);
                        }
                    }
                    if has_modifier(&ancestor, STATIC_KW)
                        || matches!(
                            k,
                            INTERFACE_DECL | ENUM_DECL | RECORD_DECL | ANNOTATION_TYPE_DECL
                        )
                    {
                        only_static = true;
                    }
                } else if let Some(local_ty) = extract_local_type_symbol(file_id, &ancestor) {
                    collect_local_type_members(
                        &ctx,
                        &access,
                        &local_ty,
                        &ancestor,
                        only_static,
                        &mut seen_enc_methods,
                        &mut seen_enc_non_methods,
                        &mut enclosing_members,
                    );
                    if local_ty.is_static
                        || matches!(
                            local_ty.kind,
                            TypeKind::Interface
                                | TypeKind::Enum
                                | TypeKind::Record
                                | TypeKind::Annotation
                        )
                    {
                        only_static = true;
                    }
                }
            }
            _ => {}
        }
    }

    // JEP 512 compact-source top-level members.
    for &mid in &ctx.file_tree.top_level_members {
        let m = &ctx.file_tree.members[mid];
        if m.kind == MemberKind::Constructor || (only_static && !m.is_static) {
            continue;
        }
        let mut m_scope = std::collections::BTreeMap::new();
        for tp in &m.type_params {
            m_scope.insert(
                tp.clone(),
                m.type_param_bounds.get(tp).cloned().unwrap_or_default(),
            );
        }
        let resolve_fn = |raw: &str| {
            resolve_type_ref_in_file_for_member(
                ctx.db,
                file_id,
                None,
                m.nullness_scope,
                raw,
                &m_scope,
            )
        };
        let eff_scope = ctx.effective_scope_at(&start_node);
        push_member_candidate(
            MemberCandidateInput {
                name: &m.name,
                kind: m.kind,
                is_static: m.is_static,
                is_deprecated: m.is_deprecated,
                is_java_lang_object: false,
                depth: 0,
                owner_fqn: "",
                type_ref: m.type_ref.as_deref(),
                params: &m.params,
                type_params: &m.type_params,
                eff_scope,
                subst: &Substitution::default(),
                is_raw: false,
                workspace_decl: Some((file_id, m.ast_id)),
                binary_target: None,
            },
            &resolve_fn,
            &mut seen_enc_methods,
            &mut seen_enc_non_methods,
            &mut enclosing_members,
        );
    }

    // Static single and static on-demand imports.
    let mut static_imported_members = Vec::new();
    let mut seen_imp_methods: FxHashSet<(SmolStr, Vec<String>)> = FxHashSet::default();
    let mut seen_imp_non_methods: FxHashSet<SmolStr> = FxHashSet::default();

    for (_, imp) in ctx.file_tree.imports.iter() {
        if imp.kind == ImportKind::StaticSingle && imp.path.len() >= 2 {
            let owner_fqn = imp.path[..imp.path.len() - 1].join(".");
            let Some(member_name) = imp.path.last() else {
                continue;
            };
            collect_static_import_from_owner(
                &ctx,
                &access,
                &owner_fqn,
                Some(member_name.as_str()),
                &mut seen_imp_methods,
                &mut seen_imp_non_methods,
                &mut static_imported_members,
            );
        }
    }
    for (_, imp) in ctx.file_tree.imports.iter() {
        if imp.kind == ImportKind::StaticOnDemand && !imp.path.is_empty() {
            let owner_fqn = imp.path.join(".");
            collect_static_import_from_owner(
                &ctx,
                &access,
                &owner_fqn,
                None,
                &mut seen_imp_methods,
                &mut seen_imp_non_methods,
                &mut static_imported_members,
            );
        }
    }

    EnclosingAndStaticMembers {
        enclosing_members,
        static_imported_members,
    }
}

fn dedup_member_candidate(
    cand: &CompletionMemberCandidate,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
) -> bool {
    match cand.kind {
        CompletionMemberKind::Method | CompletionMemberKind::RecordComponent => {
            let sig = cand
                .params
                .iter()
                .map(|p| erased_ty_key(&p.ty, ""))
                .collect();
            seen_methods.insert((cand.name.clone(), sig))
        }
        CompletionMemberKind::Field | CompletionMemberKind::EnumConstant => {
            seen_non_methods.insert(cand.name.clone())
        }
        _ => true,
    }
}

fn collect_anonymous_body_members(
    ctx: &InferCtx<'_>,
    body: &SyntaxNode,
    only_static: bool,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
    out: &mut Vec<CompletionMemberCandidate>,
) {
    let mut raw_members = Vec::new();
    for child in body.children() {
        match child.kind() {
            FIELD_DECL => {
                extract_field_decl(ctx.file_id, &child, None, None, &mut raw_members);
            }
            METHOD_DECL => {
                if let Some(m) = extract_method_or_ctor(ctx.file_id, &child, None, MemberKind::Method) {
                    raw_members.push(m);
                }
            }
            _ => {}
        }
    }
    let eff_scope = ctx.effective_scope_at(body);
    for m in raw_members {
        if only_static && !m.is_static {
            continue;
        }
        let resolve_fn = |raw: &str| ctx.resolve_type_str(raw, body);
        push_member_candidate(
            MemberCandidateInput {
                name: &m.name,
                kind: m.kind,
                is_static: m.is_static,
                is_deprecated: m.is_deprecated,
                is_java_lang_object: false,
                depth: 0,
                owner_fqn: "",
                type_ref: m.type_ref.as_deref(),
                params: &m.params,
                type_params: &m.type_params,
                eff_scope,
                subst: &Substitution::default(),
                is_raw: false,
                workspace_decl: None,
                binary_target: None,
            },
            &resolve_fn,
            seen_methods,
            seen_non_methods,
            out,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "local type member collector threads contexts, site node, static flag, and output collections"
)]
fn collect_local_type_members(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    local_ty: &crate::TypeSymbol,
    type_node: &SyntaxNode,
    only_static: bool,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
    out: &mut Vec<CompletionMemberCandidate>,
) {
    let eff_scope = ctx.effective_scope_at(type_node);
    for m in &local_ty.members {
        if m.kind == MemberKind::Constructor || (only_static && !m.is_static) {
            continue;
        }
        let resolve_fn = |raw: &str| ctx.resolve_type_str(raw, type_node);
        push_member_candidate(
            MemberCandidateInput {
                name: &m.name,
                kind: m.kind,
                is_static: m.is_static,
                is_deprecated: m.is_deprecated,
                is_java_lang_object: false,
                depth: 0,
                owner_fqn: &local_ty.qualified_name,
                type_ref: m.type_ref.as_deref(),
                params: &m.params,
                type_params: &m.type_params,
                eff_scope,
                subst: &Substitution::default(),
                is_raw: false,
                workspace_decl: None,
                binary_target: None,
            },
            &resolve_fn,
            seen_methods,
            seen_non_methods,
            out,
        );
    }
    for sup_raw in local_ty.extends.iter().chain(local_ty.implements.iter()) {
        let sup_ty = ctx.resolve_type_str(sup_raw, type_node);
        if !matches!(sup_ty, Ty::Unknown) {
            for mut cand in collect_members_for_ty(
                ctx,
                access,
                &sup_ty,
                MemberCollectOpts {
                    include_instance: !only_static,
                    include_static: true,
                    exclude_abstract: false,
                    enforce_protected_receiver: false,
                    include_nested_types: false,
                },
            ) {
                cand.inheritance_depth += 1;
                if dedup_member_candidate(&cand, seen_methods, seen_non_methods) {
                    out.push(cand);
                }
            }
        }
    }
}

fn collect_static_import_from_owner(
    ctx: &InferCtx<'_>,
    access: &AccessCtx,
    owner_fqn: &str,
    member_name: Option<&str>,
    seen_methods: &mut FxHashSet<(SmolStr, Vec<String>)>,
    seen_non_methods: &mut FxHashSet<SmolStr>,
    out: &mut Vec<CompletionMemberCandidate>,
) {
    let mut temp = Vec::new();
    let mut tmp_methods = FxHashSet::default();
    let mut tmp_non_methods = FxHashSet::default();
    let mut owners = vec![(owner_fqn.to_string(), false, false)];
    for sup in linearized_supertypes_in_scope(ctx.db, &ctx.scope, owner_fqn) {
        let is_iface = is_fqn_interface(ctx.db, &ctx.scope, &sup);
        owners.push((sup, is_iface, true));
    }
    for (depth, (fqn, is_iface_super, is_super)) in owners.into_iter().enumerate() {
        collect_owner_members_raw(
            ctx,
            access,
            &fqn,
            &Substitution::default(),
            false,
            None,
            depth,
            MemberFilter {
                include_instance: false,
                include_static: true,
                include_static_methods: !is_super || !is_iface_super,
                exclude_abstract: false,
                include_nested_types: false,
            },
            &mut tmp_methods,
            &mut tmp_non_methods,
            &mut temp,
        );
    }
    for cand in temp {
        if let Some(target_name) = member_name
            && cand.name != target_name
        {
            continue;
        }
        if dedup_member_candidate(&cand, seen_methods, seen_non_methods) {
            out.push(cand);
        }
    }
}
