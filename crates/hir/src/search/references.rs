use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{
    SyntaxNode, SyntaxToken,
    ext::{has_direct_token, path_segments},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    DefDatabase, FileId, MemberKind, ParamSummary, TypeKind, Visibility,
    hierarchy::{find_overriding_methods, linearized_supertypes_in_scope},
    item_tree::MemberId,
    resolve::{self, ResolveCtx, ResolvedTarget},
    scope::VisibleScope,
    symbols::{ImportKind, format_params_types_signature},
    ty::{
        Ty, resolve_binary_type_ref_for_member, resolve_type_ref_in_file_for_member,
        type_param_bounds_of_fqn_in_scope,
    },
};

use super::{
    ReferenceAccess, ReferenceMatch, ResolvedAnchor, SearchTarget, resolve_search_anchor,
    unwrap_resolved_target, walk_to_override_root,
};

/// Finds all workspace references (and optionally declarations) to the symbol at `offset` in
/// `file_id`.
#[must_use]
pub fn find_references(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
    include_declaration: bool,
) -> Vec<ReferenceMatch> {
    let Some((target, anchor)) = resolve_search_anchor(db, file_id, offset) else {
        return Vec::new();
    };
    search_references(db, file_id, &target, &anchor, include_declaration, false)
}

/// Finds all in-file occurrences of the symbol at `offset` in `file_id`, classified as
/// `Read`, `Write`, or `Declaration`.
#[must_use]
pub fn document_highlights(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Vec<ReferenceMatch> {
    let Some((target, anchor)) = resolve_search_anchor(db, file_id, offset) else {
        return Vec::new();
    };
    search_references(db, file_id, &target, &anchor, true, true)
}

struct SearchQuery<'a> {
    target: &'a SearchTarget,
    anchor: &'a ResolvedAnchor,
    ident_name: SmolStr,
    override_family: FxHashSet<(FileId, MemberId)>,
    root_owner: Option<String>,
    include_declaration: bool,
}

fn search_references(
    db: &dyn DefDatabase,
    origin_file_id: FileId,
    target: &SearchTarget,
    anchor: &ResolvedAnchor,
    include_declaration: bool,
    single_file_only: bool,
) -> Vec<ReferenceMatch> {
    let ident_name = target_ident_name(target);
    let (override_family, root_owner) = build_override_family(db, target, anchor);

    let query = SearchQuery {
        target,
        anchor,
        ident_name,
        override_family,
        root_owner,
        include_declaration,
    };

    let mut matches = Vec::new();

    if single_file_only
        || anchor.is_local_type_or_member
        || matches!(
            target,
            SearchTarget::Local { .. } | SearchTarget::TypeParam { .. }
        )
    {
        let target_fid = match target {
            SearchTarget::Local { file_id, .. } | SearchTarget::TypeParam { file_id, .. } => {
                *file_id
            }
            _ => origin_file_id,
        };
        collect_file_matches(db, target_fid, &query, &mut matches);
    } else {
        let ws_files = db.workspace_files();
        let mut seen_origin = false;
        for &cand_fid in ws_files.iter() {
            db.unwind_if_revision_cancelled();
            if cand_fid == origin_file_id {
                seen_origin = true;
            }
            let text = db.file_text(cand_fid);
            if !text.contains(query.ident_name.as_str()) {
                continue;
            }
            collect_file_matches(db, cand_fid, &query, &mut matches);
        }
        if !seen_origin {
            let text = db.file_text(origin_file_id);
            if text.contains(query.ident_name.as_str()) {
                collect_file_matches(db, origin_file_id, &query, &mut matches);
            }
        }
    }

    matches.sort_by(|a, b| {
        a.file_id
            .cmp(&b.file_id)
            .then_with(|| a.range.start().cmp(&b.range.start()))
            .then_with(|| a.range.end().cmp(&b.range.end()))
    });
    matches.dedup_by_key(|m| (m.file_id, m.range));
    matches
}

fn target_ident_name(target: &SearchTarget) -> SmolStr {
    match target {
        SearchTarget::Local { name, .. } | SearchTarget::TypeParam { name, .. } => name.clone(),
        SearchTarget::Type { simple_name, .. } => simple_name.clone(),
        SearchTarget::Member { name, .. } => name.clone(),
        SearchTarget::Package { fqn } => SmolStr::new(fqn.rsplit('.').next().unwrap_or(fqn)),
    }
}

