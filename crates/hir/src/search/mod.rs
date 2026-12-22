//! Semantic reference finding, document highlighting, and workspace symbol search.
//! See `docs/specs/0011-references-symbols-and-rename.md`.

mod references;
#[cfg(test)]
mod tests;
mod workspace_symbols;

use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{SyntaxNode, TextRange, ext::is_type_node, syntax_kind::SyntaxKind::*};

use crate::{
    DefDatabase, FileId, MemberKind, ResolvedSymbolKind, TypeKind, Visibility,
    hierarchy::find_overridden_method_in_scope,
    resolve::{self, ResolveCtx, ResolvedTarget},
    scope::VisibleScope,
    symbols::{ParamSummary, format_params_types_signature, node_ident_text},
};

pub use references::{document_highlights, find_references};
pub use workspace_symbols::workspace_symbols;

/// Canonical semantic identity of a symbol targeted by reference search or rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchTarget {
    Local {
        file_id: FileId,
        focus_range: TextRange,
        name: SmolStr,
    },
    TypeParam {
        file_id: FileId,
        focus_range: TextRange,
        name: SmolStr,
    },
    Type {
        fqn: String,
        simple_name: SmolStr,
    },
    Member {
        owner_fqn: String,
        kind: MemberKind,
        name: SmolStr,
        params_sig: Option<String>,
        override_root: Option<(String, String)>,
        override_root_binary: bool,
    },
    Package {
        fqn: String,
    },
}

impl SearchTarget {
    pub(crate) fn params_sig_str(&self) -> Option<&str> {
        match self {
            Self::Member { params_sig, .. } => params_sig.as_deref(),
            _ => None,
        }
    }
}

/// How a matched occurrence uses the target symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReferenceAccess {
    Read,
    Write,
    Declaration,
}

/// A single resolved reference or declaration match in a workspace source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReferenceMatch {
    pub file_id: FileId,
    pub range: TextRange,
    pub access: ReferenceAccess,
}

/// A workspace symbol search result with match score and source ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbolMatch {
    pub name: SmolStr,
    pub container_name: String,
    pub kind: ResolvedSymbolKind,
    pub file_id: FileId,
    pub full_range: TextRange,
    pub focus_range: TextRange,
    pub score: i32,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedAnchor {
    pub(crate) decl_file_id: Option<FileId>,
    pub(crate) decl_focus_range: Option<TextRange>,
    pub(crate) is_local_type_or_member: bool,
    pub(crate) is_static: bool,
    pub(crate) is_private: bool,
    pub(crate) param_count: usize,
    pub(crate) override_root_file_id: Option<FileId>,
}

