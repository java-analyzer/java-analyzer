use hir::{BinaryTarget, SmolStr};
use syntax::{
    SyntaxNode, TextRange,
    ext::name_child,
    syntax_kind::SyntaxKind::{self, *},
};

use super::html_doc::html_fragment_to_markdown;

/// Locates the `NAME` [`TextRange`] of `target` (type or member) inside `source` using
/// `syntax::parse`.
///
/// Walks nested type declarations matching `target`'s type chain, then matches
/// `target.member_name` (fields, methods, constructors, enum constants, record components),
/// falling back to the enclosing target type's `NAME` range when the member is not found.
#[must_use]
pub fn locate_binary_symbol_in_source(source: &str, target: &BinaryTarget) -> Option<TextRange> {
    let root = syntax::parse(source).syntax_node();
    let type_node = find_target_type_node(&root, target)?;
    let type_name_range = name_child(&type_node).map(|n| n.text_range());

    let Some(member_name) = target.member_name.as_deref() else {
        return type_name_range;
    };

    if let Some((_, named_node)) = find_member_in_type(&type_node, member_name) {
        return name_child(&named_node)
            .map(|n| n.text_range())
            .or(type_name_range);
    }

    type_name_range
}

/// Extracts and formats the leading `/** ... */` Javadoc comment on `target` from `source` into
/// clean Markdown.
#[must_use]
pub fn extract_javadoc_from_source(source: &str, target: &BinaryTarget) -> Option<String> {
    let root = syntax::parse(source).syntax_node();
    let type_node = find_target_type_node(&root, target)?;

    let doc_owner = match target.member_name.as_deref() {
        Some(member_name) => find_member_in_type(&type_node, member_name)?.0,
        None => type_node,
    };

    let raw_comment = find_leading_doc_comment(&doc_owner)?;
    format_source_javadoc(&raw_comment)
}

fn is_type_decl_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        CLASS_DECL | INTERFACE_DECL | ENUM_DECL | RECORD_DECL | ANNOTATION_TYPE_DECL
    )
}

fn node_name_matches(node: &SyntaxNode, expected: &str) -> bool {
    name_child(node).is_some_and(|n| ident_text(&n) == expected)
}

fn ident_text(name_node: &SyntaxNode) -> SmolStr {
    if let Some(tok) = name_node
        .children_with_tokens()
        .filter_map(|el| el.into_token())
        .find(|t| !t.kind().is_trivia())
    {
        return SmolStr::new(tok.text());
    }
    SmolStr::new(name_node.text().to_string())
}

fn target_type_chain(target: &BinaryTarget) -> Vec<&str> {
    let simple_part = target
        .internal_name
        .rsplit('/')
        .next()
        .unwrap_or(&target.internal_name);
    let chain: Vec<&str> = simple_part.split('$').filter(|s| !s.is_empty()).collect();
    if !chain.is_empty() {
        return chain;
    }
    target
        .qualified_name
        .rsplit('.')
        .next()
        .filter(|s| !s.is_empty())
        .into_iter()
        .collect()
}

fn find_target_type_node(root: &SyntaxNode, target: &BinaryTarget) -> Option<SyntaxNode> {
    let chain = target_type_chain(target);
    if let Some(found) = walk_type_chain(root, &chain) {
        return Some(found);
    }

    // Fallback for top-level types whose Java identifier contains literal `$`.
    let raw_simple = target
        .internal_name
        .rsplit('/')
        .next()
        .unwrap_or(&target.internal_name);
    if !raw_simple.is_empty() && chain.len() > 1 {
        return walk_type_chain(root, &[raw_simple]);
    }

    None
}

fn walk_type_chain(root: &SyntaxNode, chain: &[&str]) -> Option<SyntaxNode> {
    let (&first, rest) = chain.split_first()?;
    let mut current = root
        .children()
        .find(|n| is_type_decl_kind(n.kind()) && node_name_matches(n, first))?;

    for &segment in rest {
        current = current
            .children()
            .filter(|n| matches!(n.kind(), CLASS_BODY | ENUM_BODY))
            .flat_map(|body| body.children())
            .find(|n| is_type_decl_kind(n.kind()) && node_name_matches(n, segment))?;
    }

    Some(current)
}

