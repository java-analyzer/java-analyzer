//! JLS §6.6 access control checks for completion candidates.

use smol_str::SmolStr;
use syntax::{TextSize, ext::path_segments, syntax_kind::SyntaxKind::*};

use crate::{
    BinaryOrigin, BinaryTypeSymbol, DefDatabase, FileId, Ty, TypeId, TypeItem, TypeKind,
    Visibility, VisibleScope, VisibleTypeOrigin,
    hierarchy::linearized_supertypes_in_scope,
    item_tree::FileItemTree,
    resolve::{ResolveCtx, resolve_type_segments},
    symbols::extract_local_type_symbol,
};

use super::{resolved_target_fqn, token_at_completion_offset};

/// JLS §6.6 accessibility context anchored at a caller source offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessCtx {
    caller_file: FileId,
    caller_package: String,
    caller_module: Option<SmolStr>,
    caller_top_level_type_fqn: Option<String>,
    caller_enclosing_type_fqns: Vec<String>,
}

impl AccessCtx {
    /// Constructs an [`AccessCtx`] for `offset` in `file_id`.
    #[must_use]
    pub fn for_offset(db: &dyn DefDatabase, file_id: FileId, offset: u32) -> Self {
        let root = db.syntax_tree(file_id);
        let file_tree = db.file_item_tree(file_id);
        let ast_id_map = db.ast_id_map(file_id);
        let scope = VisibleScope::for_file(db, file_id);
        let caller_module = scope.file_module(file_id).map(SmolStr::new);
        let caller_package = file_tree.package.clone().unwrap_or_default();

        let clamped = TextSize::from(offset).min(root.text_range().end());
        let start_node = token_at_completion_offset(&root, clamped)
            .and_then(|t| t.parent())
            .unwrap_or(root);

        let mut enclosing = Vec::new();
        let mut top_level_fqn = None;

        for ancestor in start_node.ancestors() {
            if ancestor.kind() == NEW_EXPR
                && ancestor.children().any(|n| n.kind() == CLASS_BODY)
                && let Some(path_type) = ancestor.children().find(|n| n.kind() == PATH_TYPE)
            {
                let segs = path_segments(&path_type);
                let seg_refs: Vec<&str> = segs.iter().map(String::as_str).collect();
                let ctx = ResolveCtx {
                    db,
                    file_id,
                    file_tree: &file_tree,
                    ast_id_map: &ast_id_map,
                    scope: &scope,
                };
                if let Some(target) = resolve_type_segments(ctx, &path_type, &seg_refs)
                    && let Some(fqn) = resolved_target_fqn(db, &file_tree, &target)
                {
                    enclosing.push(fqn);
                }
            }
            if TypeKind::from_syntax(ancestor.kind()).is_some() {
                if let Some((_, ty)) = ast_id_map
                    .find_by_full(ancestor.text_range())
                    .and_then(|id| file_tree.find_type_by_ast_id(id))
                {
                    enclosing.push(ty.qualified_name.clone());
                    if ty.enclosing_type.is_none() && top_level_fqn.is_none() {
                        top_level_fqn = Some(ty.qualified_name.clone());
                    }
                } else if let Some(local_ty) = extract_local_type_symbol(file_id, &ancestor) {
                    enclosing.push(local_ty.qualified_name);
                }
            }
        }

        if top_level_fqn.is_none() {
            top_level_fqn = enclosing.last().cloned();
        }

        Self {
            caller_file: file_id,
            caller_package,
            caller_module,
            caller_top_level_type_fqn: top_level_fqn,
            caller_enclosing_type_fqns: enclosing,
        }
    }

    #[must_use]
    pub fn caller_file(&self) -> FileId {
        self.caller_file
    }

    #[must_use]
    pub fn caller_package(&self) -> &str {
        &self.caller_package
    }

    #[must_use]
    pub fn caller_module(&self) -> Option<&str> {
        self.caller_module.as_deref()
    }

    #[must_use]
    pub fn caller_top_level_type_fqn(&self) -> Option<&str> {
        self.caller_top_level_type_fqn.as_deref()
    }

    #[must_use]
    pub fn caller_enclosing_type_fqns(&self) -> &[String] {
        &self.caller_enclosing_type_fqns
    }

    /// Checks whether a workspace type declaration `(target_file, target_type_id)` is accessible.
    #[must_use]
    pub fn is_workspace_type_accessible(
        &self,
        db: &dyn DefDatabase,
        scope: &VisibleScope,
        target_file: FileId,
        target_type_id: TypeId,
    ) -> bool {
        let tree = db.file_item_tree(target_file);
        let ty = &tree.types[target_type_id];
        let pkg = tree.package.as_deref().unwrap_or("");
        let owner_mod = scope.file_module(target_file);
        if let Some(enc_fqn) = &ty.enclosing_type {
            let top_fqn = workspace_top_level_fqn(db, scope, &tree, ty);
            if let Some((enc_fid, enc_tid)) = scope.lookup_type_by_fqn(&tree, enc_fqn)
                && !self.is_workspace_type_accessible(db, scope, enc_fid, enc_tid)
            {
                return false;
            }
            return self.is_member_accessible(
                db,
                scope,
                enc_fqn,
                pkg,
                owner_mod,
                Some(top_fqn.as_str()),
                ty.visibility,
                true,
                None,
            );
        }
        match ty.visibility {
            Visibility::Public => true,
            Visibility::Private => {
                target_file == self.caller_file
                    || self.caller_top_level_type_fqn.as_deref() == Some(ty.qualified_name.as_str())
            }
            Visibility::PackagePrivate | Visibility::Protected => {
                self.caller_package == pkg && same_jpms_module(self.caller_module(), owner_mod)
            }
        }
    }