/// Resolves the canonical [`SearchTarget`] at byte `offset` in `file_id`, if any.
#[must_use]
pub fn search_target_at_offset(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Option<SearchTarget> {
    resolve_search_anchor(db, file_id, offset).map(|(target, _)| target)
}

pub(crate) fn resolve_search_anchor(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Option<(SearchTarget, ResolvedAnchor)> {
    let root = db.syntax_tree(file_id);
    let offset_size = syntax::TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return None;
    }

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

    let resolved = if let Some(target) = resolve::resolve_target_at_offset(ctx, &root, offset_size)
    {
        target
    } else {
        let token = root.token_at_offset(offset_size).right_biased()?;
        let parent = token.parent()?;
        if token.kind() == NEW_KW && parent.kind() == NEW_EXPR {
            resolve::resolve_new_expr_constructor(ctx, &parent)?
        } else {
            return None;
        }
    };

    target_and_anchor_from_resolved(db, &scope, resolved)
}

pub(crate) fn unwrap_resolved_target(target: ResolvedTarget) -> ResolvedTarget {
    let mut cur = target;
    while let ResolvedTarget::WithDetail { inner, .. } = cur {
        cur = *inner;
    }
    cur
}

pub(crate) fn target_and_anchor_from_resolved(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    resolved: ResolvedTarget,
) -> Option<(SearchTarget, ResolvedAnchor)> {
    match unwrap_resolved_target(resolved) {
        ResolvedTarget::Local(l) => Some((
            SearchTarget::Local {
                file_id: l.file_id,
                focus_range: l.selection_range,
                name: l.name,
            },
            ResolvedAnchor {
                decl_file_id: Some(l.file_id),
                decl_focus_range: Some(l.selection_range),
                is_local_type_or_member: false,
                is_static: false,
                is_private: false,
                param_count: 0,
                override_root_file_id: None,
            },
        )),
        ResolvedTarget::TypeParam(tp) => Some((
            SearchTarget::TypeParam {
                file_id: tp.file_id,
                focus_range: tp.selection_range,
                name: tp.name,
            },
            ResolvedAnchor {
                decl_file_id: Some(tp.file_id),
                decl_focus_range: Some(tp.selection_range),
                is_local_type_or_member: false,
                is_static: false,
                is_private: false,
                param_count: 0,
                override_root_file_id: None,
            },
        )),
        ResolvedTarget::IndexedType(fid, tid) => {
            let tree = db.file_item_tree(fid);
            let ty = &tree.types[tid];
            let focus = db.ast_id_map(fid).range(ty.ast_id).selection_range;
            Some((
                SearchTarget::Type {
                    fqn: ty.qualified_name.clone(),
                    simple_name: ty.name.clone(),
                },
                ResolvedAnchor {
                    decl_file_id: Some(fid),
                    decl_focus_range: Some(focus),
                    is_local_type_or_member: false,
                    is_static: false,
                    is_private: false,
                    param_count: 0,
                    override_root_file_id: None,
                },
            ))
        }
        ResolvedTarget::LocalType(ty) => Some((
            SearchTarget::Type {
                fqn: ty.qualified_name,
                simple_name: ty.name,
            },
            ResolvedAnchor {
                decl_file_id: Some(ty.file_id),
                decl_focus_range: Some(ty.selection_range),
                is_local_type_or_member: true,
                is_static: false,
                is_private: false,
                param_count: 0,
                override_root_file_id: None,
            },
        )),
        ResolvedTarget::BinaryType(fqn) => {
            let simple_name = scope
                .get_binary_type(&fqn)
                .map(|t| t.name.clone())
                .unwrap_or_else(|| SmolStr::new(fqn.rsplit('.').next().unwrap_or(&fqn)));
            Some((
                SearchTarget::Type { fqn, simple_name },
                ResolvedAnchor {
                    decl_file_id: None,
                    decl_focus_range: None,
                    is_local_type_or_member: false,
                    is_static: false,
                    is_private: false,
                    param_count: 0,
                    override_root_file_id: None,
                },
            ))
        }
        ResolvedTarget::IndexedMember(fid, mid) => {
            let tree = db.file_item_tree(fid);
            let m = &tree.members[mid];
            let focus = db.ast_id_map(fid).range(m.ast_id).selection_range;
            let owner_fqn = m.owner_type.clone().unwrap_or_default();
            build_member_target_and_anchor(
                db,
                scope,
                MemberTargetInput {
                    owner_fqn,
                    kind: m.kind,
                    name: m.name.clone(),
                    params: &m.params,
                    decl_file_id: Some(fid),
                    decl_focus_range: Some(focus),
                    is_local_member: false,
                    is_static: m.is_static,
                    is_private: m.visibility == Visibility::Private,
                },
            )
        }
        ResolvedTarget::LocalMember(m) => {
            let owner_fqn = m.owner_type.clone().unwrap_or_default();
            build_member_target_and_anchor(
                db,
                scope,
                MemberTargetInput {
                    owner_fqn,
                    kind: m.kind,
                    name: m.name.clone(),
                    params: &m.params,
                    decl_file_id: Some(m.file_id),
                    decl_focus_range: Some(m.selection_range),
                    is_local_member: true,
                    is_static: m.is_static,
                    is_private: m.visibility == Visibility::Private,
                },
            )
        }
        ResolvedTarget::BinaryMember {
            owner_fqn,
            member_index,
        } => {
            let bin = scope.get_binary_type(&owner_fqn)?;
            let m = bin.members.get(member_index)?;
            build_member_target_and_anchor(
                db,
                scope,
                MemberTargetInput {
                    owner_fqn,
                    kind: m.kind,
                    name: m.name.clone(),
                    params: &m.params,
                    decl_file_id: None,
                    decl_focus_range: None,
                    is_local_member: false,
                    is_static: m.is_static,
                    is_private: false,
                },
            )
        }
        ResolvedTarget::Package(fqn) => Some((
            SearchTarget::Package { fqn },
            ResolvedAnchor {
                decl_file_id: None,
                decl_focus_range: None,
                is_local_type_or_member: false,
                is_static: false,
                is_private: false,
                param_count: 0,
                override_root_file_id: None,
            },
        )),
        ResolvedTarget::WithDetail { .. } => None,
    }
}

struct MemberTargetInput<'a> {
    owner_fqn: String,
    kind: MemberKind,
    name: SmolStr,
    params: &'a [ParamSummary],
    decl_file_id: Option<FileId>,
    decl_focus_range: Option<TextRange>,
    is_local_member: bool,
    is_static: bool,
    is_private: bool,
}

