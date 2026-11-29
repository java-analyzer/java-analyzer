use hir::TypeKind;
use syntax::{
    SyntaxElement, SyntaxNode, SyntaxToken, TextRange, TextSize,
    ext::{has_direct_token, is_type_node, path_segments, path_text},
    syntax_kind::SyntaxKind::{self, *},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeClauseConstraint {
    Any,
    ExtendsClass,
    InterfaceOnly,
    Permits,
    Throwable,
}

#[derive(Debug, Clone)]
pub(crate) enum CompletionContext {
    ImportDecl {
        is_static: bool,
        is_module: bool,
        /// Path before the last `.` (empty if no `.` yet).
        target_path: String,
    },
    ModuleDirective {
        directive: ModuleDirectiveKind,
        /// Dotted prefix before the current segment (including trailing `.`, e.g. `"java."`).
        dotted_prefix: String,
    },
    ModuleBody,
    DotAccess {
        receiver: SyntaxNode,
    },
    QualifiedTypePath {
        segments: Vec<String>,
        for_new_expr: bool,
        for_annotation: bool,
    },
    MethodRef {
        qualifier: SyntaxNode,
    },
    Annotation,
    NewExpr {
        new_expr: SyntaxNode,
        outer_receiver: Option<SyntaxNode>,
    },
    TypePosition {
        constraint: TypeClauseConstraint,
        allow_primitives: bool,
        allow_void: bool,
    },
    ClassBodyMember {
        body_node: SyntaxNode,
        already_has_override: bool,
        already_has_body_block: bool,
        stub_replace_range: TextRange,
    },
    UnqualifiedExprOrStmt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleDirectiveKind {
    Requires,
    ExportsOrOpens,
    Other,
}

#[derive(Debug, Clone)]
pub(crate) struct ClassifiedContext {
    pub(crate) prefix: String,
    pub(crate) replace_range: TextRange,
    pub(crate) has_following_lparen: bool,
    pub(crate) has_following_langle: bool,
    pub(crate) kind: CompletionContext,
}

pub(crate) fn classify_completion_context(
    root: &SyntaxNode,
    text: &str,
    offset: u32,
) -> Option<ClassifiedContext> {
    let text_len = u32::try_from(text.len()).ok()?;
    if offset > text_len {
        return None;
    }
    let offset_size = TextSize::from(offset);

    if is_inside_comment_or_literal(root, offset_size) {
        return None;
    }

    let (prefix, replace_range, prefix_token) = compute_prefix_and_range(root, text, offset_size);
    let tail = text.get(usize::from(replace_range.end())..).unwrap_or("");
    let has_following_lparen = tail.starts_with('(');
    let has_following_langle = tail.starts_with('<');

    let kind = classify_syntax_context(root, offset_size, replace_range, prefix_token.as_ref())?;

    Some(ClassifiedContext {
        prefix,
        replace_range,
        has_following_lparen,
        has_following_langle,
        kind,
    })
}

/// Guard suppressing Java completions inside comments, string/char literals, text blocks,
/// and numeric literals.
///
/// Future embedded language-injection completions (e.g. `@Language("SQL")`, `// language=JSON`
/// inside `STRING_LITERAL` / `TEXT_BLOCK`, tracked in `docs/plans/language-injections.md`)
/// will dispatch from this guard.
fn is_inside_comment_or_literal(root: &SyntaxNode, offset: TextSize) -> bool {
    let at = root.token_at_offset(offset);
    let check = |tok: &SyntaxToken| -> bool {
        let range = tok.text_range();
        if offset <= range.start() || offset > range.end() {
            return false;
        }
        match tok.kind() {
            LINE_COMMENT | INT_NUMBER | LONG_NUMBER | FLOAT_NUMBER | DOUBLE_NUMBER => true,
            BLOCK_COMMENT => !is_closed_block_comment(tok.text()) || offset < range.end(),
            STRING_LITERAL => !is_closed_quoted(tok.text(), '"') || offset < range.end(),
            CHAR_LITERAL => !is_closed_quoted(tok.text(), '\'') || offset < range.end(),
            TEXT_BLOCK => !is_closed_text_block(tok.text()) || offset < range.end(),
            _ => false,
        }
    };

    match (at.clone().left_biased(), at.right_biased()) {
        (None, None) => false,
        (Some(left), None) => check(&left),
        (None, Some(right)) => check(&right),
        (Some(left), Some(right)) => check(&left) || (right != left && check(&right)),
    }
}

fn is_closed_block_comment(text: &str) -> bool {
    text.len() >= 4 && text.starts_with("/*") && text.ends_with("*/")
}

fn is_closed_quoted(text: &str, quote: char) -> bool {
    if text.len() < 2 || !text.starts_with(quote) || !text.ends_with(quote) {
        return false;
    }
    let body = &text[..text.len() - 1];
    let backslashes = body.chars().rev().take_while(|&c| c == '\\').count();
    backslashes % 2 == 0
}

fn is_closed_text_block(text: &str) -> bool {
    if text.len() < 6 || !text.starts_with("\"\"\"") || !text.ends_with("\"\"\"") {
        return false;
    }
    let body = &text[..text.len() - 3];
    let backslashes = body.chars().rev().take_while(|&c| c == '\\').count();
    backslashes % 2 == 0
}

fn compute_prefix_and_range(
    root: &SyntaxNode,
    text: &str,
    offset: TextSize,
) -> (String, TextRange, Option<SyntaxToken>) {
    if offset > TextSize::from(0)
        && let Some(tok) = root.token_at_offset(offset).left_biased()
        && (tok.kind() == IDENT || tok.kind().is_keyword())
    {
        let range = tok.text_range();
        if range.start() <= offset && offset <= range.end() {
            let start = usize::from(range.start());
            let end = usize::from(offset);
            let prefix = text.get(start..end).unwrap_or("").to_string();
            return (prefix, range, Some(tok));
        }
    }
    (String::new(), TextRange::empty(offset), None)
}

fn prev_significant_token(root: &SyntaxNode, offset: TextSize) -> Option<SyntaxToken> {
    let mut cursor = if offset > TextSize::from(0) {
        root.token_at_offset(offset).left_biased()
    } else {
        None
    };
    while let Some(tok) = cursor {
        if tok.text_range().end() <= offset && !tok.kind().is_trivia() {
            return Some(tok);
        }
        cursor = tok.prev_token();
    }
    None
}

fn anchor_node_for_completion(
    root: &SyntaxNode,
    offset: TextSize,
    prefix_token: Option<&SyntaxToken>,
) -> Option<(SyntaxNode, Option<SyntaxToken>)> {
    if let Some(tok) = prefix_token {
        let parent = tok.parent()?;
        return Some((parent, Some(tok.clone())));
    }

    let Some(prev_sig) = prev_significant_token(root, offset) else {
        return Some((root.clone(), None));
    };

    let mut node = prev_sig.parent()?;
    // If `prev_sig` explicitly closes a construct (like `;`, `}`, or an argument/param list `)`),
    // climb to its enclosing container unless `)` belongs to a completed annotation inside a
    // modifier list (handled below).
    match prev_sig.kind() {
        SEMICOLON => {
            if matches!(
                node.kind(),
                IMPORT_DECL
                    | MODULE_DIRECTIVE
                    | LOCAL_VAR_DECL
                    | FIELD_DECL
                    | EXPR_STMT
                    | RETURN_STMT
                    | THROW_STMT
                    | YIELD_STMT
                    | ASSERT_STMT
                    | BREAK_STMT
                    | CONTINUE_STMT
                    | PACKAGE_DECL
                    | EMPTY_STMT
            ) && let Some(parent) = node.parent()
            {
                node = parent;
            }
        }
        R_CURLY => {
            if matches!(
                node.kind(),
                BLOCK | CLASS_BODY | ENUM_BODY | MODULE_BODY | ARRAY_INIT | SWITCH_BODY
            ) && let Some(parent) = node.parent()
            {
                if matches!(
                    parent.kind(),
                    METHOD_DECL
                        | CONSTRUCTOR_DECL
                        | INITIALIZER
                        | IF_STMT
                        | WHILE_STMT
                        | FOR_STMT
                        | FOREACH_STMT
                        | TRY_STMT
                        | CATCH_CLAUSE
                        | FINALLY_CLAUSE
                        | SYNCHRONIZED_STMT
                        | SWITCH_STMT
                        | SWITCH_EXPR
                        | LAMBDA_EXPR
                        | CLASS_DECL
                        | INTERFACE_DECL
                        | ENUM_DECL
                        | RECORD_DECL
                        | ANNOTATION_TYPE_DECL
                        | MODULE_DECL
                        | ENUM_CONSTANT
                        | NEW_EXPR
                ) && let Some(grand) = parent.parent()
                {
                    node = grand;
                } else {
                    node = parent;
                }
            }
        }
        R_PAREN => {
            if node.kind() == ANNOTATION_ARGS
                && let Some(anno) = node.parent()
                && anno.kind() == ANNOTATION
                && let Some(anno_parent) = anno.parent()
            {
                node = anno_parent;
            } else if node.kind() == ARG_LIST
                && let Some(call) = node.parent()
                && let Some(call_parent) = call.parent()
            {
                node = call_parent;
            }
        }
        IDENT if node.kind() == NAME_REF => {
            if let Some(path) = node.parent()
                && path.kind() == PATH
                && let Some(path_parent) = path.parent()
                && path_parent.kind() == ANNOTATION
                && let Some(anno_parent) = path_parent.parent()
            {
                // `@Override <cursor>` (whitespace after finished annotation): climb out of ANNOTATION.
                node = anno_parent;
            }
        }
        _ => {}
    }

    Some((node, Some(prev_sig)))
}

fn classify_syntax_context(
    root: &SyntaxNode,
    offset: TextSize,
    replace_range: TextRange,
    prefix_token: Option<&SyntaxToken>,
) -> Option<CompletionContext> {
    let (anchor, sig_tok) = anchor_node_for_completion(root, offset, prefix_token)?;
    let has_prefix_tok = prefix_token.is_some();

    // 1. Trailing `.` immediately after a `PATH_TYPE` (e.g. `new java.util.<cursor>`, `List<java.util.<cursor>>`,
    //    `extends java.util.<cursor>`).
    if !has_prefix_tok
        && let Some(ref sig) = sig_tok
        && sig.kind() == DOT
        && let Some(prev_el) = prev_non_trivia_sibling_or_token(sig)
        && let Some(path_ty) = prev_el.as_node().filter(|n| n.kind() == PATH_TYPE)
    {
        let for_new_expr = path_ty.parent().is_some_and(|p| p.kind() == NEW_EXPR)
            || anchor
                .ancestors()
                .any(|a| a.kind() == NEW_EXPR && !is_inside_new_expr_subscope(&a, offset));
        let segs = path_segments(path_ty);
        if !segs.is_empty() {
            return Some(CompletionContext::QualifiedTypePath {
                segments: segs,
                for_new_expr,
                for_annotation: false,
            });
        }
    }

    // 2. Walk ancestors from innermost to outermost.
    for node in anchor.ancestors() {
        match node.kind() {
            IMPORT_DECL => {
                if !has_direct_token(&node, SEMICOLON) || sig_tok.as_ref().is_none_or(|t| t.kind() != SEMICOLON) {
                    return Some(classify_import_decl(&node, offset));
                }
            }
            MODULE_DIRECTIVE => {
                return Some(classify_module_directive(&node, offset, replace_range));
            }
            MODULE_BODY => {
                return Some(CompletionContext::ModuleBody);
            }
            ANNOTATION => {
                if !is_inside_node_kind(&anchor, ANNOTATION_ARGS, &node) {
                    if let Some(path_node) = node.children().find(|n| n.kind() == PATH) {
                        let target_path = path_before_last_dot(&path_node, offset);
                        if !target_path.is_empty() {
                            let segs = target_path.split('.').map(str::to_string).collect();
                            return Some(CompletionContext::QualifiedTypePath {
                                segments: segs,
                                for_new_expr: false,
                                for_annotation: true,
                            });
                        }
                    }
                    return Some(CompletionContext::Annotation);
                }
                return Some(CompletionContext::UnqualifiedExprOrStmt);
            }
            FIELD_ACCESS_EXPR => {
                if is_after_direct_dot(&node, offset)
                    && let Some(recv) = node.children().next()
                {
                    if recv.kind() == NEW_EXPR
                        && !recv
                            .children()
                            .any(|c| matches!(c.kind(), ARG_LIST | ARRAY_INIT | CLASS_BODY))
                        && let Some(path_ty) = recv.children().find(|c| c.kind() == PATH_TYPE)
                    {
                        let segs = path_segments(&path_ty);
                        if !segs.is_empty() {
                            return Some(CompletionContext::QualifiedTypePath {
                                segments: segs,
                                for_new_expr: true,
                                for_annotation: false,
                            });
                        }
                    }
                    return Some(CompletionContext::DotAccess { receiver: recv });
                }
            }
            METHOD_CALL_EXPR => {
                if is_on_direct_method_name_after_dot(&node, offset, &anchor)
                    && let Some(recv) = node.children().next()
                {
                    return Some(CompletionContext::DotAccess { receiver: recv });
                }
            }
            CLASS_LITERAL => {
                if is_after_direct_dot(&node, offset)
                    && let Some(recv) = node.children().next()
                {
                    return Some(CompletionContext::DotAccess { receiver: recv });
                }
            }
            THIS_EXPR | SUPER_EXPR => {
                if is_after_direct_dot(&node, offset)
                    && let Some(recv) = node.children().next()
                {
                    return Some(CompletionContext::DotAccess { receiver: recv });
                }
            }
            METHOD_REF_EXPR => {
                if is_after_direct_colon2(&node, offset)
                    && let Some(qual) = node.children().next()
                {
                    return Some(CompletionContext::MethodRef { qualifier: qual });
                }
            }
            NEW_EXPR => {
                if !is_inside_new_expr_subscope(&node, offset) {
                    // Check if cursor is inside a dotted PATH_TYPE (e.g. `new java.util.Ar`)
                    if let Some(path_ty) = node.children().find(|c| c.kind() == PATH_TYPE)
                        && path_ty.text_range().contains_inclusive(offset)
                        && let Some(segs) = path_type_segments_before_last_dot(&path_ty, offset)
                    {
                        return Some(CompletionContext::QualifiedTypePath {
                            segments: segs,
                            for_new_expr: true,
                            for_annotation: false,
                        });
                    }
                    let outer_receiver = if has_direct_token(&node, DOT) {
                        node.children().next().filter(|c| !is_type_node(c.kind()))
                    } else {
                        None
                    };
                    return Some(CompletionContext::NewExpr {
                        new_expr: node,
                        outer_receiver,
                    });
                }
            }
            PATH_TYPE => {
                // First check if this PATH_TYPE is actually bare `pri` inside CLASS_BODY/ENUM_BODY.
                if let Some(member_ctx) = try_classify_class_body_member_from_path_type(
                    &node,
                    offset,
                    replace_range,
                ) {
                    return Some(member_ctx);
                }
                if let Some(segs) = path_type_segments_before_last_dot(&node, offset) {
                    let for_new_expr = node.parent().is_some_and(|p| p.kind() == NEW_EXPR);
                    return Some(CompletionContext::QualifiedTypePath {
                        segments: segs,
                        for_new_expr,
                        for_annotation: false,
                    });
                }
                if let Some((constraint, allow_primitives, allow_void)) =
                    type_position_info(&node)
                {
                    return Some(CompletionContext::TypePosition {
                        constraint,
                        allow_primitives,
                        allow_void,
                    });
                }
            }
            EXTENDS_CLAUSE | IMPLEMENTS_CLAUSE | PERMITS_CLAUSE | THROWS_CLAUSE | TYPE_ARGS => {
                if let Some((constraint, allow_primitives, allow_void)) =
                    clause_type_position_info(&node)
                {
                    return Some(CompletionContext::TypePosition {
                        constraint,
                        allow_primitives,
                        allow_void,
                    });
                }
            }
            CONSTRUCTOR_DECL => {
                if let Some(member_ctx) = try_classify_parameterless_ctor_override(
                    &node,
                    &anchor,
                    offset,
                    replace_range,
                ) {
                    return Some(member_ctx);
                }
            }
            ERROR => {
                if let Some(body_node) = node.parent()
                    && matches!(body_node.kind(), CLASS_BODY | ENUM_BODY)
                    && is_in_class_or_enum_member_area(&body_node, offset)
                {
                    let (already_has_override, stub_replace_range) =
                        member_modifier_info(Some(&node), replace_range);
                    let already_has_body_block =
                        node.children().any(|c| c.kind() == BLOCK);
                    return Some(CompletionContext::ClassBodyMember {
                        body_node,
                        already_has_override,
                        already_has_body_block,
                        stub_replace_range,
                    });
                }
            }
            CLASS_BODY | ENUM_BODY => {
                if is_in_class_or_enum_member_area(&node, offset) {
                    return Some(CompletionContext::ClassBodyMember {
                        body_node: node,
                        already_has_override: false,
                        already_has_body_block: false,
                        stub_replace_range: replace_range,
                    });
                }
            }
            BLOCK | EXPR_STMT | RETURN_STMT | THROW_STMT | YIELD_STMT | ASSERT_STMT
            | LOCAL_VAR_DECL | ARG_LIST | LAMBDA_EXPR | FOR_STMT | FOREACH_STMT | IF_STMT
            | WHILE_STMT | DO_STMT | SWITCH_EXPR | SWITCH_STMT | TERNARY_EXPR | BINARY_EXPR
            | ASSIGN_EXPR | UNARY_EXPR | ARRAY_ACCESS_EXPR | ARRAY_INIT | CAST_EXPR
            | INSTANCEOF_EXPR | PAREN_EXPR | INITIALIZER => {
                return Some(CompletionContext::UnqualifiedExprOrStmt);
            }
            _ => {}
        }
    }

    // Fallback for top-level compact source file statements or empty file.
    Some(CompletionContext::UnqualifiedExprOrStmt)
}

fn prev_non_trivia_sibling_or_token(tok: &SyntaxToken) -> Option<SyntaxElement> {
    let mut cur = tok.prev_sibling_or_token();
    while let Some(el) = cur {
        let is_trivia = el.as_token().is_some_and(|t| t.kind().is_trivia());
        if !is_trivia {
            return Some(el);
        }
        cur = el.prev_sibling_or_token();
    }
    None
}

fn is_inside_node_kind(inner: &SyntaxNode, kind: SyntaxKind, stop_at: &SyntaxNode) -> bool {
    for anc in inner.ancestors() {
        if anc == *stop_at {
            return false;
        }
        if anc.kind() == kind {
            return true;
        }
    }
    false
}

fn is_after_direct_dot(node: &SyntaxNode, offset: TextSize) -> bool {
    node.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == DOT && t.text_range().end() <= offset)
    })
}