    /// Checks whether a binary type is accessible under JLS §6.6.
    #[must_use]
    pub fn is_binary_type_accessible(
        &self,
        db: &dyn DefDatabase,
        scope: &VisibleScope,
        bin: &BinaryTypeSymbol,
    ) -> bool {
        let vis = if bin.is_public {
            Visibility::Public
        } else {
            Visibility::Protected
        };
        if let Some(enc_fqn) = &bin.enclosing_type {
            let owner_mod = binary_origin_module(&bin.origin);
            let top_fqn = binary_top_level_fqn(scope.classpath(), bin);
            return self.is_member_accessible(
                db,
                scope,
                enc_fqn,
                &bin.package,
                owner_mod,
                Some(top_fqn.as_str()),
                vis,
                true,
                None,
            );
        }
        bin.is_public || self.caller_package == bin.package
    }

    /// Checks whether a [`VisibleTypeOrigin`] is accessible under JLS §6.6.
    #[must_use]
    pub fn is_visible_type_accessible(
        &self,
        db: &dyn DefDatabase,
        scope: &VisibleScope,
        origin: &VisibleTypeOrigin,
    ) -> bool {
        match origin {
            VisibleTypeOrigin::Workspace {
                file_id, type_id, ..
            } => self.is_workspace_type_accessible(db, scope, *file_id, *type_id),
            VisibleTypeOrigin::Binary { fqn, .. } => scope
                .get_binary_type(fqn)
                .is_some_and(|bin| self.is_binary_type_accessible(db, scope, bin)),
        }
    }

    /// JLS §6.6 member accessibility predicate.
    #[expect(
        clippy::too_many_arguments,
        reason = "accessibility predicate evaluates owner FQN, package, module, top-level nestmate, visibility, staticness, and optional receiver type"
    )]
    #[must_use]
    pub fn is_member_accessible(
        &self,
        db: &dyn DefDatabase,
        scope: &VisibleScope,
        owner_fqn: &str,
        owner_package: &str,
        owner_module: Option<&str>,
        owner_top_level_fqn: Option<&str>,
        visibility: Visibility,
        is_static: bool,
        receiver_ty: Option<&Ty>,
    ) -> bool {
        match visibility {
            Visibility::Public => true,
            Visibility::Private => {
                match (self.caller_top_level_type_fqn.as_deref(), owner_top_level_fqn) {
                    (Some(caller_top), Some(owner_top)) => caller_top == owner_top,
                    _ => false,
                }
            }
            Visibility::PackagePrivate => {
                self.caller_package == owner_package
                    && same_jpms_module(self.caller_module(), owner_module)
            }
            Visibility::Protected => {
                if self.caller_package == owner_package
                    && same_jpms_module(self.caller_module(), owner_module)
                {
                    return true;
                }
                let recv_fqn = receiver_ty.and_then(Ty::erased_fqn);
                self.caller_enclosing_type_fqns.iter().any(|enc_fqn| {
                    let enc_is_sub = is_fqn_subtype(db, scope, enc_fqn, owner_fqn);
                    if !enc_is_sub {
                        return false;
                    }
                    if !is_static && let Some(rfqn) = recv_fqn {
                        return is_fqn_subtype(db, scope, rfqn, enc_fqn);
                    }
                    true
                })
            }
        }
    }
}

fn same_jpms_module(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

pub(super) fn binary_origin_module(origin: &BinaryOrigin) -> Option<&str> {
    match origin {
        BinaryOrigin::Jdk { module_name } => module_name.as_deref(),
        BinaryOrigin::Jar { .. } => None,
    }
}

fn is_fqn_subtype(db: &dyn DefDatabase, scope: &VisibleScope, sub: &str, sup: &str) -> bool {
    sub == sup
        || linearized_supertypes_in_scope(db, scope, sub)
            .iter()
            .any(|s| s == sup)
}

pub(super) fn workspace_top_level_fqn(
    db: &dyn DefDatabase,
    scope: &VisibleScope,
    tree: &FileItemTree,
    ty: &TypeItem,
) -> String {
    let mut cur = ty.clone();
    for _ in 0..32 {
        let Some(enc_fqn) = cur.enclosing_type.as_deref() else {
            return cur.qualified_name;
        };
        if let Some((_, enc_ty)) = tree.find_type_by_fqn(enc_fqn) {
            cur = enc_ty.clone();
        } else if let Some((fid, tid)) = scope.get_workspace_type(enc_fqn) {
            cur = db.file_item_tree(fid).types[tid].clone();
        } else {
            return enc_fqn.to_string();
        }
    }
    cur.qualified_name
}

pub(super) fn binary_top_level_fqn(
    classpath: &crate::ClasspathIndex,
    bin: &BinaryTypeSymbol,
) -> String {
    let mut cur = bin;
    for _ in 0..32 {
        let Some(enc_fqn) = cur.enclosing_type.as_deref() else {
            return cur.qualified_name.clone();
        };
        let Some(next) = classpath.type_by_fqn(enc_fqn) else {
            return enc_fqn.to_string();
        };
        cur = next;
    }
    cur.qualified_name.clone()
}