fn build_override_family(
    db: &dyn DefDatabase,
    target: &SearchTarget,
    anchor: &ResolvedAnchor,
) -> (FxHashSet<(FileId, MemberId)>, Option<String>) {
    let SearchTarget::Member {
        owner_fqn,
        kind: MemberKind::Method,
        name,
        override_root,
        ..
    } = target
    else {
        return (FxHashSet::default(), None);
    };
    if anchor.is_static || anchor.is_private || owner_fqn.is_empty() {
        return (FxHashSet::default(), None);
    }

    let root = override_root
        .as_ref()
        .map(|(o, _)| o.clone())
        .unwrap_or_else(|| owner_fqn.clone());

    let mut family = FxHashSet::default();
    let scope = VisibleScope::flat(db);
    let target_params = lookup_member_params(
        db,
        &scope,
        anchor.decl_file_id,
        owner_fqn,
        name,
        anchor.param_count,
        target,
    );

    if let Some((root_fid, root_tid)) = scope.get_workspace_type(&root) {
        let tree = db.file_item_tree(root_fid);
        for &mid in &tree.types[root_tid].members {
            let m = &tree.members[mid];
            if m.kind == MemberKind::Method
                && !m.is_static
                && m.visibility != Visibility::Private
                && m.name == *name
                && m.params.len() == anchor.param_count
                && (root != *owner_fqn
                    || target.params_sig_str().is_none_or(|sig| {
                        format_params_types_signature(&m.params) == sig
                    }))
                && params_compatible_for_override(
                    db,
                    &scope,
                    anchor.decl_file_id,
                    owner_fqn,
                    target_params.as_deref(),
                    Some(root_fid),
                    &root,
                    &m.params,
                )
            {
                family.insert((root_fid, mid));
            }
        }
    }
    for (sub_fid, sub_mid) in find_overriding_methods(db, &root, name, anchor.param_count) {
        let tree = db.file_item_tree(sub_fid);
        let m = &tree.members[sub_mid];
        if m.visibility != Visibility::Private
            && params_compatible_for_override(
                db,
                &scope,
                anchor.decl_file_id,
                owner_fqn,
                target_params.as_deref(),
                Some(sub_fid),
                m.owner_type.as_deref().unwrap_or(""),
                &m.params,
            )
        {
            family.insert((sub_fid, sub_mid));
        }
    }
    (family, Some(root))
}