fn is_after_direct_colon2(node: &SyntaxNode, offset: TextSize) -> bool {
    node.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == COLON2 && t.text_range().end() <= offset)
    })
}

fn is_on_direct_method_name_after_dot(
    method_call: &SyntaxNode,
    offset: TextSize,
    anchor: &SyntaxNode,
) -> bool {
    let Some(dot) = method_call
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == DOT)
    else {
        return false;
    };
    if offset < dot.text_range().end() {
        return false;
    }
    if let Some(arg_list) = method_call.children().find(|n| n.kind() == ARG_LIST)
        && offset > arg_list.text_range().start()
    {
        return false;
    }
    anchor.kind() == NAME_REF || anchor == method_call
}

fn is_inside_new_expr_subscope(new_expr: &SyntaxNode, offset: TextSize) -> bool {
    if let Some(args) = new_expr.children().find(|n| n.kind() == ARG_LIST)
        && let Some(lp) = args
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| t.kind() == L_PAREN)
        && offset >= lp.text_range().end()
    {
        return true;
    }
    if let Some(arr) = new_expr.children().find(|n| n.kind() == ARRAY_INIT)
        && arr.text_range().contains_inclusive(offset)
    {
        return true;
    }
    if let Some(body) = new_expr.children().find(|n| n.kind() == CLASS_BODY)
        && body.text_range().contains_inclusive(offset)
    {
        return true;
    }
    // Inside `new ArrayList<Str<cursor>>()`: `TYPE_ARGS` handles `TypePosition`
    if let Some(path_ty) = new_expr.children().find(|n| n.kind() == PATH_TYPE)
        && path_ty
            .descendants()
            .any(|d| d.kind() == TYPE_ARGS && d.text_range().contains_inclusive(offset))
    {
        return true;
    }
    false
}

