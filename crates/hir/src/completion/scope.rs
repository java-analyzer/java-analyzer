//! Lexical scope local variable, parameter, and flow-scoped pattern binding candidates.

use rustc_hash::FxHashSet;
use smol_str::SmolStr;
use syntax::{SyntaxNode, TextRange, TextSize, syntax_kind::SyntaxKind::*};

use crate::{
    DefDatabase, FileId, LocalKind, Ty, TypeKind,
    infer::infer_local_ty,
    resolve::{
        LocalSymbol, collect_positive_patterns, collect_preceding_and_patterns,
        collect_record_pattern, collect_type_pattern, rev_children,
    },
    symbols::node_ident_text,
};

use super::{has_direct_token_before, token_at_completion_offset};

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
