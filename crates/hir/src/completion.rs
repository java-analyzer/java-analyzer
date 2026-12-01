//! Semantic code completion primitives: identifier matching, JLS §6.6 access control,
//! expected-type scoring, and candidate collection over HIR symbols and types.
//! See `docs/specs/0010-code-completion.md`.

use std::collections::BTreeSet;

use rustc_hash::FxHashSet;
use smol_str::{SmolStr, format_smolstr};
use syntax::{
    SyntaxNode, TextRange, TextSize,
    ext::{has_direct_token, has_modifier, is_type_node, path_segments},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    AstId, BinaryOrigin, BinaryTarget, BinaryTypeSymbol, DefDatabase, FileId, LocalKind,
    MemberKind, Nullability, NullnessScope, ParamSummary, PrimitiveType, Substitution, Ty, TypeArg,
    TypeId, TypeItem, TypeKind, Visibility, VisibleScope, VisibleTypeOrigin,
    hierarchy::{linearized_supertypes_in_scope, parse_type_ref_segments},
    infer::{
        InferCtx, erase_type_vars_to_bound, find_functional_interface_sam_in_scope, infer_expr_ty,
        infer_local_ty, is_raw_class_ty_in_scope,
    },
    item_tree::FileItemTree,
    resolve::{
        self, LocalSymbol, ResolveCtx, ResolvedTarget, collect_positive_patterns,
        collect_preceding_and_patterns, collect_record_pattern, collect_type_pattern,
        extract_dotted_name_chain, resolve_type_segments, rev_children,
    },
    symbols::{
        ImportKind, extract_field_decl, extract_local_type_symbol, extract_method_or_ctor,
        node_ident_text,
    },
    ty::{
        effective_nullness_scope_for_binary_member, effective_nullness_scope_for_member_in_scope,
        is_assignable_in_scope, resolve_binary_type_ref_for_member,
        resolve_type_ref_in_file_for_member, supertype_substitution_for_ty_in_scope,
        type_param_bounds_of_fqn_in_scope,
    },
};

const OBJECT_FQN: &str = "java.lang.Object";
const THROWABLE_FQN: &str = "java.lang.Throwable";
const CLASS_FQN: &str = "java.lang.Class";

// ---- Identifier Matching ----

/// Match quality tier between a typed prefix and a candidate identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchScore {
    ExactPrefix = 0,
    CaseInsensitivePrefix = 1,
    CamelCaseHump = 2,
}

#[inline]
fn char_eq_ignore_case(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a.to_lowercase().eq(b.to_lowercase())
    }
}

/// Scores how `query` matches `candidate` across exact prefix, case-insensitive prefix, and
/// CamelCase hump tiers.
#[must_use]
pub fn match_identifier(query: &str, candidate: &str) -> Option<MatchScore> {
    if query.is_empty() || candidate.starts_with(query) {
        return Some(MatchScore::ExactPrefix);
    }

    let q_chars: Vec<char> = query.chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    if c_chars.len() < q_chars.len() {
        return None;
    }

    if q_chars
        .iter()
        .zip(c_chars.iter())
        .all(|(&q, &c)| char_eq_ignore_case(q, c))
    {
        return Some(MatchScore::CaseInsensitivePrefix);
    }

    // CamelCase hump matching:
    // - First char matches case-sensitively if `query` starts uppercase, else case-insensitively.
    let (&q0, &c0) = (q_chars.first()?, c_chars.first()?);
    let first_ok = if q0.is_uppercase() {
        c0 == q0
    } else {
        char_eq_ignore_case(q0, c0)
    };
    if !first_ok {
        return None;
    }

    let mut qi = 1usize;
    let mut ci = 1usize;

    while qi < q_chars.len() {
        let q = *q_chars.get(qi)?;
        if q.is_uppercase() {
            // Find end of lowercase/non-uppercase tail belonging to this uppercase hump.
            let mut seg_end = qi + 1;
            while let Some(&next_q) = q_chars.get(seg_end) {
                if next_q.is_uppercase() {
                    break;
                }
                seg_end += 1;
            }
            let tail = &q_chars[qi + 1..seg_end];
            let mut matched_pos = None;
            for pos in ci..c_chars.len() {
                if *c_chars.get(pos)? != q {
                    continue;
                }
                let tail_end = pos + 1 + tail.len();
                if tail_end > c_chars.len() {
                    break;
                }
                let tail_matches = c_chars[pos + 1..tail_end]
                    .iter()
                    .zip(tail.iter())
                    .all(|(&c, &t)| char_eq_ignore_case(t, c));
                if tail_matches {
                    matched_pos = Some(tail_end);
                    break;
                }
            }
            ci = matched_pos?;
            qi = seg_end;
        } else {
            let &c = c_chars.get(ci)?;
            if !char_eq_ignore_case(q, c) {
                return None;
            }
            ci += 1;
            qi += 1;
        }
    }

    Some(MatchScore::CamelCaseHump)
}

// ---- JLS §6.6 Access Control ----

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

fn binary_origin_module(origin: &BinaryOrigin) -> Option<&str> {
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

fn workspace_top_level_fqn(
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

fn binary_top_level_fqn(classpath: &crate::ClasspathIndex, bin: &BinaryTypeSymbol) -> String {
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

// ---- Expected Type & Type-Match Scoring ----

/// Expected-type compatibility tier for deterministic completion ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TypeMatchScore {
    Exact = 0,
    Assignable = 1,
    Neutral = 2,
}

/// Infers the expected target [`Ty`] at byte `offset` in `file_id`, if any.
#[must_use]
pub fn expected_type_at_offset(db: &dyn DefDatabase, file_id: FileId, offset: u32) -> Option<Ty> {
    let root = db.syntax_tree(file_id);
    let offset_size = TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return None;
    }

    let tok = token_at_completion_offset(&root, offset_size)?;
    let mut ctx = InferCtx::new(db, file_id);

    for ancestor in tok.parent_ancestors() {
        match ancestor.kind() {
            NAME_REF_EXPR | FIELD_ACCESS_EXPR | METHOD_CALL_EXPR | CALL_EXPR | NEW_EXPR
            | LITERAL | THIS_EXPR | SUPER_EXPR | CAST_EXPR | ARRAY_ACCESS_EXPR | PAREN_EXPR
            | UNARY_EXPR | POSTFIX_EXPR | BINARY_EXPR | TERNARY_EXPR | SWITCH_EXPR
            | LAMBDA_EXPR | METHOD_REF_EXPR | CLASS_LITERAL | INSTANCEOF_EXPR => {
                if let Some(ty) = expected_type_for_node_with_ctx(&mut ctx, &ancestor) {
                    return Some(ty);
                }
                if ancestor.kind() == LAMBDA_EXPR
                    && has_direct_token_before(&ancestor, ARROW, offset_size)
                {
                    let target = ctx.expected_target_type(&ancestor)?;
                    let sam = find_functional_interface_sam_in_scope(db, &ctx.scope, &target)?;
                    if !matches!(sam.return_type, Ty::Unknown | Ty::Void) {
                        return Some(sam.return_type);
                    }
                    return None;
                }
                if ancestor.kind() == UNARY_EXPR
                    && has_direct_token_before(&ancestor, BANG, offset_size)
                {
                    return Some(Ty::Primitive(PrimitiveType::Boolean));
                }
                if ancestor.kind() == BINARY_EXPR
                    && (has_direct_token_before(&ancestor, AMP2, offset_size)
                        || has_direct_token_before(&ancestor, PIPE2, offset_size))
                {
                    return Some(Ty::Primitive(PrimitiveType::Boolean));
                }
            }
            ARG_LIST => {
                if let Some(lp) = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == L_PAREN))
                    && lp.text_range().end() <= offset_size
                {
                    let rp_start = ancestor
                        .children_with_tokens()
                        .find(|e| e.as_token().is_some_and(|t| t.kind() == R_PAREN))
                        .map(|e| e.text_range().start());
                    if rp_start.is_none_or(|s| offset_size <= s) {
                        let arg_idx = ancestor
                            .children_with_tokens()
                            .filter(|e| {
                                e.as_token().is_some_and(|t| t.kind() == COMMA)
                                    && e.text_range().end() <= offset_size
                            })
                            .count();
                        return ctx.expected_type_in_arg_list(&ancestor, arg_idx);
                    }
                }
            }
            VARIABLE_DECLARATOR => {
                if has_direct_token_before(&ancestor, EQ, offset_size) {
                    return expected_type_for_declarator(&ctx, &ancestor);
                }
            }
            LOCAL_VAR_DECL | FIELD_DECL => {
                if let Some(last_decl) = ancestor
                    .children()
                    .filter(|n| n.kind() == VARIABLE_DECLARATOR)
                    .last()
                    && has_direct_token_before(&last_decl, EQ, offset_size)
                {
                    if let Some(lambda) = last_decl
                        .children()
                        .find(|n| n.kind() == LAMBDA_EXPR)
                        && has_direct_token_before(&lambda, ARROW, offset_size)
                        && let Some(target) = ctx.expected_target_type(&lambda)
                        && let Some(sam) =
                            find_functional_interface_sam_in_scope(db, &ctx.scope, &target)
                    {
                        return (!matches!(sam.return_type, Ty::Unknown | Ty::Void))
                            .then_some(sam.return_type);
                    }
                    return expected_type_for_declarator(&ctx, &last_decl);
                }
            }
            ASSIGN_EXPR => {
                if has_direct_token_before(&ancestor, EQ, offset_size)
                    && let Some(lhs) = ancestor.children().next()
                {
                    let ty = ctx.infer_expr(&lhs, None);
                    if !matches!(ty, Ty::Unknown) {
                        return Some(ty);
                    }
                }
            }
            EXPR_STMT => {
                if let Some(assign) = ancestor.children().find(|n| n.kind() == ASSIGN_EXPR)
                    && has_direct_token_before(&assign, EQ, offset_size)
                    && let Some(lhs) = assign.children().next()
                {
                    let ty = ctx.infer_expr(&lhs, None);
                    if !matches!(ty, Ty::Unknown) {
                        return Some(ty);
                    }
                }
            }
            RETURN_STMT => {
                if has_direct_token_before(&ancestor, RETURN_KW, offset_size) {
                    return expected_return_type(&mut ctx, &ancestor);
                }
            }
            IF_STMT | WHILE_STMT | DO_STMT => {
                let lp_end = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == L_PAREN))
                    .map(|e| e.text_range().end());
                let rp_start = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == R_PAREN))
                    .map(|e| e.text_range().start());
                if lp_end.is_some_and(|s| offset_size >= s)
                    && rp_start.is_none_or(|e| offset_size <= e)
                {
                    return Some(Ty::Primitive(PrimitiveType::Boolean));
                }
            }
            THROW_STMT if has_direct_token_before(&ancestor, THROW_KW, offset_size) => {
                return Some(Ty::raw_class(THROWABLE_FQN));
            }
            _ => {}
        }
    }

    None
}