fn classify_import_decl(import_decl: &SyntaxNode, offset: TextSize) -> CompletionContext {
    let is_static = has_direct_token(import_decl, STATIC_KW);
    let direct_module_kw = import_decl.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == IDENT && t.text() == "module" && t.text_range().end() <= offset)
    });

    let path_node = import_decl.children().find(|n| n.kind() == PATH);
    let path_text_str = path_node.as_ref().map(path_text).unwrap_or_default();

    // `import module <cursor>` without a following identifier parses `"module"` as `PATH`!
    let is_module = !is_static
        && (direct_module_kw
            || (path_text_str == "module"
                && path_node
                    .as_ref()
                    .is_some_and(|p| p.text_range().end() < offset)));

    let target_path = if is_module {
        if direct_module_kw {
            path_node
                .as_ref()
                .map(|p| path_before_last_dot(p, offset))
                .unwrap_or_default()
        } else {
            String::new()
        }
    } else {
        path_node
            .as_ref()
            .map(|p| path_before_last_dot(p, offset))
            .unwrap_or_default()
    };

    CompletionContext::ImportDecl {
        is_static,
        is_module,
        target_path,
    }
}

fn path_before_last_dot(path_node: &SyntaxNode, offset: TextSize) -> String {
    let mut raw = String::new();
    for tok in path_node
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
    {
        if tok.text_range().start() >= offset {
            break;
        }
        if !tok.kind().is_trivia() {
            let take_len = if tok.text_range().end() <= offset {
                tok.text().len()
            } else {
                usize::from(offset - tok.text_range().start())
            };
            if let Some(slice) = tok.text().get(..take_len) {
                raw.push_str(slice);
            }
        }
    }
    match raw.rsplit_once('.') {
        Some((before, _)) => before.to_string(),
        None => String::new(),
    }
}