fn build_member_target_and_anchor(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    input: MemberTargetInput<'_>,
) -> Option<(SearchTarget, ResolvedAnchor)> {
    let params_sig = matches!(input.kind, MemberKind::Method | MemberKind::Constructor)
        .then(|| format_params_types_signature(input.params));
    let param_count = input.params.len();

    let (override_root, override_root_binary, override_root_file_id) = if input.kind
        == MemberKind::Method
        && !input.is_static
        && !input.is_private
        && !input.owner_fqn.is_empty()
    {
        let root = walk_to_override_root(db, scope, &input.owner_fqn, &input.name, param_count);
        let root_owner = root
            .as_ref()
            .map(|(o, _)| o.as_str())
            .unwrap_or(input.owner_fqn.as_str());
        let root_ws_file = scope.get_workspace_type(root_owner).map(|(fid, _)| fid);
        let root_is_bin =
            root_ws_file.is_none() && scope.get_binary_type(root_owner).is_some();
        (root, root_is_bin, root_ws_file)
    } else {
        (None, false, None)
    };

    let target = SearchTarget::Member {
        owner_fqn: input.owner_fqn,
        kind: input.kind,
        name: input.name,
        params_sig,
        override_root,
        override_root_binary,
    };
    let anchor = ResolvedAnchor {
        decl_file_id: input.decl_file_id,
        decl_focus_range: input.decl_focus_range,
        is_local_type_or_member: input.is_local_member,
        is_static: input.is_static,
        is_private: input.is_private,
        param_count,
        override_root_file_id,
    };
    Some((target, anchor))
}

pub(crate) fn walk_to_override_root(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    owner_fqn: &str,
    method_name: &str,
    param_count: usize,
) -> Option<(String, String)> {
    let mut cur_owner = owner_fqn.to_string();
    let mut cur_sig = None;
    let mut visited = FxHashSet::default();
    visited.insert(cur_owner.clone());

    while let Some(overridden) =
        find_overridden_method_in_scope(db, scope, &cur_owner, method_name, param_count)
    {
        let Some((sup_fqn, sup_sig)) = split_overridden_sig(&overridden, method_name) else {
            break;
        };
        if !visited.insert(sup_fqn.clone()) {
            break;
        }
        cur_owner = sup_fqn;
        cur_sig = Some(sup_sig);
    }

    cur_sig.map(|sig| (cur_owner, sig))
}

fn split_overridden_sig(sig: &str, method_name: &str) -> Option<(String, String)> {
    let needle = format!(".{method_name}(");
    let idx = sig.rfind(&needle)?;
    let owner = sig[..idx].to_string();
    let params = sig[idx + 1 + method_name.len()..].to_string();
    Some((owner, params))
}