/// Infers the expected target [`Ty`] for CST expression/placeholder `node`, if any.
#[must_use]
pub fn expected_type_for_node(db: &dyn DefDatabase, file_id: FileId, node: &SyntaxNode) -> Option<Ty> {
    let mut ctx = InferCtx::new(db, file_id);
    expected_type_for_node_with_ctx(&mut ctx, node)
}

fn expected_type_for_node_with_ctx(ctx: &mut InferCtx<'_>, node: &SyntaxNode) -> Option<Ty> {
    if let Some(ty) = ctx.expected_target_type(node) {
        return Some(ty);
    }
    let mut child = node.clone();
    let mut parent = node.parent()?;
    while parent.kind() == PAREN_EXPR {
        child = parent;
        parent = child.parent()?;
    }
    match parent.kind() {
        IF_STMT | WHILE_STMT | DO_STMT => {
            let lp_end = parent
                .children_with_tokens()
                .find(|e| e.as_token().is_some_and(|t| t.kind() == L_PAREN))
                .map(|e| e.text_range().end());
            let rp_start = parent
                .children_with_tokens()
                .find(|e| e.as_token().is_some_and(|t| t.kind() == R_PAREN))
                .map(|e| e.text_range().start());
            (lp_end.is_some_and(|s| child.text_range().start() >= s)
                && rp_start.is_none_or(|e| child.text_range().end() <= e))
            .then_some(Ty::Primitive(PrimitiveType::Boolean))
        }
        UNARY_EXPR if has_direct_token(&parent, BANG) => Some(Ty::Primitive(PrimitiveType::Boolean)),
        BINARY_EXPR if has_direct_token(&parent, AMP2) || has_direct_token(&parent, PIPE2) => {
            Some(Ty::Primitive(PrimitiveType::Boolean))
        }
        THROW_STMT => Some(Ty::raw_class(THROWABLE_FQN)),
        _ => None,
    }
}

fn expected_type_for_declarator(ctx: &InferCtx<'_>, decl: &SyntaxNode) -> Option<Ty> {
    let decl_parent = decl.parent()?;
    if !matches!(decl_parent.kind(), LOCAL_VAR_DECL | FIELD_DECL) {
        return None;
    }
    let type_node = decl_parent.children().find(|n| is_type_node(n.kind()))?;
    if type_node.kind() == PATH_TYPE && syntax::ext::collapsed_text(&type_node) == "var" {
        return None;
    }
    let is_local_root = decl_parent.kind() == LOCAL_VAR_DECL;
    let ty = ctx.resolve_explicit_type_node(&type_node, decl, &decl_parent, is_local_root);
    (!matches!(ty, Ty::Unknown)).then_some(ty)
}

fn expected_return_type(ctx: &mut InferCtx<'_>, return_stmt: &SyntaxNode) -> Option<Ty> {
    for ancestor in return_stmt.ancestors().skip(1) {
        match ancestor.kind() {
            LAMBDA_EXPR => {
                let target = ctx.expected_target_type(&ancestor)?;
                let sam = find_functional_interface_sam_in_scope(ctx.db, &ctx.scope, &target)?;
                return (!matches!(sam.return_type, Ty::Unknown | Ty::Void))
                    .then_some(sam.return_type);
            }
            METHOD_DECL => {
                let type_node = ancestor.children().find(|n| is_type_node(n.kind()))?;
                if has_direct_token(&type_node, VOID_KW) {
                    return None;
                }
                let ty = ctx.resolve_explicit_type_node(&type_node, &ancestor, &ancestor, false);
                return (!matches!(ty, Ty::Unknown | Ty::Void)).then_some(ty);
            }
            CONSTRUCTOR_DECL => return None,
            k if TypeKind::from_syntax(k).is_some() => return None,
            _ => {}
        }
    }
    None
}

/// Scores how well `candidate_ty` matches an optional `expected_ty`.
#[must_use]
pub fn score_expected_type(
    db: &dyn DefDatabase,
    file_id: FileId,
    candidate_ty: &Ty,
    expected_ty: Option<&Ty>,
) -> TypeMatchScore {
    let Some(expected) = expected_ty else {
        return TypeMatchScore::Neutral;
    };
    if matches!(expected, Ty::Unknown | Ty::Void) || matches!(candidate_ty, Ty::Unknown | Ty::Void)
    {
        return TypeMatchScore::Neutral;
    }
    if ty_exact_ignoring_unspecified(candidate_ty, expected) {
        return TypeMatchScore::Exact;
    }
    let scope = VisibleScope::for_file(db, file_id);
    if is_assignable_in_scope(db, &scope, candidate_ty, expected) {
        TypeMatchScore::Assignable
    } else {
        TypeMatchScore::Neutral
    }
}

fn nullability_exact_compatible(a: Nullability, b: Nullability) -> bool {
    match (a, b) {
        (Nullability::Unspecified, _) | (_, Nullability::Unspecified) => true,
        _ => a == b,
    }
}

fn ty_exact_ignoring_unspecified(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Primitive(pa), Ty::Primitive(pb)) => pa == pb,
        (Ty::Void, Ty::Void) | (Ty::Null, Ty::Null) => true,
        (
            Ty::Class {
                fqn: fa,
                type_args: aa,
                nullability: na,
            },
            Ty::Class {
                fqn: fb,
                type_args: ab,
                nullability: nb,
            },
        ) => {
            fa == fb
                && nullability_exact_compatible(*na, *nb)
                && aa.len() == ab.len()
                && aa.iter().zip(ab.iter()).all(|(x, y)| match (x, y) {
                    (TypeArg::Type(tx), TypeArg::Type(ty)) => ty_exact_ignoring_unspecified(tx, ty),
                    _ => x == y,
                })
        }
        (
            Ty::Array {
                elem: ea,
                nullability: na,
            },
            Ty::Array {
                elem: eb,
                nullability: nb,
            },
        ) => nullability_exact_compatible(*na, *nb) && ty_exact_ignoring_unspecified(ea, eb),
        (
            Ty::TypeVar {
                name: na,
                nullability: nua,
                ..
            },
            Ty::TypeVar {
                name: nb,
                nullability: nub,
                ..
            },
        ) => na == nb && nullability_exact_compatible(*nua, *nub),
        _ => false,
    }
}

// ---- Dot, Method-Ref & Static-Import Path Candidates ----

/// Kind of member/item produced by dot, method-reference, or enclosing-scope completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionMemberKind {
    Field,
    Method,
    EnumConstant,
    RecordComponent,
    NestedType(TypeKind),
    ClassLiteral,
    ThisKeyword,
    SuperKeyword,
}

/// A substituted method parameter for completion rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionParam {
    pub name: SmolStr,
    pub ty: Ty,
    pub is_varargs: bool,
}