fn path_type_segments_before_last_dot(
    path_ty: &SyntaxNode,
    offset: TextSize,
) -> Option<Vec<String>> {
    let mut segs = Vec::new();
    let mut saw_dot = false;
    for el in path_ty.children_with_tokens() {
        if el.text_range().start() >= offset {
            break;
        }
        match el {
            SyntaxElement::Token(t) if t.kind() == DOT && t.text_range().end() <= offset => {
                saw_dot = true;
            }
            SyntaxElement::Node(n) if n.kind() == NAME_REF && n.text_range().end() <= offset => {
                segs.push(n.text().to_string());
            }
            _ => {}
        }
    }
    if !saw_dot || segs.is_empty() {
        return None;
    }
    // Check if the cursor is inside the final segment (meaning `segs` already excluded it because
    // `n.text_range().end() > offset` or it ended right at `offset` after the last dot).
    // Wait: if `n.text_range().end() == offset`, e.g. `java.util.Li<cursor>`, `segs` included `"Li"`!
    // Pop `"Li"` if `NAME_REF` ends at `offset` and follows the last `DOT`!
    if let Some(last_name) = path_ty
        .children()
        .filter(|n| n.kind() == NAME_REF && n.text_range().start() <= offset)
        .last()
    {
        let last_dot_end = path_ty
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| t.kind() == DOT && t.text_range().end() <= offset)
            .map(|t| t.text_range().end())
            .max();
        if let Some(dot_end) = last_dot_end
            && last_name.text_range().start() >= dot_end
            && last_name.text_range().end() <= offset
        {
            segs.pop();
        }
    }
    (!segs.is_empty()).then_some(segs)
}

