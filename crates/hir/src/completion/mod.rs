//! Semantic code completion primitives: identifier matching, JLS §6.6 access control,
//! expected-type scoring, and candidate collection over HIR symbols and types.
//! See `docs/specs/0010-code-completion.md`.

mod access;
mod dot;
mod enclosing;
mod expected_ty;
mod in_scope_types;
mod matcher;
mod members;
mod override_stubs;
mod scope;
#[cfg(test)]
mod tests;

use smol_str::SmolStr;
use syntax::{SyntaxNode, TextSize, syntax_kind::SyntaxKind};

use crate::{
    AstId, BinaryTarget, DefDatabase, FileId, Ty, TypeKind, item_tree::FileItemTree,
    resolve::ResolvedTarget,
};

pub use access::AccessCtx;
pub use dot::{
    DotCompletionResult, DotReceiverKind, MethodRefCompletionResult, StaticImportPathResult,
    collect_dot_candidates, collect_method_ref_candidates, collect_static_import_path_candidates,
};
pub use enclosing::{EnclosingAndStaticMembers, collect_enclosing_and_static_import_members};
pub use expected_ty::{
    TypeMatchScore, expected_type_at_offset, expected_type_for_node, score_expected_type,
};
pub use in_scope_types::{InScopeTypeCandidate, InScopeTypeOrigin, collect_in_scope_types};
pub use matcher::{MatchScore, match_identifier};
pub use override_stubs::{OverrideCandidate, collect_override_candidates};
pub use scope::{LexicalLocalCandidate, collect_lexical_locals};

pub(super) const OBJECT_FQN: &str = "java.lang.Object";
pub(super) const THROWABLE_FQN: &str = "java.lang.Throwable";
pub(super) const CLASS_FQN: &str = "java.lang.Class";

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

pub(super) fn resolved_target_fqn(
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

pub(super) fn token_at_completion_offset(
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

pub(super) fn has_direct_token_before(
    node: &SyntaxNode,
    kind: SyntaxKind,
    offset: TextSize,
) -> bool {
    node.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == kind && t.text_range().end() <= offset)
    })
}