pub(crate) fn count_params_in_sig(sig: &str) -> usize {
    let trimmed = sig.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed)
        .trim();
    if inner.is_empty() {
        return 0;
    }
    let mut count = 1usize;
    let mut angle_depth = 0usize;
    let mut paren_depth = 0usize;
    for ch in inner.chars() {
        match ch {
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ',' if angle_depth == 0 && paren_depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

/// Returns `true` if the root declaration of method `(owner_fqn, name, params_sig)` lives in a
/// read-only binary/JDK supertype rather than workspace source.
#[must_use]
pub fn method_override_root_is_binary(
    db: &dyn DefDatabase,
    owner_fqn: &str,
    name: &str,
    params_sig: Option<&str>,
) -> bool {
    let scope = VisibleScope::flat(db);
    let param_count = params_sig.map_or(0, count_params_in_sig);

    let is_static_or_private = scope
        .get_workspace_type(owner_fqn)
        .is_some_and(|(fid, tid)| {
            let tree = db.file_item_tree(fid);
            tree.types[tid].members.iter().any(|&mid| {
                let m = &tree.members[mid];
                m.kind == MemberKind::Method
                    && m.name == name
                    && (params_sig.is_none() || m.params.len() == param_count)
                    && (m.is_static || m.visibility == Visibility::Private)
            })
        });
    if is_static_or_private {
        return false;
    }

    let root_owner = walk_to_override_root(db, &scope, owner_fqn, name, param_count)
        .map(|(o, _)| o)
        .unwrap_or_else(|| owner_fqn.to_string());

    scope.get_workspace_type(&root_owner).is_none()
        && scope.get_binary_type(&root_owner).is_some()
}

/// Returns `(file_id, focus_range)` for every explicit constructor declaration on workspace type `fqn`.
#[must_use]
pub fn type_constructor_focus_ranges(db: &dyn DefDatabase, fqn: &str) -> Vec<(FileId, TextRange)> {
    let index = db.workspace_index();
    let Some((fid, tid)) = index.get_type(fqn) else {
        return Vec::new();
    };
    let tree = db.file_item_tree(fid);
    let map = db.ast_id_map(fid);
    tree.types[tid]
        .members
        .iter()
        .filter_map(|&mid| {
            let m = &tree.members[mid];
            (m.kind == MemberKind::Constructor).then(|| (fid, map.range(m.ast_id).selection_range))
        })
        .collect()
}

/// Returns `true` if `fqn` is a top-level `public` type declared in `file_id`.
#[must_use]
pub fn is_top_level_public_type(db: &dyn DefDatabase, file_id: FileId, fqn: &str) -> bool {
    let tree = db.file_item_tree(file_id);
    tree.find_type_by_fqn(fqn).is_some_and(|(_, ty)| {
        ty.enclosing_type.is_none() && ty.visibility == Visibility::Public
    })
}

/// Preflight check for direct same-scope name collisions when renaming `target` to `new_name`.
/// Returns `Some(reason)` if a collision is detected.
#[must_use]
pub fn check_rename_collision(
    db: &dyn DefDatabase,
    target: &SearchTarget,
    new_name: &str,
) -> Option<String> {
    match target {
        SearchTarget::Type { fqn, simple_name } => {
            if new_name == simple_name.as_str() {
                return None;
            }
            let index = db.workspace_index();
            let (fid, tid) = index.get_type(fqn)?;
            let tree = db.file_item_tree(fid);
            let ty = &tree.types[tid];
            if let Some(enc_fqn) = &ty.enclosing_type {
                let new_fqn = format!("{enc_fqn}.{new_name}");
                if index.contains_type(&new_fqn) {
                    return Some(format!(
                        "type `{new_name}` already exists in `{enc_fqn}`"
                    ));
                }
            } else {
                let pkg = tree.package.as_deref().unwrap_or("");
                let new_fqn = if pkg.is_empty() {
                    new_name.to_string()
                } else {
                    format!("{pkg}.{new_name}")
                };
                if index.contains_type(&new_fqn) {
                    let pkg_label = if pkg.is_empty() { "<default>" } else { pkg };
                    return Some(format!(
                        "type `{new_name}` already exists in package `{pkg_label}`"
                    ));
                }
            }
            None
        }
        SearchTarget::Member {
            owner_fqn,
            kind,
            name,
            params_sig,
            ..
        } => {
            if new_name == name.as_str() {
                return None;
            }
            let index = db.workspace_index();
            let (fid, tid) = index.get_type(owner_fqn)?;
            let tree = db.file_item_tree(fid);
            let ty = &tree.types[tid];
            let conflict = ty.members.iter().any(|&mid| {
                let m = &tree.members[mid];
                if m.name != new_name {
                    return false;
                }
                match kind {
                    MemberKind::Field | MemberKind::EnumConstant | MemberKind::RecordComponent => {
                        matches!(
                            m.kind,
                            MemberKind::Field
                                | MemberKind::EnumConstant
                                | MemberKind::RecordComponent
                        )
                    }
                    MemberKind::Method => {
                        m.kind == MemberKind::Method
                            && params_sig.as_deref().is_none_or(|sig| {
                                format_params_types_signature(&m.params) == sig
                            })
                    }
                    MemberKind::Constructor => false,
                }
            });
            conflict.then(|| format!("member `{new_name}` already exists in `{owner_fqn}`"))
        }
        SearchTarget::TypeParam {
            file_id,
            focus_range,
            name,
        } => {
            if new_name == name.as_str() {
                return None;
            }
            let root = db.syntax_tree(*file_id);
            let token = root.token_at_offset(focus_range.start()).right_biased()?;
            let tps = token
                .parent_ancestors()
                .find(|n| n.kind() == TYPE_PARAMS)?;
            let dup = tps.children().filter(|n| n.kind() == TYPE_PARAM).any(|tp| {
                tp.children()
                    .find(|n| n.kind() == NAME)
                    .is_some_and(|n| n.text_range() != *focus_range && node_ident_text(&n) == new_name)
            });
            dup.then(|| format!("type parameter `{new_name}` is already declared in scope"))
        }
        SearchTarget::Local {
            file_id,
            focus_range,
            name,
        } => {
            if new_name == name.as_str() {
                return None;
            }
            check_local_collision(db, *file_id, *focus_range, new_name)
        }
        SearchTarget::Package { .. } => None,
    }
}

fn check_local_collision(
    db: &dyn DefDatabase,
    file_id: FileId,
    focus_range: TextRange,
    new_name: &str,
) -> Option<String> {
    let root = db.syntax_tree(file_id);
    let token = root.token_at_offset(focus_range.start()).right_biased()?;
    let name_node = token.parent().filter(|n| n.kind() == NAME)?;
    let decl_node = name_node.parent()?;

    // Find the enclosing callable/body/type boundary for Java local shadowing checks.
    let scope_root = find_local_collision_scope(&decl_node)?;
    for candidate in scope_root.descendants() {
        if candidate.kind() != NAME || candidate.text_range() == focus_range {
            continue;
        }
        if node_ident_text(&candidate) != new_name {
            continue;
        }
        let Some(cand_decl) = candidate.parent() else {
            continue;
        };
        if !is_local_binding_decl(&cand_decl) {
            continue;
        }
        // Skip declarations belonging to nested local/anonymous classes inside the method.
        if encloses_in_different_type(&scope_root, &candidate) {
            continue;
        }
        if scopes_overlap(&decl_node, &cand_decl) {
            return Some(format!(
                "variable `{new_name}` is already defined in this scope"
            ));
        }
    }
    None
}

fn find_local_collision_scope(decl_node: &SyntaxNode) -> Option<SyntaxNode> {
    decl_node.ancestors().skip(1).find(|n| {
        matches!(
            n.kind(),
            METHOD_DECL | CONSTRUCTOR_DECL | INITIALIZER | FIELD_DECL | SOURCE_FILE
        ) || TypeKind::from_syntax(n.kind()).is_some()
            || (n.kind() == NEW_EXPR && n.children().any(|c| c.kind() == CLASS_BODY))
    })
}

fn is_local_binding_decl(node: &SyntaxNode) -> bool {
    match node.kind() {
        VARIABLE_DECLARATOR => node.parent().is_some_and(|p| p.kind() == LOCAL_VAR_DECL),
        PARAM | FOREACH_STMT | CATCH_CLAUSE | RESOURCE | TYPE_PATTERN => true,
        _ => false,
    }
}

fn encloses_in_different_type(scope_root: &SyntaxNode, node: &SyntaxNode) -> bool {
    let root_range = scope_root.text_range();
    for anc in node.ancestors().skip(1) {
        if anc.text_range() == root_range {
            return false;
        }
        if TypeKind::from_syntax(anc.kind()).is_some()
            || (anc.kind() == NEW_EXPR && anc.children().any(|c| c.kind() == CLASS_BODY))
        {
            return true;
        }
    }
    false
}

fn scopes_overlap(a: &SyntaxNode, b: &SyntaxNode) -> bool {
    let scope_a = binding_visibility_container(a);
    let scope_b = binding_visibility_container(b);
    let (Some(sa), Some(sb)) = (scope_a, scope_b) else {
        return false;
    };
    let ra = sa.text_range();
    let rb = sb.text_range();
    ra == rb
        || (ra.start() <= rb.start() && rb.end() <= ra.end())
        || (rb.start() <= ra.start() && ra.end() <= rb.end())
}

fn binding_visibility_container(decl: &SyntaxNode) -> Option<SyntaxNode> {
    for anc in decl.ancestors().skip(1) {
        match anc.kind() {
            BLOCK | FOR_STMT | FOREACH_STMT | TRY_STMT | CATCH_CLAUSE | LAMBDA_EXPR
            | METHOD_DECL | CONSTRUCTOR_DECL | INITIALIZER => return Some(anc),
            _ if is_type_node(anc.kind()) => continue,
            _ => {}
        }
    }
    None
}