fn classify_module_directive(
    directive_node: &SyntaxNode,
    offset: TextSize,
    replace_range: TextRange,
) -> CompletionContext {
    let first_kw = directive_node
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == IDENT)
        .map(|t| t.text().to_string())
        .unwrap_or_default();

    let directive = match first_kw.as_str() {
        "requires" => ModuleDirectiveKind::Requires,
        "exports" | "opens" => ModuleDirectiveKind::ExportsOrOpens,
        _ => ModuleDirectiveKind::Other,
    };

    let mut dotted_prefix = String::new();
    if let Some(path_node) = directive_node
        .children()
        .find(|n| n.kind() == PATH && n.text_range().start() <= offset)
    {
        let before_dot = path_before_last_dot(&path_node, replace_range.end());
        if !before_dot.is_empty() {
            dotted_prefix = format!("{before_dot}.");
        }
    }

    CompletionContext::ModuleDirective {
        directive,
        dotted_prefix,
    }
}

fn type_position_info(path_ty: &SyntaxNode) -> Option<(TypeClauseConstraint, bool, bool)> {
    let parent = path_ty.parent()?;
    if matches!(
        parent.kind(),
        EXTENDS_CLAUSE | IMPLEMENTS_CLAUSE | PERMITS_CLAUSE | THROWS_CLAUSE | TYPE_ARGS
    ) {
        return clause_type_position_info(&parent);
    }
    if parent.kind() == TYPE_PARAM {
        return Some((TypeClauseConstraint::Any, false, false));
    }
    if matches!(
        parent.kind(),
        PARAM | RECORD_COMPONENT | FIELD_DECL | LOCAL_VAR_DECL | ARRAY_TYPE | CAST_EXPR | INSTANCEOF_EXPR | TYPE_PATTERN
    ) {
        return Some((TypeClauseConstraint::Any, true, false));
    }
    if parent.kind() == METHOD_DECL {
        return Some((TypeClauseConstraint::Any, true, true));
    }
    Some((TypeClauseConstraint::Any, true, false))
}

