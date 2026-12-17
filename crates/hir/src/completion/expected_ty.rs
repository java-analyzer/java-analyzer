//! Expected target type inference and type-match scoring for completion ranking.

use syntax::{
    SyntaxNode, TextSize,
    ext::{has_direct_token, is_type_node},
    syntax_kind::SyntaxKind::*,
};

use crate::{
    DefDatabase, FileId, Nullability, PrimitiveType, Ty, TypeArg, TypeKind, VisibleScope,
    infer::{InferCtx, find_functional_interface_sam_in_scope},
    ty::is_assignable_in_scope,
};

use super::{THROWABLE_FQN, has_direct_token_before, token_at_completion_offset};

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