/// Returns `(doc_owner_node, named_node)` for the first matching member inside `type_node`.
fn find_member_in_type(
    type_node: &SyntaxNode,
    member_name: &str,
) -> Option<(SyntaxNode, SyntaxNode)> {
    for child in type_node.children() {
        match child.kind() {
            RECORD_COMPONENT_LIST => {
                for comp in child.children().filter(|n| n.kind() == RECORD_COMPONENT) {
                    if node_name_matches(&comp, member_name) {
                        return Some((comp.clone(), comp));
                    }
                }
            }
            CLASS_BODY | ENUM_BODY => {
                for member in child.children() {
                    match member.kind() {
                        ENUM_CONSTANT | METHOD_DECL if node_name_matches(&member, member_name) => {
                            return Some((member.clone(), member));
                        }
                        CONSTRUCTOR_DECL
                            if node_name_matches(&member, member_name)
                                || member_name == "<init>" =>
                        {
                            return Some((member.clone(), member));
                        }
                        FIELD_DECL => {
                            for decl in member
                                .children()
                                .filter(|n| n.kind() == VARIABLE_DECLARATOR)
                            {
                                if node_name_matches(&decl, member_name) {
                                    return Some((member, decl));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn find_leading_doc_comment(node: &SyntaxNode) -> Option<String> {
    let mut cursor = node.prev_sibling_or_token();
    while let Some(el) = cursor {
        let Some(token) = el.as_token() else {
            break;
        };
        match token.kind() {
            WHITESPACE => {
                cursor = el.prev_sibling_or_token();
            }
            BLOCK_COMMENT => {
                let text = token.text();
                if text.starts_with("/**") && text.ends_with("*/") && text.len() > 4 {
                    return Some(text.to_string());
                }
                break;
            }
            _ => break,
        }
    }
    None
}

pub(crate) fn format_source_javadoc(raw_comment: &str) -> Option<String> {
    let inner = raw_comment.strip_prefix("/**")?.strip_suffix("*/")?;

    let mut lines = Vec::new();
    for raw_line in inner.lines() {
        let trimmed_start = raw_line.trim_start();
        let without_star = if let Some(rest) = trimmed_start.strip_prefix('*') {
            rest.strip_prefix(' ').unwrap_or(rest)
        } else {
            trimmed_start
        };
        lines.push(without_star.trim_end());
    }

    let mut body_lines: Vec<String> = Vec::new();
    let mut block_tags: Vec<(String, String)> = Vec::new();

    for line in lines {
        let trimmed = line.trim();
        if let Some((tag, rest)) = split_block_tag(trimmed) {
            block_tags.push((tag.to_string(), rest.to_string()));
        } else if let Some((_, last_body)) = block_tags.last_mut() {
            if trimmed.is_empty() {
                if !last_body.ends_with('\n') {
                    last_body.push('\n');
                }
            } else {
                if !last_body.is_empty() && !last_body.ends_with([' ', '\n']) {
                    last_body.push(' ');
                }
                last_body.push_str(trimmed);
            }
        } else {
            body_lines.push(line.to_string());
        }
    }

    let body_raw = body_lines.join("\n");
    let body_expanded = expand_javadoc_inline_tags(&body_raw);
    let body_md = html_fragment_to_markdown(&body_expanded);

    let mut sections = Vec::new();
    if !body_md.is_empty() {
        sections.push(body_md);
    }

    let mut tag_lines = Vec::new();
    for (tag, content) in block_tags {
        let expanded = expand_javadoc_inline_tags(&content);
        let formatted = format_block_tag(&tag, &expanded);
        if !formatted.is_empty() {
            tag_lines.push(formatted);
        }
    }
    if !tag_lines.is_empty() {
        sections.push(tag_lines.join("\n"));
    }

    let result = sections.join("\n\n");
    if result.trim().is_empty() {
        None
    } else {
        Some(result)
    }
}

fn split_block_tag(line: &str) -> Option<(&str, &str)> {
    if !line.starts_with('@') {
        return None;
    }
    let end = line
        .char_indices()
        .skip(1)
        .find(|&(_, c)| c.is_whitespace())
        .map_or(line.len(), |(idx, _)| idx);
    let tag = line.get(..end)?;
    if tag.len() <= 1 {
        return None;
    }
    let rest = line.get(end..)?.trim_start();
    Some((tag, rest))
}

fn format_block_tag(tag: &str, content: &str) -> String {
    let md = html_fragment_to_markdown(content);
    let single_line = collapse_whitespace_preserving_code(&md);
    match tag {
        "@param" => {
            if let Some((param, desc)) = split_first_word(&single_line) {
                if desc.is_empty() {
                    format!("- **@param** `{param}`")
                } else {
                    format!("- **@param** `{param}` — {desc}")
                }
            } else {
                String::new()
            }
        }
        "@throws" | "@exception" => {
            if let Some((exc, desc)) = split_first_word(&single_line) {
                if desc.is_empty() {
                    format!("- **{tag}** `{exc}`")
                } else {
                    format!("- **{tag}** `{exc}` — {desc}")
                }
            } else {
                String::new()
            }
        }
        "@return" => {
            if single_line.is_empty() {
                String::new()
            } else {
                format!("- **@return** {single_line}")
            }
        }
        _ => {
            if single_line.is_empty() {
                format!("- **{tag}**")
            } else {
                format!("- **{tag}** {single_line}")
            }
        }
    }
}

fn split_first_word(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed
        .char_indices()
        .find(|&(_, c)| c.is_whitespace())
        .map_or(trimmed.len(), |(idx, _)| idx);
    let first = trimmed.get(..end)?;
    let rest = trimmed.get(end..)?.trim_start();
    Some((first, rest))
}

fn collapse_whitespace_preserving_code(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_backticks = false;
    let mut prev_space = false;

    for ch in s.chars() {
        if ch == '`' {
            in_backticks = !in_backticks;
            out.push(ch);
            prev_space = false;
        } else if !in_backticks && ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }

    out.trim().to_string()
}

fn expand_javadoc_inline_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;

    while let Some(rest) = input.get(pos..) {
        let Some(rel_start) = rest.find("{@") else {
            out.push_str(rest);
            break;
        };
        if let Some(before) = rest.get(..rel_start) {
            out.push_str(before);
        }
        let tag_start = pos + rel_start;
        let Some(tag_slice) = input.get(tag_start..) else {
            break;
        };
        if let Some((tag_name, body, consumed)) = parse_inline_tag(tag_slice) {
            match tag_name {
                "code" | "value" => {
                    let trimmed = body.trim();
                    if !trimmed.is_empty() {
                        out.push('`');
                        out.push_str(trimmed);
                        out.push('`');
                    }
                }
                "literal" => {
                    out.push_str(body.trim());
                }
                "link" | "linkplain" => {
                    let rendered = format_javadoc_link(body, tag_name == "link");
                    out.push_str(&rendered);
                }
                _ => {
                    let trimmed = body.trim();
                    if !trimmed.is_empty() {
                        out.push_str(trimmed);
                    }
                }
            }
            pos = tag_start + consumed;
        } else {
            out.push_str("{@");
            pos = tag_start + 2;
        }
    }

    out
}

/// Parses `{@tag body}` starting at `s[0..2] == "{@"`, tracking balanced braces.
fn parse_inline_tag(s: &str) -> Option<(&str, &str, usize)> {
    let after_prefix = s.strip_prefix("{@")?;
    let mut name_end = after_prefix.len();
    for (idx, ch) in after_prefix.char_indices() {
        if ch.is_whitespace() || ch == '}' {
            name_end = idx;
            break;
        }
    }
    let tag_name = after_prefix.get(..name_end)?;
    if tag_name.is_empty() {
        return None;
    }

    let mut depth = 1usize;
    let mut body_start = 2 + name_end;
    if let Some(next_ch) = s.get(body_start..).and_then(|r| r.chars().next())
        && next_ch.is_whitespace()
    {
        body_start += next_ch.len_utf8();
    }

    let mut end_brace = None;
    for (rel_idx, ch) in s.get(2 + name_end..)?.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end_brace = Some(2 + name_end + rel_idx);
                    break;
                }
            }
            _ => {}
        }
    }

    let close_idx = end_brace?;
    let body = if body_start <= close_idx {
        s.get(body_start..close_idx).unwrap_or("")
    } else {
        ""
    };
    Some((tag_name, body, close_idx + 1))
}

fn format_javadoc_link(body: &str, as_code: bool) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Split target reference from optional label, keeping parameter lists like `foo(int, String)`
    // intact before checking for a trailing label.
    let (target_ref, label) = split_link_ref_and_label(trimmed);
    let display = if !label.is_empty() {
        label.to_string()
    } else if let Some(member) = target_ref.strip_prefix('#') {
        member.to_string()
    } else {
        target_ref.replace('#', ".")
    };

    if as_code {
        format!("`{display}`")
    } else {
        display
    }
}

fn split_link_ref_and_label(s: &str) -> (&str, &str) {
    let mut paren_depth = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            c if c.is_whitespace() && paren_depth == 0 => {
                let target = s.get(..idx).unwrap_or(s);
                let label = s.get(idx..).map_or("", str::trim);
                return (target, label);
            }
            _ => {}
        }
    }
    (s, "")
}