fn clause_type_position_info(clause: &SyntaxNode) -> Option<(TypeClauseConstraint, bool, bool)> {
    match clause.kind() {
        EXTENDS_CLAUSE => {
            let owner_kind = clause.parent().map(|p| p.kind());
            let constraint = if owner_kind == Some(INTERFACE_DECL) {
                TypeClauseConstraint::InterfaceOnly
            } else {
                TypeClauseConstraint::ExtendsClass
            };
            Some((constraint, false, false))
        }
        IMPLEMENTS_CLAUSE => Some((TypeClauseConstraint::InterfaceOnly, false, false)),
        PERMITS_CLAUSE => Some((TypeClauseConstraint::Permits, false, false)),
        THROWS_CLAUSE => Some((TypeClauseConstraint::Throwable, false, false)),
        TYPE_ARGS => Some((TypeClauseConstraint::Any, false, false)),
        _ => None,
    }
}

fn is_in_class_or_enum_member_area(body: &SyntaxNode, offset: TextSize) -> bool {
    if body.kind() == CLASS_BODY {
        return true;
    }
    // Inside ENUM_BODY: member area starts after `;`.
    body.children_with_tokens().any(|el| {
        el.into_token()
            .is_some_and(|t| t.kind() == SEMICOLON && t.text_range().end() <= offset)
    })
}