fn lookup_member_params(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    decl_fid: Option<FileId>,
    owner_fqn: &str,
    name: &SmolStr,
    param_count: usize,
    target: &SearchTarget,
) -> Option<Vec<ParamSummary>> {
    let target_sig = target.params_sig_str();
    if let Some(fid) = decl_fid {
        let tree = db.file_item_tree(fid);
        if let Some((_, ty)) = tree.find_type_by_fqn(owner_fqn) {
            for &mid in &ty.members {
                let m = &tree.members[mid];
                if m.kind == MemberKind::Method
                    && m.name == *name
                    && m.params.len() == param_count
                    && target_sig.is_none_or(|sig| format_params_types_signature(&m.params) == sig)
                {
                    return Some(m.params.clone());
                }
            }
        }
    } else if let Some(bin) = scope.get_binary_type(owner_fqn) {
        for m in &bin.members {
            if m.kind == MemberKind::Method
                && m.name == *name
                && m.params.len() == param_count
                && target_sig.is_none_or(|sig| format_params_types_signature(&m.params) == sig)
            {
                return Some(m.params.clone());
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn params_compatible_for_override(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    a_fid: Option<FileId>,
    a_owner: &str,
    a_params: Option<&[ParamSummary]>,
    b_fid: Option<FileId>,
    b_owner: &str,
    b_params: &[ParamSummary],
) -> bool {
    let Some(a_params) = a_params else {
        return true;
    };
    if a_params.len() != b_params.len() {
        return false;
    }
    if a_owner == b_owner {
        return format_params_types_signature(a_params) == format_params_types_signature(b_params);
    }
    let a_bounds = type_param_bounds_of_fqn_in_scope(db, scope, a_owner);
    let b_bounds = type_param_bounds_of_fqn_in_scope(db, scope, b_owner);
    for (pa, pb) in a_params.iter().zip(b_params.iter()) {
        let ta = resolve_param_ty(db, scope, a_fid, a_owner, &pa.type_ref, &a_bounds);
        let tb = resolve_param_ty(db, scope, b_fid, b_owner, &pb.type_ref, &b_bounds);
        if !param_tys_override_compatible(&ta, &tb) {
            return false;
        }
    }
    true
}

fn resolve_param_ty(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    fid: Option<FileId>,
    owner_fqn: &str,
    raw: &str,
    bounds: &std::collections::BTreeMap<SmolStr, Vec<String>>,
) -> Ty {
    match fid {
        Some(fid) => resolve_type_ref_in_file_for_member(
            db,
            fid,
            (!owner_fqn.is_empty()).then_some(owner_fqn),
            crate::NullnessScope::Inherited,
            raw,
            bounds,
        ),
        None => {
            let Some(bin) = scope.get_binary_type(owner_fqn) else {
                return Ty::Unknown;
            };
            resolve_binary_type_ref_for_member(
                scope.classpath(),
                bin,
                crate::NullnessScope::Inherited,
                raw,
                bounds,
            )
        }
    }
}

fn param_tys_override_compatible(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Unknown, _) | (_, Ty::Unknown) | (Ty::TypeVar { .. }, _) | (_, Ty::TypeVar { .. }) => {
            true
        }
        (Ty::Primitive(pa), Ty::Primitive(pb)) => pa == pb,
        (Ty::Primitive(_), _) | (_, Ty::Primitive(_)) => false,
        (Ty::Array { elem: ea, .. }, Ty::Array { elem: eb, .. }) => {
            param_tys_override_compatible(ea, eb)
        }
        (Ty::Class { fqn: fa, .. }, Ty::Class { fqn: fb, .. }) => fa == fb,
        _ => true,
    }
}

fn collect_file_matches(
    db: &dyn DefDatabase,
    file_id: FileId,
    query: &SearchQuery<'_>,
    out: &mut Vec<ReferenceMatch>,
) {
    let root = db.syntax_tree(file_id);
    let subtree = narrow_search_subtree(&root, query.target, query.anchor);
    let file_tree = db.file_item_tree(file_id);
    let ast_id_map = db.ast_id_map(file_id);
    let scope = VisibleScope::for_file(db, file_id);
    let ctx = ResolveCtx {
        db,
        file_id,
        file_tree: &file_tree,
        ast_id_map: &ast_id_map,
        scope: &scope,
    };

    let is_ctor_target = matches!(
        query.target,
        SearchTarget::Member {
            kind: MemberKind::Constructor,
            ..
        }
    );

    for token in subtree
        .descendants_with_tokens()
        .filter_map(|el| el.into_token())
    {
        match token.kind() {
            IDENT if token.text() == query.ident_name.as_str() => {
                if let Some(access) = match_ident_token(ctx, &token, query)
                    && should_emit(query, &token, access)
                {
                    out.push(ReferenceMatch {
                        file_id,
                        range: token.text_range(),
                        access,
                    });
                }
            }
            THIS_KW | SUPER_KW | NEW_KW if is_ctor_target => {
                if let Some(resolved) = resolve::resolve_target_at_token(ctx, &token)
                    && matches_resolved(ctx, query, resolved)
                {
                    out.push(ReferenceMatch {
                        file_id,
                        range: token.text_range(),
                        access: ReferenceAccess::Read,
                    });
                }
            }
            _ => {}
        }
    }
}

fn should_emit(query: &SearchQuery<'_>, token: &SyntaxToken, access: ReferenceAccess) -> bool {
    if query.include_declaration {
        return true;
    }
    if access != ReferenceAccess::Declaration {
        return true;
    }
    // For Type targets, constructor declarations (`Foo() {}`) are included as references to the
    // type; only the Type's own declaration (`class Foo`) is excluded when `include_declaration`
    // is false.
    if matches!(query.target, SearchTarget::Type { .. }) {
        let is_type_decl_name = token.parent().is_some_and(|p| {
            p.kind() == NAME
                && p.parent()
                    .is_some_and(|gp| TypeKind::from_syntax(gp.kind()).is_some())
        });
        return !is_type_decl_name;
    }
    false
}

fn narrow_search_subtree(
    root: &SyntaxNode,
    target: &SearchTarget,
    anchor: &ResolvedAnchor,
) -> SyntaxNode {
    match target {
        SearchTarget::Local { focus_range, .. } => {
            if let Some(tok) = root.token_at_offset(focus_range.start()).right_biased()
                && let Some(scope_node) = tok.parent_ancestors().find(|n| {
                    matches!(
                        n.kind(),
                        METHOD_DECL | CONSTRUCTOR_DECL | INITIALIZER | FIELD_DECL | SOURCE_FILE
                    )
                })
            {
                return scope_node;
            }
        }
        SearchTarget::TypeParam { focus_range, .. } => {
            if let Some(tok) = root.token_at_offset(focus_range.start()).right_biased()
                && let Some(scope_node) = tok.parent_ancestors().find(|n| {
                    TypeKind::from_syntax(n.kind()).is_some()
                        || matches!(n.kind(), METHOD_DECL | CONSTRUCTOR_DECL)
                })
            {
                return scope_node;
            }
        }
        _ if anchor.is_local_type_or_member => {
            if let Some(focus_range) = anchor.decl_focus_range
                && let Some(tok) = root.token_at_offset(focus_range.start()).right_biased()
                && let Some(scope_node) = tok.parent_ancestors().find(|n| {
                    matches!(
                        n.kind(),
                        METHOD_DECL | CONSTRUCTOR_DECL | INITIALIZER | FIELD_DECL | SOURCE_FILE
                    )
                })
            {
                return scope_node;
            }
        }
        _ => {}
    }
    root.clone()
}

fn match_ident_token(
    ctx: ResolveCtx<'_>,
    token: &SyntaxToken,
    query: &SearchQuery<'_>,
) -> Option<ReferenceAccess> {
    let parent = token.parent()?;
    if !matches!(parent.kind(), NAME | NAME_REF) {
        return None;
    }

    // Check `new Foo(args)` when targeting a specific Constructor overload.
    if let SearchTarget::Member {
        kind: MemberKind::Constructor,
        ..
    } = query.target
        && parent.kind() == NAME_REF
        && let Some(path_type) = parent.parent().filter(|n| n.kind() == PATH_TYPE)
        && let Some(new_expr) = path_type.parent().filter(|n| n.kind() == NEW_EXPR)
        && is_rightmost_name_ref(&path_type, &parent)
        && let Some(ctor_target) = resolve::resolve_new_expr_constructor(ctx, &new_expr)
    {
        if matches_resolved(ctx, query, ctor_target) {
            return Some(ReferenceAccess::Read);
        }
        return None;
    }

    // Check `import static pkg.Foo.bar;` for static method overloads.
    if let SearchTarget::Member {
        owner_fqn,
        kind: MemberKind::Method,
        name,
        ..
    } = query.target
        && query.anchor.is_static
        && parent.kind() == NAME_REF
        && let Some(path_node) = parent.parent().filter(|n| n.kind() == PATH)
        && let Some(import_decl) = path_node.parent().filter(|n| n.kind() == IMPORT_DECL)
        && is_rightmost_name_ref(&path_node, &parent)
        && matches_static_single_import(ctx, &import_decl, &path_node, owner_fqn, name, query.anchor.decl_file_id)
    {
        return Some(ReferenceAccess::Read);
    }

    let resolved = resolve::resolve_target_at_token(ctx, token)?;
    if matches_resolved(ctx, query, resolved) {
        Some(classify_reference_access(token))
    } else {
        None
    }
}

fn is_rightmost_name_ref(container: &SyntaxNode, name_ref: &SyntaxNode) -> bool {
    container
        .children()
        .filter(|n| n.kind() == NAME_REF)
        .last()
        .is_some_and(|last| last.text_range() == name_ref.text_range())
}

fn matches_static_single_import(
    ctx: ResolveCtx<'_>,
    import_decl: &SyntaxNode,
    path_node: &SyntaxNode,
    target_owner_fqn: &str,
    target_name: &str,
    target_decl_file_id: Option<FileId>,
) -> bool {
    let Some(import_ast_id) = ctx.ast_id_map.find_by_full(import_decl.text_range()) else {
        return false;
    };
    let Some((_, import_tree)) = ctx
        .file_tree
        .imports
        .iter()
        .find(|(_, imp)| imp.ast_id == import_ast_id)
    else {
        return false;
    };
    if import_tree.kind != ImportKind::StaticSingle {
        return false;
    }
    let segs = path_segments(path_node);
    if segs.len() < 2 || segs.last().map(String::as_str) != Some(target_name) {
        return false;
    }
    let owner_fqn = segs[..segs.len() - 1].join(".");
    if owner_fqn != target_owner_fqn {
        return false;
    }
    match target_decl_file_id {
        Some(df) => ctx
            .scope
            .lookup_type_by_fqn(ctx.file_tree, &owner_fqn)
            .is_some_and(|(fid, _)| fid == df),
        None => ctx.scope.contains_binary_type(&owner_fqn),
    }
}

fn matches_resolved(
    ctx: ResolveCtx<'_>,
    query: &SearchQuery<'_>,
    resolved: ResolvedTarget,
) -> bool {
    let unwrapped = unwrap_resolved_target(resolved);
    match query.target {
        SearchTarget::Local {
            file_id,
            focus_range,
            ..
        } => matches!(
            unwrapped,
            ResolvedTarget::Local(l) if l.file_id == *file_id && l.selection_range == *focus_range
        ),
        SearchTarget::TypeParam {
            file_id,
            focus_range,
            ..
        } => matches!(
            unwrapped,
            ResolvedTarget::TypeParam(tp) if tp.file_id == *file_id && tp.selection_range == *focus_range
        ),
        SearchTarget::Package { fqn } => matches!(
            unwrapped,
            ResolvedTarget::Package(p) if p == *fqn
        ),
        SearchTarget::Type { fqn, .. } => match unwrapped {
            ResolvedTarget::IndexedType(fid, tid) => {
                let tree = ctx.db.file_item_tree(fid);
                tree.types[tid].qualified_name == *fqn
                    && query.anchor.decl_file_id.is_none_or(|df| df == fid)
            }
            ResolvedTarget::LocalType(ty) => {
                ty.qualified_name == *fqn
                    && query.anchor.decl_file_id == Some(ty.file_id)
                    && query.anchor.decl_focus_range == Some(ty.selection_range)
            }
            ResolvedTarget::BinaryType(b_fqn) => {
                b_fqn == *fqn && query.anchor.decl_file_id.is_none()
            }
            // Constructor declarations of the target type count as references to the type.
            ResolvedTarget::IndexedMember(fid, mid) => {
                let tree = ctx.db.file_item_tree(fid);
                let m = &tree.members[mid];
                m.kind == MemberKind::Constructor
                    && m.owner_type.as_deref() == Some(fqn.as_str())
                    && query.anchor.decl_file_id.is_none_or(|df| df == fid)
            }
            ResolvedTarget::LocalMember(m) => {
                m.kind == MemberKind::Constructor
                    && m.owner_type.as_deref() == Some(fqn.as_str())
                    && query.anchor.decl_file_id == Some(m.file_id)
            }
            _ => false,
        },
        SearchTarget::Member {
            owner_fqn,
            kind,
            name,
            params_sig,
            ..
        } => matches_member_target(
            ctx,
            query,
            unwrapped,
            owner_fqn,
            *kind,
            name,
            params_sig.as_deref(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn matches_member_target(
    ctx: ResolveCtx<'_>,
    query: &SearchQuery<'_>,
    unwrapped: ResolvedTarget,
    target_owner_fqn: &str,
    target_kind: MemberKind,
    target_name: &SmolStr,
    target_params_sig: Option<&str>,
) -> bool {
    let is_override_method =
        target_kind == MemberKind::Method && !query.anchor.is_static && !query.anchor.is_private;

    match unwrapped {
        ResolvedTarget::IndexedMember(fid, mid) => {
            let tree = ctx.db.file_item_tree(fid);
            let m = &tree.members[mid];
            if m.kind != target_kind || m.name != *target_name {
                return false;
            }
            let cand_owner = m.owner_type.as_deref().unwrap_or("");
            let cand_sig = matches!(m.kind, MemberKind::Method | MemberKind::Constructor)
                .then(|| format_params_types_signature(&m.params));
            if !is_override_method {
                return cand_owner == target_owner_fqn
                    && cand_sig.as_deref() == target_params_sig
                    && query.anchor.decl_file_id == Some(fid);
            }
            if m.is_static
                || m.visibility == Visibility::Private
                || m.params.len() != query.anchor.param_count
            {
                return false;
            }
            if cand_owner == target_owner_fqn && cand_sig.as_deref() != target_params_sig {
                return false;
            }
            if !query.override_family.contains(&(fid, mid)) {
                return false;
            }
            verify_override_root_scope(ctx, query, cand_owner, target_name, m.params.len(), fid)
        }
        ResolvedTarget::LocalMember(m) => {
            if m.kind != target_kind || m.name != *target_name {
                return false;
            }
            if is_override_method
                && !m.is_static
                && m.visibility != Visibility::Private
                && m.params.len() == query.anchor.param_count
                && let Some(root_owner) = query.root_owner.as_deref()
                && local_or_anon_method_overrides(ctx, m.file_id, m.selection_range, root_owner)
            {
                return true;
            }
            if !query.anchor.is_local_type_or_member {
                return false;
            }
            let cand_sig = matches!(m.kind, MemberKind::Method | MemberKind::Constructor)
                .then(|| format_params_types_signature(&m.params));
            m.owner_type.as_deref().unwrap_or("") == target_owner_fqn
                && cand_sig.as_deref() == target_params_sig
                && query.anchor.decl_file_id == Some(m.file_id)
                && query.anchor.decl_focus_range == Some(m.selection_range)
        }
        ResolvedTarget::BinaryMember {
            owner_fqn: cand_owner,
            member_index,
        } => {
            let Some(bin) = ctx.scope.get_binary_type(&cand_owner) else {
                return false;
            };
            let Some(m) = bin.members.get(member_index) else {
                return false;
            };
            if m.kind != target_kind || m.name != *target_name {
                return false;
            }
            if !is_override_method {
                let cand_sig = matches!(m.kind, MemberKind::Method | MemberKind::Constructor)
                    .then(|| format_params_types_signature(&m.params));
                return cand_owner == target_owner_fqn
                    && cand_sig.as_deref() == target_params_sig
                    && query.anchor.decl_file_id.is_none();
            }
            if m.is_static || m.params.len() != query.anchor.param_count {
                return false;
            }
            let Some(root_owner) = query.root_owner.as_deref() else {
                return false;
            };
            cand_owner == root_owner
                || linearized_supertypes_in_scope(ctx.db, ctx.scope, &cand_owner)
                    .iter()
                    .any(|s| s == root_owner)
        }
        _ => false,
    }
}

fn verify_override_root_scope(
    ctx: ResolveCtx<'_>,
    query: &SearchQuery<'_>,
    cand_owner: &str,
    method_name: &str,
    param_count: usize,
    cand_fid: FileId,
) -> bool {
    let Some(root_owner) = query.root_owner.as_deref() else {
        return false;
    };
    let Some(expected_root_fid) = query.anchor.override_root_file_id else {
        // Root is binary (or not in workspace index): verify cand's root in cand's scope matches.
        let cand_scope = VisibleScope::for_file(ctx.db, cand_fid);
        let cand_root = walk_to_override_root(ctx.db, &cand_scope, cand_owner, method_name, param_count)
            .map(|(o, _)| o)
            .unwrap_or_else(|| cand_owner.to_string());
        return cand_root == root_owner;
    };

    if cand_owner == root_owner {
        return cand_fid == expected_root_fid;
    }
    let cand_scope = VisibleScope::for_file(ctx.db, cand_fid);
    let cand_root = walk_to_override_root(ctx.db, &cand_scope, cand_owner, method_name, param_count)
        .map(|(o, _)| o)
        .unwrap_or_else(|| cand_owner.to_string());
    cand_root == root_owner
        && cand_scope
            .get_workspace_type(&cand_root)
            .is_some_and(|(fid, _)| fid == expected_root_fid)
}

fn local_or_anon_method_overrides(
    ctx: ResolveCtx<'_>,
    decl_file_id: FileId,
    selection_range: syntax::TextRange,
    root_owner: &str,
) -> bool {
    if decl_file_id != ctx.file_id {
        return false;
    }
    let root = ctx.db.syntax_tree(decl_file_id);
    let Some(tok) = root.token_at_offset(selection_range.start()).right_biased() else {
        return false;
    };
    let Some(name_node) = tok.parent().filter(|n| n.kind() == NAME) else {
        return false;
    };
    let Some(method_decl) = name_node.parent().filter(|n| n.kind() == METHOD_DECL) else {
        return false;
    };
    let Some(body) = method_decl.parent() else {
        return false;
    };
    let Some(owner) = body.parent() else {
        return false;
    };
    if owner.kind() == NEW_EXPR {
        let Some(path_type) = owner.children().find(|n| n.kind() == PATH_TYPE) else {
            return false;
        };
        let segs = path_segments(&path_type);
        let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
        let Some(base_target) = resolve::resolve_type_segments(ctx, &path_type, &seg_refs) else {
            return false;
        };
        let base_fqn = match base_target {
            ResolvedTarget::IndexedType(fid, tid) => {
                ctx.db.file_item_tree(fid).types[tid].qualified_name.clone()
            }
            ResolvedTarget::BinaryType(fqn) => fqn,
            _ => return false,
        };
        return base_fqn == root_owner
            || linearized_supertypes_in_scope(ctx.db, ctx.scope, &base_fqn)
                .iter()
                .any(|s| s == root_owner);
    }
    if TypeKind::from_syntax(owner.kind()).is_some()
        && let Some(local_ty) = crate::symbols::extract_local_type_symbol(ctx.file_id, &owner)
    {
        for raw in local_ty.extends.iter().chain(local_ty.implements.iter()) {
            if let Some(segs) = crate::hierarchy::parse_type_ref_segments(raw) {
                let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
                if let Some(base_target) = resolve::resolve_type_segments(ctx, &owner, &seg_refs) {
                    let base_fqn = match base_target {
                        ResolvedTarget::IndexedType(fid, tid) => {
                            ctx.db.file_item_tree(fid).types[tid].qualified_name.clone()
                        }
                        ResolvedTarget::BinaryType(fqn) => fqn,
                        _ => continue,
                    };
                    if base_fqn == root_owner
                        || linearized_supertypes_in_scope(ctx.db, ctx.scope, &base_fqn)
                            .iter()
                            .any(|s| s == root_owner)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn classify_reference_access(token: &SyntaxToken) -> ReferenceAccess {
    if token.kind() != IDENT {
        return ReferenceAccess::Read;
    }
    let Some(parent) = token.parent() else {
        return ReferenceAccess::Read;
    };
    if parent.kind() == NAME {
        if parent.parent().is_some_and(|gp| gp.kind() != ANNOTATION_ARG) {
            return ReferenceAccess::Declaration;
        }
        return ReferenceAccess::Read;
    }
    if parent.kind() == NAME_REF
        && let Some(expr_node) = parent.parent()
        && matches!(expr_node.kind(), NAME_REF_EXPR | FIELD_ACCESS_EXPR)
    {
        let mut cur = expr_node;
        while let Some(p) = cur.parent() {
            if p.kind() == PAREN_EXPR {
                cur = p;
            } else {
                break;
            }
        }
        if let Some(outer) = cur.parent() {
            match outer.kind() {
                ASSIGN_EXPR => {
                    if outer
                        .children()
                        .next()
                        .is_some_and(|lhs| lhs.text_range() == cur.text_range())
                    {
                        return ReferenceAccess::Write;
                    }
                }
                UNARY_EXPR | POSTFIX_EXPR
                    if has_direct_token(&outer, PLUS2) || has_direct_token(&outer, MINUS2) =>
                {
                    return ReferenceAccess::Write;
                }
                _ => {}
            }
        }
    }
    ReferenceAccess::Read
}