/// A resolved, substituted, and access-checked member candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionMemberCandidate {
    pub name: SmolStr,
    pub kind: CompletionMemberKind,
    pub ty: Ty,
    pub params: Vec<CompletionParam>,
    pub type_params: Vec<SmolStr>,
    pub is_static: bool,
    pub is_deprecated: bool,
    pub is_java_lang_object: bool,
    pub inheritance_depth: usize,
    pub owner_fqn: String,
    pub workspace_decl: Option<(FileId, AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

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

fn resolved_target_fqn(
    db: &dyn DefDatabase,
    own_tree: &FileItemTree,
    target: &ResolvedTarget,
) -> Option<String> {
    match target {
        ResolvedTarget::IndexedType(fid, tid) => {
            if *fid == own_tree.file_id {
                Some(own_tree.types[*tid].qualified_name.clone())
            } else {
                Some(db.file_item_tree(*fid).types[*tid].qualified_name.clone())
            }
        }
        ResolvedTarget::LocalType(ty) => Some(ty.qualified_name.clone()),
        ResolvedTarget::BinaryType(fqn) => Some(fqn.clone()),
        _ => None,
    }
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

// ---- Shared Member Collector Helpers ----

#[derive(Clone, Copy)]
struct MemberCollectOpts {
    include_instance: bool,
    include_static: bool,
    exclude_abstract: bool,
    enforce_protected_receiver: bool,
    include_nested_types: bool,
}

#[derive(Clone, Copy)]
struct MemberFilter {
    include_instance: bool,
    include_static: bool,
    include_static_methods: bool,
    exclude_abstract: bool,
    include_nested_types: bool,
}

fn collect_members_for_ty(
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
fn collect_owner_members_raw(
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

struct MemberCandidateInput<'a> {
    name: &'a SmolStr,
    kind: MemberKind,
    is_static: bool,
    is_deprecated: bool,
    is_java_lang_object: bool,
    depth: usize,
    owner_fqn: &'a str,
    type_ref: Option<&'a str>,
    params: &'a [ParamSummary],
    type_params: &'a [SmolStr],
    eff_scope: NullnessScope,
    subst: &'a Substitution,
    is_raw: bool,
    workspace_decl: Option<(FileId, AstId)>,
    binary_target: Option<BinaryTarget>,
}

fn push_member_candidate(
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

fn erased_ty_key(ty: &Ty, fallback_raw: &str) -> String {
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

fn is_fqn_interface(db: &dyn DefDatabase, scope: &VisibleScope, fqn: &str) -> bool {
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

// ---- Lexical Scope Candidates ----

/// A lexical local variable, parameter, or pattern variable visible at a source offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexicalLocalCandidate {
    pub name: SmolStr,
    pub kind: LocalKind,
    pub ty: Ty,
    pub lexical_depth: usize,
    pub declaration_range: TextRange,
}

/// Collects all lexical locals, parameters, and flow-scoped pattern bindings visible at `offset`.
#[must_use]
pub fn collect_lexical_locals(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Vec<LexicalLocalCandidate> {
    let root = db.syntax_tree(file_id);
    let offset_size = TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return Vec::new();
    }

    let Some(tok) = token_at_completion_offset(&root, offset_size) else {
        return Vec::new();
    };
    let Some(start_node) = tok.parent() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen_names: FxHashSet<SmolStr> = FxHashSet::default();
    let mut lexical_depth = 0usize;
    let mut child_on_path = start_node.clone();

    let mut push_binding = |sym: LocalSymbol, decl_node: &SyntaxNode, depth: usize| {
        if seen_names.insert(sym.name.clone()) {
            let ty = infer_local_ty(db, file_id, decl_node);
            out.push(LexicalLocalCandidate {
                name: sym.name,
                kind: sym.kind,
                ty,
                lexical_depth: depth,
                declaration_range: sym.selection_range,
            });
        }
    };

    for ancestor in start_node.ancestors() {
        match ancestor.kind() {
            BLOCK => {
                let mut found_any = false;
                for decl in rev_children(&ancestor).filter(|n| n.kind() == LOCAL_VAR_DECL) {
                    for declarator in
                        rev_children(&decl).filter(|n| n.kind() == VARIABLE_DECLARATOR)
                    {
                        if declarator.text_range().end() > offset_size
                            || declarator.text_range().contains_inclusive(offset_size)
                        {
                            continue;
                        }
                        if let Some(name_node) = declarator.children().find(|n| n.kind() == NAME) {
                            let sym = LocalSymbol {
                                file_id,
                                name: node_ident_text(&name_node),
                                kind: LocalKind::LocalVar,
                                type_ref: None,
                                full_range: declarator.text_range(),
                                selection_range: name_node.text_range(),
                            };
                            push_binding(sym, &declarator, lexical_depth);
                            found_any = true;
                        }
                    }
                }
                if found_any || child_on_path.text_range() != start_node.text_range() {
                    lexical_depth += 1;
                }
            }
            FOR_STMT => {
                for decl in rev_children(&ancestor).filter(|n| n.kind() == LOCAL_VAR_DECL) {
                    for declarator in
                        rev_children(&decl).filter(|n| n.kind() == VARIABLE_DECLARATOR)
                    {
                        if declarator.text_range().end() > offset_size
                            || declarator.text_range().contains_inclusive(offset_size)
                        {
                            continue;
                        }
                        if let Some(name_node) = declarator.children().find(|n| n.kind() == NAME) {
                            let sym = LocalSymbol {
                                file_id,
                                name: node_ident_text(&name_node),
                                kind: LocalKind::LocalVar,
                                type_ref: None,
                                full_range: declarator.text_range(),
                                selection_range: name_node.text_range(),
                            };
                            push_binding(sym, &declarator, lexical_depth);
                        }
                    }
                }
                lexical_depth += 1;
            }
            FOREACH_STMT => {
                let after_paren = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == R_PAREN))
                    .map(|e| e.text_range().end());
                if after_paren.is_some_and(|end| offset_size >= end)
                    && let Some(name_node) = ancestor.children().find(|n| n.kind() == NAME)
                {
                    let sym = LocalSymbol {
                        file_id,
                        name: node_ident_text(&name_node),
                        kind: LocalKind::ForEachVar,
                        type_ref: None,
                        full_range: ancestor.text_range(),
                        selection_range: name_node.text_range(),
                    };
                    push_binding(sym, &ancestor, lexical_depth);
                    lexical_depth += 1;
                }
            }
            CATCH_CLAUSE if child_on_path.kind() == BLOCK => {
                if let Some(name_node) = ancestor.children().find(|n| n.kind() == NAME) {
                    let sym = LocalSymbol {
                        file_id,
                        name: node_ident_text(&name_node),
                        kind: LocalKind::CatchParam,
                        type_ref: None,
                        full_range: ancestor.text_range(),
                        selection_range: name_node.text_range(),
                    };
                    push_binding(sym, &ancestor, lexical_depth);
                    lexical_depth += 1;
                }
            }
            TRY_STMT => {
                let in_try_scope = child_on_path.kind() == RESOURCE_LIST
                    || ancestor
                        .children()
                        .find(|n| n.kind() == BLOCK)
                        .is_some_and(|b| b.text_range() == child_on_path.text_range());
                if in_try_scope
                    && let Some(res_list) = ancestor.children().find(|n| n.kind() == RESOURCE_LIST)
                {
                    for res in rev_children(&res_list).filter(|n| n.kind() == RESOURCE) {
                        if res.text_range().end() <= offset_size
                            && !res.text_range().contains_inclusive(offset_size)
                            && let Some(name_node) = res.children().find(|n| n.kind() == NAME)
                        {
                            let sym = LocalSymbol {
                                file_id,
                                name: node_ident_text(&name_node),
                                kind: LocalKind::ResourceVar,
                                type_ref: None,
                                full_range: res.text_range(),
                                selection_range: name_node.text_range(),
                            };
                            push_binding(sym, &res, lexical_depth);
                        }
                    }
                    lexical_depth += 1;
                }
            }
            LAMBDA_EXPR => {
                if let Some(params_node) = ancestor.children().find(|n| n.kind() == LAMBDA_PARAMS)
                    && offset_size >= params_node.text_range().end()
                {
                    for param in rev_children(&params_node).filter(|n| n.kind() == PARAM) {
                        if let Some(name_node) = param.children().find(|n| n.kind() == NAME) {
                            let sym = LocalSymbol {
                                file_id,
                                name: node_ident_text(&name_node),
                                kind: LocalKind::LambdaParam,
                                type_ref: None,
                                full_range: param.text_range(),
                                selection_range: name_node.text_range(),
                            };
                            push_binding(sym, &param, lexical_depth);
                        }
                    }
                    lexical_depth += 1;
                }
            }
            LOCAL_VAR_DECL | VARIABLE_DECLARATOR | ASSIGN_EXPR | EXPR_STMT | RETURN_STMT => {
                for bin in ancestor.descendants().filter(|n| {
                    n.kind() == BINARY_EXPR && has_direct_token_before(n, AMP2, offset_size)
                }) {
                    let ends_with_amp2 = bin
                        .children_with_tokens()
                        .filter(|e| !e.as_token().is_some_and(|t| t.kind().is_trivia()))
                        .last()
                        .and_then(|e| e.into_token())
                        .is_some_and(|t| t.kind() == AMP2 && t.text_range().end() <= offset_size);
                    if ends_with_amp2 {
                        let mut patterns = Vec::new();
                        collect_preceding_and_patterns(file_id, &bin, offset_size, &mut patterns);
                        for (sym, pat_node) in patterns.into_iter().rev() {
                            push_binding(sym, &pat_node, lexical_depth);
                        }
                    }
                }
            }
            BINARY_EXPR => {
                let mut patterns = Vec::new();
                collect_preceding_and_patterns(file_id, &ancestor, offset_size, &mut patterns);
                for (sym, pat_node) in patterns.into_iter().rev() {
                    push_binding(sym, &pat_node, lexical_depth);
                }
            }
            IF_STMT => {
                let r_paren_end = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == R_PAREN))
                    .map(|e| e.text_range().end());
                let else_start = ancestor
                    .children_with_tokens()
                    .find(|e| e.as_token().is_some_and(|t| t.kind() == ELSE_KW))
                    .map(|e| e.text_range().start());
                let in_then = r_paren_end.is_some_and(|s| offset_size >= s)
                    && else_start.is_none_or(|e| offset_size <= e);
                if in_then
                    && let Some(cond) = ancestor
                        .children()
                        .find(|c| r_paren_end.is_none_or(|end| c.text_range().end() <= end))
                {
                    let mut patterns = Vec::new();
                    collect_positive_patterns(file_id, &cond, &mut patterns);
                    for (sym, pat_node) in patterns.into_iter().rev() {
                        push_binding(sym, &pat_node, lexical_depth);
                    }
                }
            }
            SWITCH_CASE => {
                if let Some(label) = ancestor.children().find(|n| n.kind() == SWITCH_LABEL) {
                    let mut patterns = Vec::new();
                    for desc in label.children() {
                        if desc.text_range().end() <= offset_size {
                            match desc.kind() {
                                TYPE_PATTERN => collect_type_pattern(file_id, &desc, &mut patterns),
                                RECORD_PATTERN => {
                                    collect_record_pattern(file_id, &desc, &mut patterns);
                                }
                                _ => {}
                            }
                        }
                    }
                    for (sym, pat_node) in patterns.into_iter().rev() {
                        push_binding(sym, &pat_node, lexical_depth);
                    }
                }
            }
            METHOD_DECL | CONSTRUCTOR_DECL => {
                if let Some(param_list) = ancestor.children().find(|n| n.kind() == PARAM_LIST)
                    && offset_size >= param_list.text_range().end()
                {
                    for param in rev_children(&param_list).filter(|n| n.kind() == PARAM) {
                        if let Some(name_node) = param.children().find(|n| n.kind() == NAME) {
                            let sym = LocalSymbol {
                                file_id,
                                name: node_ident_text(&name_node),
                                kind: LocalKind::Param,
                                type_ref: None,
                                full_range: param.text_range(),
                                selection_range: name_node.text_range(),
                            };
                            push_binding(sym, &param, lexical_depth);
                        }
                    }
                }
                break;
            }
            INITIALIZER | FIELD_DECL | SOURCE_FILE => break,
            k if TypeKind::from_syntax(k).is_some() => break,
            _ => {}
        }

        child_on_path = ancestor;
    }

    out
}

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

// ---- In-Scope Types ----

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

// ---- Override / Implement Stub Candidates ----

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
    let mut index_by_sig: rustc_hash::FxHashMap<(SmolStr, Vec<String>), usize> =
        rustc_hash::FxHashMap::default();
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
    index_by_sig: &mut rustc_hash::FxHashMap<(SmolStr, Vec<String>), usize>,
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

// ---- CST Helpers ----

fn token_at_completion_offset(
    root: &SyntaxNode,
    offset: TextSize,
) -> Option<syntax::SyntaxToken> {
    let at = root.token_at_offset(offset);
    if offset > TextSize::from(0) {
        at.left_biased().or_else(|| root.token_at_offset(offset).right_biased())
    } else {
        at.right_biased().or_else(|| root.token_at_offset(offset).left_biased())
    }
}

fn has_direct_token_before(
    node: &SyntaxNode,
    kind: syntax::syntax_kind::SyntaxKind,
    offset: TextSize,
) -> bool {
    node.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == kind && t.text_range().end() <= offset)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ristretto_classfile::{
        BaseType, ClassAccessFlags, ClassFile, ConstantPool, Field, FieldAccessFlags, FieldType,
        JAVA_21, Method, MethodAccessFlags,
        attributes::{Annotation, Attribute},
    };

    use super::*;
    use crate::{
        BinaryMemberSymbol, BinaryModuleInfo, BinaryOrigin, BinaryTypeSymbol, ClasspathIndex,
        DefDatabase, FileOrigin, LanguageLevel, MemberKind, ModuleDependency, ModuleGraphData,
        ModuleId, ModuleScopeConfig, ModuleTarget, Nullability, NullnessScope, ParamSummary,
        PrimitiveType, RootDatabase, RootScope, SourceDatabase, TypeIdentity,
        test_fixture::{cursor, db_with, db_with_files},
    };
    use syntax::Release;

    fn bin_cls(
        fqn: &str,
        kind: TypeKind,
        type_params: &[&str],
        super_class: Option<&str>,
        interfaces: &[&str],
        members: Vec<BinaryMemberSymbol>,
        origin: BinaryOrigin,
    ) -> BinaryTypeSymbol {
        let (pkg, name) = match fqn.rsplit_once('.') {
            Some((p, n)) => (p.to_string(), SmolStr::new(n)),
            None => (String::new(), SmolStr::new(fqn)),
        };
        BinaryTypeSymbol {
            name,
            qualified_name: fqn.to_string(),
            internal_name: fqn.replace('.', "/"),
            package: pkg,
            enclosing_type: None,
            kind,
            identity: if matches!(kind, TypeKind::Interface | TypeKind::Annotation) {
                TypeIdentity::Unspecified
            } else {
                TypeIdentity::Identity
            },
            is_public: true,
            is_static: false,
            is_final: false,
            is_abstract: matches!(kind, TypeKind::Interface | TypeKind::Annotation),
            is_deprecated: false,
            nullness_scope: NullnessScope::Inherited,
            type_params: type_params.iter().map(|s| SmolStr::new(*s)).collect(),
            type_param_bounds: Default::default(),
            super_class: super_class.map(str::to_string),
            super_class_generic: None,
            interfaces: interfaces.iter().map(|s| (*s).to_string()).collect(),
            interfaces_generic: Vec::new(),
            permitted_subclasses: Vec::new(),
            members,
            nested_types: Vec::new(),
            origin,
        }
    }

    #[expect(clippy::too_many_arguments, reason = "concise test builder")]
    fn bin_method(
        owner: &str,
        name: &str,
        is_public: bool,
        is_static: bool,
        is_abstract: bool,
        is_final: bool,
        ret: &str,
        params: &[(&str, &str, bool)],
    ) -> BinaryMemberSymbol {
        BinaryMemberSymbol {
            owner_type: owner.to_string(),
            name: SmolStr::new(name),
            kind: MemberKind::Method,
            is_public,
            is_static,
            is_final,
            is_abstract,
            is_deprecated: false,
            nullness_scope: NullnessScope::Inherited,
            decl_nullability: None,
            type_params: Vec::new(),
            type_param_bounds: Default::default(),
            type_ref: Some(ret.to_string()),
            params: params
                .iter()
                .map(|(n, ty, va)| ParamSummary {
                    name: (!n.is_empty()).then(|| SmolStr::new(*n)),
                    type_ref: (*ty).to_string(),
                    is_varargs: *va,
                    decl_nullability: None,
                })
                .collect(),
            is_varargs: params.last().is_some_and(|(_, _, va)| *va),
        }
    }

    #[test]
    fn visibility_is_final_and_deprecated_lowering_across_declarations() {
        let src = "\
package com.example;

@Deprecated
public class Outer {
    private int privField;
    protected final String protField = \"\";
    int pkgField;
    public static final int PUB_CONST = 1;

    @java.lang.Deprecated
    protected void protMethod() {}

    private static class PrivNested {}
    public interface Iface {
        int CONST = 42;
        void api();
        default void def() {}
        private void helper() {}
        class NestedInIface {}
    }
    @interface Anno {
        String value();
        class NestedInAnno {}
    }
    enum Color {
        @Deprecated RED;
        Color() {}
        public void paint() {}
    }
    record Point(int x, @Deprecated int y) {}
}
";
        let (db, fid) = db_with(src);
        let tree = db.file_item_tree(fid);

        let (_, outer) = tree.find_type_by_fqn("com.example.Outer").unwrap();
        assert_eq!(outer.visibility, Visibility::Public);
        assert!(outer.is_deprecated);

        let member = |ty: &crate::TypeItem, name: &str| {
            ty.members
                .iter()
                .map(|&id| &tree.members[id])
                .find(|m| m.name == name)
                .unwrap_or_else(|| panic!("missing member {name}"))
        };

        assert_eq!(member(outer, "privField").visibility, Visibility::Private);
        assert!(!member(outer, "privField").is_final);
        assert_eq!(member(outer, "protField").visibility, Visibility::Protected);
        assert!(member(outer, "protField").is_final);
        assert_eq!(member(outer, "pkgField").visibility, Visibility::PackagePrivate);
        assert_eq!(member(outer, "PUB_CONST").visibility, Visibility::Public);
        assert!(member(outer, "PUB_CONST").is_final);
        let prot_m = member(outer, "protMethod");
        assert_eq!(prot_m.visibility, Visibility::Protected);
        assert!(prot_m.is_deprecated);

        let (_, priv_nested) = tree.find_type_by_fqn("com.example.Outer.PrivNested").unwrap();
        assert_eq!(priv_nested.visibility, Visibility::Private);

        let (_, iface) = tree.find_type_by_fqn("com.example.Outer.Iface").unwrap();
        assert_eq!(iface.visibility, Visibility::Public);
        assert_eq!(member(iface, "CONST").visibility, Visibility::Public);
        assert!(member(iface, "CONST").is_final);
        assert_eq!(member(iface, "api").visibility, Visibility::Public);
        assert_eq!(member(iface, "def").visibility, Visibility::Public);
        assert_eq!(member(iface, "helper").visibility, Visibility::Private);

        let (_, nested_in_iface) = tree
            .find_type_by_fqn("com.example.Outer.Iface.NestedInIface")
            .unwrap();
        assert_eq!(nested_in_iface.visibility, Visibility::Public);

        let (_, anno) = tree.find_type_by_fqn("com.example.Outer.Anno").unwrap();
        assert_eq!(anno.visibility, Visibility::PackagePrivate);
        assert_eq!(member(anno, "value").visibility, Visibility::Public);
        let (_, nested_in_anno) = tree
            .find_type_by_fqn("com.example.Outer.Anno.NestedInAnno")
            .unwrap();
        assert_eq!(nested_in_anno.visibility, Visibility::Public);

        let (_, color) = tree.find_type_by_fqn("com.example.Outer.Color").unwrap();
        assert_eq!(color.visibility, Visibility::PackagePrivate);
        let red = member(color, "RED");
        assert_eq!(red.visibility, Visibility::Public);
        assert!(red.is_final);
        assert!(red.is_deprecated);
        let enum_ctor = color
            .members
            .iter()
            .map(|&id| &tree.members[id])
            .find(|m| m.kind == MemberKind::Constructor)
            .unwrap();
        assert_eq!(enum_ctor.visibility, Visibility::Private);

        let (_, point) = tree.find_type_by_fqn("com.example.Outer.Point").unwrap();
        assert_eq!(member(point, "x").visibility, Visibility::Public);
        assert!(member(point, "x").is_final);
        assert!(!member(point, "x").is_deprecated);
        assert_eq!(member(point, "y").visibility, Visibility::Public);
        assert!(member(point, "y").is_final);
        assert!(member(point, "y").is_deprecated);

        // Compact source file (JEP 512)
        let compact = "int count = 1;\nvoid main() {}\n";
        let (cdb, cfid) = db_with(compact);
        let ctree = cdb.file_item_tree(cfid);
        for &mid in &ctree.top_level_members {
            assert_eq!(ctree.members[mid].visibility, Visibility::PackagePrivate);
        }
    }

    #[test]
    fn classfile_decodes_final_and_deprecated_flags() {
        let mut cp = ConstantPool::default();
        let this_cls = cp.add_class("com/example/Bin").unwrap();
        let super_cls = cp.add_class("java/lang/Object").unwrap();
        let dep_attr = cp.add_utf8("Deprecated").unwrap();
        let rva_attr = cp.add_utf8("RuntimeVisibleAnnotations").unwrap();
        let dep_ann = cp.add_utf8("Ljava/lang/Deprecated;").unwrap();
        let fname = cp.add_utf8("CONST").unwrap();
        let fdesc = cp.add_utf8("I").unwrap();
        let mname = cp.add_utf8("oldApi").unwrap();
        let mdesc = cp.add_utf8("()V").unwrap();

        let cf = ClassFile {
            version: JAVA_21,
            access_flags: ClassAccessFlags::PUBLIC | ClassAccessFlags::SUPER,
            this_class: this_cls,
            super_class: super_cls,
            fields: vec![Field {
                access_flags: FieldAccessFlags::PUBLIC
                    | FieldAccessFlags::STATIC
                    | FieldAccessFlags::FINAL,
                name_index: fname,
                descriptor_index: fdesc,
                field_type: FieldType::Base(BaseType::Int),
                attributes: vec![Attribute::Deprecated {
                    name_index: dep_attr,
                }],
            }],
            methods: vec![Method {
                access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::FINAL,
                name_index: mname,
                descriptor_index: mdesc,
                attributes: vec![Attribute::RuntimeVisibleAnnotations {
                    name_index: rva_attr,
                    annotations: vec![Annotation {
                        type_index: dep_ann,
                        elements: Vec::new(),
                    }],
                }],
            }],
            attributes: vec![Attribute::Deprecated {
                name_index: dep_attr,
            }],
            constant_pool: cp,
            ..Default::default()
        };
        let mut bytes = Vec::new();
        cf.to_bytes(&mut bytes).unwrap();
        let Some(crate::ParsedClassfile::Type(bin)) =
            crate::parse_class_bytes(&bytes, BinaryOrigin::Jar { label: "test.jar".into() })
                .unwrap()
        else {
            panic!("expected ParsedClassfile::Type");
        };
        assert!(bin.is_deprecated);
        let field = bin.members.iter().find(|m| m.name == "CONST").unwrap();
        assert!(field.is_final);
        assert!(field.is_deprecated);
        let method = bin.members.iter().find(|m| m.name == "oldApi").unwrap();
        assert!(method.is_final);
        assert!(method.is_deprecated);
    }

    #[test]
    fn jls_6_6_access_ctx_nestmates_protected_and_cross_package() {
        let base_src = "\
package p1;
public class Base {
    public int pubField;
    protected int protField;
    int pkgField;
    private int privField;
    protected static int protStatic;
    private static class PrivInner {}
    public class NestSibling {
        void test() {
            /*nest*/
        }
    }
}
class PkgOnly {}
";
        let same_pkg_src = "\
package p1;
public class SamePkg {
    void test() {
        /*same_pkg*/
    }
}
";
        let sub_src = "\
package p2;
import p1.Base;
public class Sub extends Base {
    void test(Base baseArg, Sub subArg) {
        /*sub*/
    }
}
";
        let other_src = "\
package p2;
import p1.Base;
public class Unrelated {
    void test() {
        /*other*/
    }
}
";
        let db = db_with_files(&[
            (1, base_src),
            (2, same_pkg_src),
            (3, sub_src),
            (4, other_src),
        ]);
        let base_tree = db.file_item_tree(FileId(1));
        let (_, base_ty) = base_tree.find_type_by_fqn("p1.Base").unwrap();
        let (priv_inner_id, _) = base_tree.find_type_by_fqn("p1.Base.PrivInner").unwrap();
        let (pkg_only_id, _) = base_tree.find_type_by_fqn("p1.PkgOnly").unwrap();

        let nest_ctx = AccessCtx::for_offset(&db, FileId(1), cursor(base_src, "/*nest*/"));
        let nest_scope = VisibleScope::for_file(&db, FileId(1));
        // Nestmate sees Base's private members and private nested class
        assert!(nest_ctx.is_member_accessible(
            &db,
            &nest_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Private,
            false,
            None,
        ));
        assert!(nest_ctx.is_workspace_type_accessible(&db, &nest_scope, FileId(1), priv_inner_id));

        let same_ctx = AccessCtx::for_offset(&db, FileId(2), cursor(same_pkg_src, "/*same_pkg*/"));
        let same_scope = VisibleScope::for_file(&db, FileId(2));
        assert!(same_ctx.is_workspace_type_accessible(&db, &same_scope, FileId(1), pkg_only_id));
        assert!(!same_ctx.is_workspace_type_accessible(&db, &same_scope, FileId(1), priv_inner_id));
        assert!(same_ctx.is_member_accessible(
            &db,
            &same_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::PackagePrivate,
            false,
            None,
        ));
        assert!(!same_ctx.is_member_accessible(
            &db,
            &same_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Private,
            false,
            None,
        ));

        let sub_ctx = AccessCtx::for_offset(&db, FileId(3), cursor(sub_src, "/*sub*/"));
        let sub_scope = VisibleScope::for_file(&db, FileId(3));
        let base_recv = Ty::raw_class("p1.Base");
        let sub_recv = Ty::raw_class("p2.Sub");
        // Protected static accessible without receiver restriction
        assert!(sub_ctx.is_member_accessible(
            &db,
            &sub_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Protected,
            true,
            None,
        ));
        // Protected instance accessible on `this`/`Sub`, rejected on `Base` receiver (JLS §6.6.2)
        assert!(sub_ctx.is_member_accessible(
            &db,
            &sub_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Protected,
            false,
            Some(&sub_recv),
        ));
        assert!(!sub_ctx.is_member_accessible(
            &db,
            &sub_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Protected,
            false,
            Some(&base_recv),
        ));
        // PackagePrivate rejected cross-package
        assert!(!sub_ctx.is_member_accessible(
            &db,
            &sub_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::PackagePrivate,
            false,
            None,
        ));

        let other_ctx = AccessCtx::for_offset(&db, FileId(4), cursor(other_src, "/*other*/"));
        let other_scope = VisibleScope::for_file(&db, FileId(4));
        assert!(!other_ctx.is_workspace_type_accessible(&db, &other_scope, FileId(1), pkg_only_id));
        assert!(!other_ctx.is_member_accessible(
            &db,
            &other_scope,
            "p1.Base",
            "p1",
            None,
            Some("p1.Base"),
            Visibility::Protected,
            false,
            Some(&sub_recv),
        ));
        let _ = base_ty;
    }

    #[test]
    fn match_identifier_prefix_case_and_camelcase() {
        assert_eq!(match_identifier("", "HashSet"), Some(MatchScore::ExactPrefix));
        assert_eq!(
            match_identifier("HashSe", "HashSet"),
            Some(MatchScore::ExactPrefix)
        );
        assert_eq!(
            match_identifier("hashse", "HashSet"),
            Some(MatchScore::CaseInsensitivePrefix)
        );
        assert_eq!(
            match_identifier("HSet", "HashSet"),
            Some(MatchScore::CamelCaseHump)
        );
        assert_eq!(
            match_identifier("HS", "HashSet"),
            Some(MatchScore::CamelCaseHump)
        );
        assert_eq!(
            match_identifier("ArrLi", "ArrayList"),
            Some(MatchScore::CamelCaseHump)
        );
        assert_eq!(
            match_identifier("CHM", "ConcurrentHashMap"),
            Some(MatchScore::CamelCaseHump)
        );
        assert_eq!(
            match_identifier("cHM", "concurrentHashMap"),
            Some(MatchScore::CamelCaseHump)
        );
        assert_eq!(match_identifier("HSet", "hashSet"), None);
        assert_eq!(match_identifier("XYZ", "HashSet"), None);
        assert_eq!(match_identifier("Alist", "ArrayList"), None);
    }

    #[test]
    fn visible_scope_matching_types_isolation_jpms_and_mrjar() {
        let mut db = RootDatabase::default();
        let mod_app = ModuleId(0);
        let mod_lib = ModuleId(1);
        let f_app_main = FileId(1);
        let f_app_test = FileId(2);
        let f_lib_main = FileId(3);
        let f_lib_overlay = FileId(4);
        let f_lib_test = FileId(5);

        db.set_file_text(
            f_app_main,
            Arc::new("module app { requires java.base; requires lib; }\n".into()),
        );
        db.set_file_text(
            f_app_test,
            Arc::new("package app.test; public class AppTestHelper {}\n".into()),
        );
        db.set_file_text(
            f_lib_main,
            Arc::new("package lib.pub; public class LibWidget {}\n".into()),
        );
        db.set_file_text(
            f_lib_overlay,
            Arc::new(
                "package lib.pub; public class LibWidget { public static class Nested {} }\n".into(),
            ),
        );
        db.set_file_text(
            f_lib_test,
            Arc::new("package lib.test; public class LibTestSecret {}\n".into()),
        );
        let f_lib_modinfo = FileId(6);
        db.set_file_text(
            f_lib_modinfo,
            Arc::new("module lib { exports lib.pub; }\n".into()),
        );
        let f_app_user = FileId(7);
        db.set_file_text(
            f_app_user,
            Arc::new("package app; public class AppMain {}\n".into()),
        );

        for fid in [
            f_app_main,
            f_app_test,
            f_lib_main,
            f_lib_overlay,
            f_lib_test,
            f_lib_modinfo,
            f_app_user,
        ] {
            db.set_file_language_level(fid, LanguageLevel::latest());
        }

        db.set_workspace_modules(vec![
            (mod_app, Arc::new(vec![f_app_main, f_app_user, f_app_test])),
            (
                mod_lib,
                Arc::new(vec![f_lib_modinfo, f_lib_main, f_lib_overlay, f_lib_test]),
            ),
        ]);

        let mut graph = ModuleGraphData::default();
        graph.modules.insert(
            mod_app,
            ModuleScopeConfig {
                id: mod_app,
                base_release: Release::new(21),
                test_release: Release::new(21),
                dependencies: vec![ModuleDependency::Module {
                    target: ModuleTarget::Workspace(mod_lib),
                    scope: RootScope::Main,
                    exported: false,
                }],
            },
        );
        graph.modules.insert(
            mod_lib,
            ModuleScopeConfig {
                id: mod_lib,
                base_release: Release::new(21),
                test_release: Release::new(21),
                dependencies: vec![],
            },
        );
        for (fid, mid, scope, ov) in [
            (f_app_main, mod_app, RootScope::Main, None),
            (f_app_user, mod_app, RootScope::Main, None),
            (f_app_test, mod_app, RootScope::Test, None),
            (f_lib_modinfo, mod_lib, RootScope::Main, None),
            (f_lib_main, mod_lib, RootScope::Main, None),
            (f_lib_overlay, mod_lib, RootScope::Main, Some(Release::new(21))),
            (f_lib_test, mod_lib, RootScope::Test, None),
        ] {
            graph.file_origins.insert(
                fid,
                FileOrigin {
                    module_id: mid,
                    scope,
                    release_override: ov,
                },
            );
        }
        db.set_workspace_module_graph(Arc::new(graph));

        let mut cp = ClasspathIndex::default();
        let java_base = BinaryOrigin::Jdk {
            module_name: Some(SmolStr::new("java.base")),
        };
        cp.insert_module(BinaryModuleInfo {
            name: SmolStr::new("java.base"),
            nullness_scope: NullnessScope::Inherited,
            exports: vec!["java.lang".into(), "java.util".into()],
            requires_transitive: vec![],
        });
        cp.insert_module(BinaryModuleInfo {
            name: SmolStr::new("java.sql"),
            nullness_scope: NullnessScope::Inherited,
            exports: vec!["java.sql".into()],
            requires_transitive: vec![],
        });
        cp.insert_type(bin_cls(
            "java.util.HashSet",
            TypeKind::Class,
            &["E"],
            Some("java.lang.Object"),
            &[],
            vec![],
            java_base.clone(),
        ));
        cp.insert_type(bin_cls(
            "jdk.internal.misc.Unsafe",
            TypeKind::Class,
            &[],
            Some("java.lang.Object"),
            &[],
            vec![],
            java_base,
        ));
        cp.finalize();
        db.set_classpath_index(Arc::new(cp));

        let scope = VisibleScope::for_file(&db, f_app_user);
        let app_tree = db.file_item_tree(f_app_user);

        // Main file must NOT see AppTestHelper or LibTestSecret
        let (test_hits, _) = scope.matching_visible_types(&db, &app_tree, "Test", 50);
        assert!(test_hits.is_empty());

        // Main file must NOT see unexported jdk.internal.misc.Unsafe
        let (unsafe_hits, _) = scope.matching_visible_types(&db, &app_tree, "Unsafe", 50);
        assert!(unsafe_hits.is_empty());

        // Main file sees HashSet via CamelCase "HSet"
        let (hs_hits, _) = scope.matching_visible_types(&db, &app_tree, "HSet", 50);
        assert_eq!(hs_hits.len(), 1);
        assert_eq!(hs_hits[0].0.fqn(), "java.util.HashSet");
        assert_eq!(hs_hits[0].1, MatchScore::CamelCaseHump);

        // MR-JAR overlay deduplication: LibWidget appears exactly once, pointing to f_lib_overlay
        let (lib_hits, _) = scope.matching_visible_types(&db, &app_tree, "LibWidget", 50);
        assert_eq!(lib_hits.len(), 1);
        assert!(matches!(
            &lib_hits[0].0,
            VisibleTypeOrigin::Workspace { file_id, fqn, .. }
            if *file_id == f_lib_overlay && fqn == "lib.pub.LibWidget"
        ));

        // Subpackages & types
        let (subpkgs, direct_types) = scope.visible_subpackages_and_types(&db, &app_tree, "java");
        assert!(subpkgs.contains("util"));
        assert!(!subpkgs.contains("sql"));
        assert!(direct_types.is_empty());

        let (util_sub, util_types) =
            scope.visible_subpackages_and_types(&db, &app_tree, "java.util");
        assert!(util_sub.is_empty());
        assert_eq!(util_types.len(), 1);
        assert_eq!(util_types[0].fqn(), "java.util.HashSet");

        // JPMS modules & own packages
        let mods = scope.visible_jpms_modules();
        assert!(mods.contains("java.base"));
        assert!(mods.contains("lib"));
        assert!(!mods.contains("java.sql"));

        let own_pkgs = scope.own_module_packages(&app_tree);
        assert!(own_pkgs.contains("app"));
        assert!(!own_pkgs.contains("lib.pub"));
    }

    #[test]
    fn salsa_early_cutoff_preserved_with_visibility_and_simple_name_index() {
        let initial = "\
package p;
public class Alpha {
    private int work() { return 1; }
}
";
        let edited = "\
package p;
public class Alpha {
    private int work() {
        int a = 1;
        int b = 2;
        return a + b;
    }
}
";
        let (mut db, fid) = db_with(initial);
        let tree_before = db.file_item_tree(fid);
        let mod_before = db.module_index(ModuleId(0));
        let ws_before = db.workspace_index();

        db.set_file_text(fid, Arc::new(edited.to_string()));
        let tree_after = db.file_item_tree(fid);
        let mod_after = db.module_index(ModuleId(0));
        let ws_after = db.workspace_index();

        assert_eq!(tree_before, tree_after);
        assert!(Arc::ptr_eq(&mod_before, &mod_after));
        assert!(Arc::ptr_eq(&ws_before, &ws_after));
    }

    #[test]
    fn expected_type_and_score_at_various_cursor_sites() {
        let src = "\
package p;
interface Fn { int apply(String s); }
class Helper {
    static void take(int a, String b) {}
}
public class Demo {
    int f(String s) {
        int a = /*var_init*/;
        String b = \"\";
        b = /*assign*/;
        Helper.take(1, /*call_arg*/);
        if (/*cond*/) {}
        Fn fn = x -> /*lambda_ret*/;
        return /*ret*/;
    }
    void bad() {
        throw /*throw_pos*/;
    }
}
";
        let (db, fid) = db_with(src);
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*var_init*/")),
            Some(Ty::Primitive(PrimitiveType::Int))
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*assign*/")),
            Some(Ty::string())
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*call_arg*/")),
            Some(Ty::string())
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*cond*/")),
            Some(Ty::Primitive(PrimitiveType::Boolean))
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*lambda_ret*/")),
            Some(Ty::Primitive(PrimitiveType::Int))
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*ret*/")),
            Some(Ty::Primitive(PrimitiveType::Int))
        );
        assert_eq!(
            expected_type_at_offset(&db, fid, cursor(src, "/*throw_pos*/")),
            Some(Ty::raw_class("java.lang.Throwable"))
        );

        let int_ty = Ty::Primitive(PrimitiveType::Int);
        let long_ty = Ty::Primitive(PrimitiveType::Long);
        let str_ty = Ty::string();
        assert_eq!(
            score_expected_type(&db, fid, &int_ty, Some(&int_ty)),
            TypeMatchScore::Exact
        );
        assert_eq!(
            score_expected_type(&db, fid, &int_ty, Some(&long_ty)),
            TypeMatchScore::Assignable
        );
        assert_eq!(
            score_expected_type(&db, fid, &str_ty, Some(&int_ty)),
            TypeMatchScore::Neutral
        );
    }

    #[test]
    fn dot_method_ref_and_static_import_candidates() {
        let src = "\
package p;
import org.jspecify.annotations.NullMarked;
import org.jspecify.annotations.Nullable;

@NullMarked
class User {
    public String getName() { return \"\"; }
    private void secret() {}
    public static User create() { return new User(); }
    public static class Builder {}
}
class Box<T> {
    public T getValue() { return null; }
}
public class Caller {
    void test(Box<@Nullable User> box, String[] arr) {
        /*dot_box*/box.getValue().;
        /*dot_arr*/arr.;
        /*dot_type*/User.;
        /*mref_type*/User::;
        /*mref_expr*/box::;
    }
}
";
        let (mut db, fid) = db_with(src);
        let mut cp = ClasspathIndex::default();
        let jdk = BinaryOrigin::Jdk {
            module_name: Some(SmolStr::new("java.base")),
        };
        cp.insert_type(bin_cls(
            "java.lang.Object",
            TypeKind::Class,
            &[],
            None,
            &[],
            vec![
                bin_method("java.lang.Object", "toString", true, false, false, false, "java.lang.String", &[]),
                bin_method("java.lang.Object", "clone", false, false, false, false, "java.lang.Object", &[]),
            ],
            jdk,
        ));
        cp.finalize();
        db.set_classpath_index(Arc::new(cp));

        let root = db.syntax_tree(fid);
        let recv_at = |marker: &str| {
            let off = syntax::TextSize::from(cursor(src, marker));
            let tok = root.token_at_offset(off).right_biased().unwrap();
            tok.parent_ancestors()
                .find(|n| matches!(n.kind(), FIELD_ACCESS_EXPR | METHOD_REF_EXPR))
                .unwrap()
                .children()
                .next()
                .unwrap()
        };

        let box_res =
            collect_dot_candidates(&db, fid, &recv_at("/*dot_box*/"), cursor(src, "box.getValue()."));
        assert!(matches!(box_res.receiver_kind, Some(DotReceiverKind::Value(_))));
        assert!(box_res.members.iter().any(|m| m.name == "getName" && m.inheritance_depth == 0));
        assert!(!box_res.members.iter().any(|m| m.name == "secret"));
        let to_str = box_res.members.iter().find(|m| m.name == "toString").unwrap();
        assert!(to_str.is_java_lang_object);
        assert!(to_str.inheritance_depth > 0);
        if let Some(DotReceiverKind::Value(ty)) = &box_res.receiver_kind {
            assert_eq!(ty.nullability(), Nullability::Nullable);
        }

        let arr_res = collect_dot_candidates(&db, fid, &recv_at("/*dot_arr*/"), cursor(src, "arr."));
        assert!(
            arr_res
                .members
                .iter()
                .any(|m| m.name == "length" && m.ty == Ty::Primitive(PrimitiveType::Int))
        );
        assert!(
            arr_res
                .members
                .iter()
                .any(|m| m.name == "clone" && matches!(m.ty, Ty::Array { .. }))
        );

        let type_res =
            collect_dot_candidates(&db, fid, &recv_at("/*dot_type*/"), cursor(src, "User."));
        assert!(matches!(type_res.receiver_kind, Some(DotReceiverKind::Type(_))));
        assert!(type_res.members.iter().any(|m| m.name == "create" && m.is_static));
        assert!(
            type_res
                .members
                .iter()
                .any(|m| m.name == "Builder" && matches!(m.kind, CompletionMemberKind::NestedType(_)))
        );
        assert!(
            type_res
                .members
                .iter()
                .any(|m| m.name == "class" && m.kind == CompletionMemberKind::ClassLiteral)
        );
        assert!(!type_res.members.iter().any(|m| m.name == "getName"));

        let mref_type =
            collect_method_ref_candidates(&db, fid, &recv_at("/*mref_type*/"), cursor(src, "User::"));
        assert!(mref_type.is_type_qualifier);
        assert!(mref_type.offers_new);
        assert!(mref_type.methods.iter().any(|m| m.name == "getName"));
        assert!(mref_type.methods.iter().any(|m| m.name == "create"));

        let mref_expr =
            collect_method_ref_candidates(&db, fid, &recv_at("/*mref_expr*/"), cursor(src, "box::"));
        assert!(!mref_expr.is_type_qualifier);
        assert!(!mref_expr.offers_new);
        assert!(mref_expr.methods.iter().any(|m| m.name == "getValue"));

        let static_imp = collect_static_import_path_candidates(
            &db,
            fid,
            "p.User",
            cursor(src, "/*dot_type*/"),
        );
        assert!(static_imp.members.iter().any(|m| m.name == "create"));
        assert!(static_imp.members.iter().any(|m| m.name == "Builder"));
    }

    #[test]
    fn lexical_locals_enclosing_members_and_override_candidates() {
        let src = "\
package p;
interface Handler<T> {
    void handle(T item);
    default void helper() {}
}
abstract class Base<T> implements Handler<T> {
    public int priority() { return 0; }
    public final void locked() {}
    public void helper() {}
}
class User {}
public class Impl extends Base<User> {
    private int fieldVal;
    void m(int paramA) {
        String x = \"outer\";
        {
            int x = 1;
            if (x > 0) {
                /*scope*/
            }
            int later = 2;
        }
    }
    void anonTest() {
        Handler<User> h = new Handler<User>() {
            /*anon_body*/
        };
    }
    /*class_body*/
}
";
        let (db, fid) = db_with(src);
        let locals = collect_lexical_locals(&db, fid, cursor(src, "/*scope*/"));
        // Shadowing: inner `int x` shadows outer `String x`
        let xs: Vec<_> = locals.iter().filter(|l| l.name == "x").collect();
        assert_eq!(xs.len(), 1);
        assert_eq!(xs[0].ty, Ty::Primitive(PrimitiveType::Int));
        // Forward decl `later` excluded
        assert!(!locals.iter().any(|l| l.name == "later"));
        // Outer param included with larger depth
        assert!(locals.iter().any(|l| l.name == "paramA" && l.lexical_depth > xs[0].lexical_depth));

        let enc = collect_enclosing_and_static_import_members(&db, fid, cursor(src, "/*scope*/"));
        assert!(
            enc.enclosing_members
                .iter()
                .any(|m| m.name == "fieldVal" && m.inheritance_depth == 0)
        );
        assert!(
            enc.enclosing_members
                .iter()
                .any(|m| m.name == "priority" && m.inheritance_depth > 0)
        );

        let in_scope_types = collect_in_scope_types(&db, fid, cursor(src, "/*scope*/"));
        assert!(in_scope_types.iter().any(|t| t.simple_name == "User"));
        assert!(in_scope_types.iter().any(|t| t.simple_name == "Impl"));

        let root = db.syntax_tree(fid);
        let class_body = root
            .token_at_offset(syntax::TextSize::from(cursor(src, "/*class_body*/")))
            .right_biased()
            .unwrap()
            .parent_ancestors()
            .find(|n| n.kind() == CLASS_BODY)
            .unwrap();
        let overrides = collect_override_candidates(&db, fid, &class_body);
        let handle = overrides.iter().find(|o| o.name == "handle").unwrap();
        assert!(handle.must_implement);
        assert_eq!(handle.params.len(), 1);
        assert_eq!(handle.params[0].1, Ty::raw_class("p.User"));
        let helper = overrides.iter().find(|o| o.name == "helper").unwrap();
        // Implemented in concrete superclass Base -> must_implement == false
        assert!(!helper.must_implement);
        // `locked()` is final -> excluded
        assert!(!overrides.iter().any(|o| o.name == "locked"));

        let anon_body = root
            .token_at_offset(syntax::TextSize::from(cursor(src, "/*anon_body*/")))
            .right_biased()
            .unwrap()
            .parent_ancestors()
            .find(|n| n.kind() == CLASS_BODY)
            .unwrap();
        let anon_overrides = collect_override_candidates(&db, fid, &anon_body);
        let anon_handle = anon_overrides.iter().find(|o| o.name == "handle").unwrap();
        assert!(anon_handle.must_implement);
        assert_eq!(anon_handle.params[0].1, Ty::raw_class("p.User"));
    }

    #[test]
    fn dot_super_outer_this_package_and_override_dedup() {
        let src = "\
package p;
interface Greeter {
    void abstractGreet();
    default String defaultGreet() { return \"hi\"; }
}
class Parent {
    public String work(int a) { return \"\"; }
    public String work(String s) { return s; }
    private void hidden() {}
}
public class Child extends Parent implements Greeter {
    public String work(int a) { return \"child\"; }
    public void abstractGreet() {}
    void childRun() {
        /*sup*/super.;
    }
    class Inner {
        void run() {
            /*iface_sup*/Greeter.super.;
            /*outer*/Child.;
            /*pkg*/java.util.;
        }
    }
}
";
        let (mut db, fid) = db_with(src);
        let mut cp = ClasspathIndex::default();
        cp.insert_type(bin_cls(
            "java.util.List",
            TypeKind::Interface,
            &["E"],
            Some("java.lang.Object"),
            &[],
            vec![],
            BinaryOrigin::Jdk {
                module_name: Some(SmolStr::new("java.base")),
            },
        ));
        cp.finalize();
        db.set_classpath_index(Arc::new(cp));

        let root = db.syntax_tree(fid);
        let recv_at = |dot_marker: &str| {
            let off = syntax::TextSize::from(cursor(src, dot_marker));
            let tok = root.token_at_offset(off).left_biased().unwrap();
            tok.parent_ancestors()
                .find(|n| n.kind() == FIELD_ACCESS_EXPR)
                .unwrap()
                .children()
                .next()
                .unwrap()
        };

        let sup_res = collect_dot_candidates(&db, fid, &recv_at("super."), cursor(src, "super."));
        assert!(matches!(sup_res.receiver_kind, Some(DotReceiverKind::Super(_))));
        assert!(sup_res.members.iter().any(|m| m.name == "work"));
        assert!(!sup_res.members.iter().any(|m| m.name == "hidden"));

        let iface_sup_res = collect_dot_candidates(
            &db,
            fid,
            &recv_at("Greeter.super."),
            cursor(src, "Greeter.super."),
        );
        assert!(iface_sup_res.members.iter().any(|m| m.name == "defaultGreet"));
        assert!(!iface_sup_res.members.iter().any(|m| m.name == "abstractGreet"));

        let outer_res = collect_dot_candidates(&db, fid, &recv_at("Child."), cursor(src, "Child."));
        assert!(outer_res.members.iter().any(|m| m.name == "this" && m.kind == CompletionMemberKind::ThisKeyword));
        assert!(outer_res.members.iter().any(|m| m.name == "super" && m.kind == CompletionMemberKind::SuperKeyword));

        let pkg_res = collect_dot_candidates(&db, fid, &recv_at("java.util."), cursor(src, "java.util."));
        assert!(matches!(pkg_res.receiver_kind, Some(DotReceiverKind::Package(ref p)) if p == "java.util"));
        assert!(pkg_res.package_types.iter().any(|t| t.fqn() == "java.util.List"));

        // Verify overload preservation + override deduplication on Child instance
        let this_expr = root
            .token_at_offset(syntax::TextSize::from(cursor(src, "/*sup*/")))
            .right_biased()
            .unwrap()
            .parent_ancestors()
            .find(|n| n.kind() == CLASS_DECL)
            .unwrap();
        let child_ty = Ty::raw_class("p.Child");
        let child_ctx = InferCtx::new(&db, fid);
        let access = AccessCtx::for_offset(&db, fid, cursor(src, "/*sup*/"));
        let child_members = collect_members_for_ty(
            &child_ctx,
            &access,
            &child_ty,
            MemberCollectOpts {
                include_instance: true,
                include_static: false,
                exclude_abstract: false,
                enforce_protected_receiver: false,
                include_nested_types: false,
            },
        );
        let work_overloads: Vec<_> = child_members.iter().filter(|m| m.name == "work").collect();
        assert_eq!(work_overloads.len(), 2);
        let work_int = work_overloads
            .iter()
            .find(|m| m.params.first().is_some_and(|p| p.ty == Ty::Primitive(PrimitiveType::Int)))
            .unwrap();
        assert_eq!(work_int.inheritance_depth, 0);
        let _ = this_expr;
    }

    #[test]
    fn lexical_locals_patterns_resources_and_static_boundaries() {
        let src = "\
package p;
import static p.Statics.MAGIC;
class Statics {
    public static final int MAGIC = 7;
}
public class Scopes<T> {
    int instField;
    static int statField;
    static void staticMethod() {
        /*in_static*/
    }
    void flow(Object obj, java.util.List<String> items) {
        try (var res = new Object()) {
            for (int i = 0; i < 3; i++) {
                for (var item : items) {
                    if (obj instanceof String s) {
                        /*flow*/
                    }
                }
            }
        } catch (RuntimeException ex) {
            /*in_catch*/
        }
        boolean b = obj instanceof Integer n && /*after_amp2*/;
    }
}
";
        let (db, fid) = db_with(src);
        let flow_locals = collect_lexical_locals(&db, fid, cursor(src, "/*flow*/"));
        assert!(flow_locals.iter().any(|l| l.name == "s" && l.kind == LocalKind::PatternVar));
        assert!(flow_locals.iter().any(|l| l.name == "item" && l.kind == LocalKind::ForEachVar));
        assert!(flow_locals.iter().any(|l| l.name == "i" && l.kind == LocalKind::LocalVar));
        assert!(flow_locals.iter().any(|l| l.name == "res" && l.kind == LocalKind::ResourceVar));

        let catch_locals = collect_lexical_locals(&db, fid, cursor(src, "/*in_catch*/"));
        assert!(catch_locals.iter().any(|l| l.name == "ex" && l.kind == LocalKind::CatchParam));
        assert!(!catch_locals.iter().any(|l| l.name == "res"));

        let amp_locals = collect_lexical_locals(&db, fid, cursor(src, "/*after_amp2*/"));
        assert!(amp_locals.iter().any(|l| l.name == "n" && l.kind == LocalKind::PatternVar));

        let static_enc =
            collect_enclosing_and_static_import_members(&db, fid, cursor(src, "/*in_static*/"));
        assert!(static_enc.enclosing_members.iter().any(|m| m.name == "statField"));
        assert!(!static_enc.enclosing_members.iter().any(|m| m.name == "instField"));
        assert!(static_enc.static_imported_members.iter().any(|m| m.name == "MAGIC"));

        let static_types = collect_in_scope_types(&db, fid, cursor(src, "/*in_static*/"));
        assert!(!static_types.iter().any(|t| t.simple_name == "T"));

        let flow_types = collect_in_scope_types(&db, fid, cursor(src, "/*flow*/"));
        assert!(flow_types.iter().any(|t| t.simple_name == "T" && t.origin == InScopeTypeOrigin::TypeParam));
    }

    #[test]
    fn flow_scoped_pattern_completion_across_flat_and_chain() {
        let src = "\
class FlatAndPatterns {
    void test(Object o1, Object o2, Object o3, Object o4) {
        boolean b = o1 instanceof String s1
            && (/*pos2*/o2 instanceof Integer i2)
            && (/*pos3*/o3 instanceof Long l3)
            && (/*pos4*/o4 instanceof Double d4)
            && /*pos5*/s1.length() + /*pos5_i*/i2 + /*pos5_l*/l3 + /*pos5_d*/d4 > 0;
        boolean unparen = o1 instanceof String us1
            && /*upos2*/o2 instanceof Integer ui2
            && /*upos3*/o3 instanceof Long ul3
            && /*upos4*/o4 instanceof Double ud4
            && /*upos5*/us1.length() + /*upos5_i*/ui2 + /*upos5_l*/ul3 + /*upos5_d*/ud4 > 0;
        boolean trailing = o1 instanceof String ts1
            && o2 instanceof Integer ti2
            && o3 instanceof Long tl3
            && o4 instanceof Double td4
            && /*trailing*/;
    }
}
";
        let (db, fid) = db_with(src);
        let names_at = |marker: &str| -> Vec<String> {
            collect_lexical_locals(&db, fid, cursor(src, marker))
                .into_iter()
                .filter(|l| l.kind == LocalKind::PatternVar)
                .map(|l| l.name.to_string())
                .collect()
        };

        let at2 = names_at("/*pos2*/");
        assert!(at2.contains(&"s1".to_string()), "got {at2:?}");

        let at3 = names_at("/*pos3*/");
        assert!(at3.contains(&"s1".to_string()) && at3.contains(&"i2".to_string()), "got {at3:?}");

        let at4 = names_at("/*pos4*/");
        assert!(
            at4.contains(&"s1".to_string())
                && at4.contains(&"i2".to_string())
                && at4.contains(&"l3".to_string()),
            "got {at4:?}"
        );

        for m in ["/*pos5*/", "/*pos5_i*/", "/*pos5_l*/", "/*pos5_d*/"] {
            let at5 = names_at(m);
            for expected in ["s1", "i2", "l3", "d4"] {
                assert!(at5.contains(&expected.to_string()), "missing {expected} at {m}: {at5:?}");
            }
        }

        let at_trailing = names_at("/*trailing*/");
        for expected in ["ts1", "ti2", "tl3", "td4"] {
            assert!(
                at_trailing.contains(&expected.to_string()),
                "missing {expected} at trailing: {at_trailing:?}"
            );
        }

        let u2 = names_at("/*upos2*/");
        assert!(u2.contains(&"us1".to_string()), "got {u2:?}");
        for future in ["ui2", "ul3", "ud4"] {
            assert!(
                !u2.contains(&future.to_string()),
                "later pattern {future} leaked into /*upos2*/: {u2:?}"
            );
        }
        let u3 = names_at("/*upos3*/");
        assert!(u3.contains(&"us1".to_string()) && u3.contains(&"ui2".to_string()), "got {u3:?}");
        let u4 = names_at("/*upos4*/");
        assert!(
            u4.contains(&"us1".to_string())
                && u4.contains(&"ui2".to_string())
                && u4.contains(&"ul3".to_string()),
            "got {u4:?}"
        );
        for m in ["/*upos5*/", "/*upos5_i*/", "/*upos5_l*/", "/*upos5_d*/"] {
            let u5 = names_at(m);
            for expected in ["us1", "ui2", "ul3", "ud4"] {
                assert!(u5.contains(&expected.to_string()), "missing {expected} at {m}: {u5:?}");
            }
        }
    }

    #[test]
    fn visible_scope_sorts_before_truncation_and_marks_truncated() {
        let mut db = RootDatabase::default();
        let mut cp = ClasspathIndex::default();
        let jdk = BinaryOrigin::Jdk {
            module_name: Some(SmolStr::new("java.base")),
        };
        cp.insert_type(bin_cls("java.util.HashMap", TypeKind::Class, &[], None, &[], vec![], jdk.clone()));
        cp.insert_type(bin_cls("java.util.HashSet", TypeKind::Class, &[], None, &[], vec![], jdk.clone()));
        cp.insert_type(bin_cls("java.util.hashTool", TypeKind::Class, &[], None, &[], vec![], jdk));
        cp.finalize();
        db.set_classpath_index(Arc::new(cp));
        let fid = FileId(1);
        db.set_file_text(fid, Arc::new("class A {}".into()));
        db.set_file_language_level(fid, LanguageLevel::latest());
        db.set_workspace_files(Arc::new(vec![fid]));

        let scope = VisibleScope::for_file(&db, fid);
        let tree = db.file_item_tree(fid);
        let (hits, truncated) = scope.matching_visible_types(&db, &tree, "Hash", 2);
        assert!(truncated);
        assert_eq!(hits.len(), 2);
        // ExactPrefix ("HashMap", "HashSet") must sort ahead of CaseInsensitivePrefix ("hashTool")
        assert_eq!(hits[0].0.simple_name(), "HashMap");
        assert_eq!(hits[0].1, MatchScore::ExactPrefix);
        assert_eq!(hits[1].0.simple_name(), "HashSet");
        assert_eq!(hits[1].1, MatchScore::ExactPrefix);
    }
}