fn try_classify_class_body_member_from_path_type(
    path_ty: &SyntaxNode,
    offset: TextSize,
    replace_range: TextRange,
) -> Option<CompletionContext> {
    let field_decl = path_ty.parent()?;
    if field_decl.kind() != FIELD_DECL {
        return None;
    }
    let body_node = field_decl.parent()?;
    if !matches!(body_node.kind(), CLASS_BODY | ENUM_BODY) {
        return None;
    }
    if !is_in_class_or_enum_member_area(&body_node, offset) {
        return None;
    }
    // If cursor is after a dot inside PATH_TYPE (e.g. `java.util.List`), let QualifiedTypePath handle it.
    if path_type_segments_before_last_dot(path_ty, offset).is_some() {
        return None;
    }
    // Check if there is an actual variable declarator `NAME` already typed.
    let has_var_name = field_decl
        .children()
        .filter(|n| n.kind() == VARIABLE_DECLARATOR)
        .any(|vd| vd.children().any(|c| c.kind() == NAME));
    if has_var_name {
        return None;
    }

    let (already_has_override, stub_replace_range) =
        member_modifier_info(Some(&field_decl), replace_range);
    Some(CompletionContext::ClassBodyMember {
        body_node,
        already_has_override,
        already_has_body_block: false,
        stub_replace_range,
    })
}

fn try_classify_parameterless_ctor_override(
    ctor_decl: &SyntaxNode,
    anchor: &SyntaxNode,
    offset: TextSize,
    replace_range: TextRange,
) -> Option<CompletionContext> {
    let body_node = ctor_decl.parent()?;
    if !matches!(body_node.kind(), CLASS_BODY | ENUM_BODY) {
        return None;
    }
    // Must be parameterless (`CONSTRUCTOR_DECL` with NO `PARAM_LIST`).
    if ctor_decl.children().any(|c| c.kind() == PARAM_LIST) {
        return None;
    }
    // Cursor must be on `NAME` inside `CONSTRUCTOR_DECL`.
    let name_node = ctor_decl.children().find(|c| c.kind() == NAME)?;
    if anchor != &name_node && !name_node.text_range().contains_inclusive(offset) {
        return None;
    }
    let body_owner = body_node.parent()?;
    let is_anon_or_enum_const = matches!(body_owner.kind(), NEW_EXPR | ENUM_CONSTANT);
    let enclosing_simple_name = body_owner
        .children()
        .find(|c| c.kind() == NAME)
        .map(|n| n.text().to_string());
    let name_text = name_node.text().to_string();
    let name_differs = enclosing_simple_name
        .as_deref()
        .is_none_or(|enc| enc != name_text);
    if !is_anon_or_enum_const && !name_differs {
        return None;
    }

    let (already_has_override, stub_replace_range) =
        member_modifier_info(Some(ctor_decl), replace_range);
    let already_has_body_block = ctor_decl.children().any(|c| c.kind() == BLOCK);

    Some(CompletionContext::ClassBodyMember {
        body_node,
        already_has_override,
        already_has_body_block,
        stub_replace_range,
    })
}

fn member_modifier_info(
    member_node: Option<&SyntaxNode>,
    replace_range: TextRange,
) -> (bool, TextRange) {
    let Some(member) = member_node else {
        return (false, replace_range);
    };
    let Some(mod_list) = member.children().find(|n| n.kind() == MODIFIER_LIST) else {
        return (false, replace_range);
    };

    let mut has_override = false;
    let mut non_override_start: Option<TextSize> = None;

    for el in mod_list.children_with_tokens() {
        let is_trivia = el.as_token().is_some_and(|t| t.kind().is_trivia());
        if is_trivia {
            continue;
        }
        if let Some(node) = el.as_node()
            && node.kind() == ANNOTATION
            && let Some(path_node) = node.children().find(|n| n.kind() == PATH)
        {
            let p = path_text(&path_node);
            if p == "Override" || p == "java.lang.Override" {
                has_override = true;
                continue;
            }
        }
        if non_override_start.is_none() {
            non_override_start = Some(el.text_range().start());
        }
    }

    let start = non_override_start
        .map(|s| s.min(replace_range.start()))
        .unwrap_or_else(|| replace_range.start());
    (has_override, TextRange::new(start, replace_range.end()))
}

pub(crate) fn enclosing_type_kind_for_body(body_node: &SyntaxNode) -> Option<TypeKind> {
    let parent = body_node.parent()?;
    match parent.kind() {
        CLASS_DECL => Some(TypeKind::Class),
        INTERFACE_DECL => Some(TypeKind::Interface),
        ENUM_DECL => Some(TypeKind::Enum),
        RECORD_DECL => Some(TypeKind::Record),
        ANNOTATION_TYPE_DECL => Some(TypeKind::Annotation),
        _ => None,
    }
}
