use std::fmt::Write as _;

use hir::BinaryTarget;

/// Extracts a type-level or member-level Javadoc description from a `javadoc`-generated HTML page
/// and converts common HTML tags and entities to clean Markdown.
#[must_use]
pub fn extract_javadoc_from_html(html: &str, target: &BinaryTarget) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let fragment = match target.member_name.as_deref() {
        Some(member_name) => extract_member_html_block(html, &lower, target, member_name)?,
        None => extract_type_html_block(html, &lower)?,
    };

    let md = html_fragment_to_markdown(fragment);
    if md.trim().is_empty() {
        None
    } else {
        Some(md)
    }
}

fn extract_type_html_block<'a>(html: &'a str, lower: &str) -> Option<&'a str> {
    // Modern javadoc (JDK 11+): <section class="class-description" id="class-description">
    if let Some(section_range) = find_element_by_tag_and_attr(
        lower,
        "section",
        &["class=\"class-description\"", "id=\"class-description\""],
        0,
    ) && let Some(block) = first_div_block_in_range(html, lower, section_range)
    {
        return Some(block);
    }

    // JDK 8-15 javadoc: <div class="description">
    if let Some(desc_range) =
        find_element_by_tag_and_attr(lower, "div", &["class=\"description\""], 0)
        && let Some(block) = first_div_block_in_range(html, lower, desc_range)
    {
        return Some(block);
    }

    None
}

fn extract_member_html_block<'a>(
    html: &'a str,
    lower: &str,
    target: &BinaryTarget,
    member_name: &str,
) -> Option<&'a str> {
    let simple_type_name = target
        .qualified_name
        .rsplit('.')
        .next()
        .unwrap_or(&target.qualified_name);
    let is_ctor_candidate = member_name == simple_type_name || member_name == "<init>";

    let mut candidate_names = vec![member_name.to_ascii_lowercase()];
    if is_ctor_candidate {
        let init_lower = "<init>".to_string();
        let lt_init = "&lt;init&gt;".to_string();
        let pct_init = "%3cinit%3e".to_string();
        let type_lower = simple_type_name.to_ascii_lowercase();
        for cand in [init_lower, lt_init, pct_init, type_lower] {
            if !candidate_names.contains(&cand) {
                candidate_names.push(cand);
            }
        }
    }

    // Modern javadoc: <section class="detail" id="...">
    let mut search_from = 0;
    while let Some(rel) = lower.get(search_from..)?.find("<section") {
        let open_start = search_from + rel;
        let Some(tag_end_rel) = lower.get(open_start..)?.find('>') else {
            break;
        };
        let open_tag = lower.get(open_start..open_start + tag_end_rel + 1)?;
        if open_tag.contains("class=\"detail\"")
            && let Some(id_val) = extract_attr_value(open_tag, "id")
            && candidate_names
                .iter()
                .any(|cand| matches_modern_member_id(id_val, cand))
            && let Some(close_end) = find_matching_close_tag(lower, "section", open_start)
        {
            let section_range = (open_start + tag_end_rel + 1, close_end);
            if let Some(block) = first_div_block_in_range(html, lower, section_range) {
                return Some(block);
            }
        }
        search_from = open_start + tag_end_rel + 1;
    }

    // Legacy JDK 8 javadoc: <a name="length--"> / <a id="length--">
    let mut anchor_pos = 0;
    while let Some(rel) = lower.get(anchor_pos..)?.find("<a ") {
        let open_start = anchor_pos + rel;
        let Some(tag_end_rel) = lower.get(open_start..)?.find('>') else {
            break;
        };
        let open_tag = lower.get(open_start..open_start + tag_end_rel + 1)?;
        let anchor_id =
            extract_attr_value(open_tag, "name").or_else(|| extract_attr_value(open_tag, "id"));
        if let Some(id_val) = anchor_id
            && candidate_names
                .iter()
                .any(|cand| matches_legacy_member_anchor(id_val, cand))
        {
            let after_anchor = open_start + tag_end_rel + 1;
            let bound = lower
                .get(after_anchor..)
                .and_then(|rest| rest.find("<a ").or_else(|| rest.find("</ul>")))
                .map_or(lower.len(), |off| after_anchor + off);
            if let Some(block) = first_div_block_in_range(html, lower, (after_anchor, bound)) {
                return Some(block);
            }
        }
        anchor_pos = open_start + tag_end_rel + 1;
    }

    None
}

fn matches_modern_member_id(id_val: &str, candidate: &str) -> bool {
    if id_val == candidate {
        return true;
    }
    id_val
        .strip_prefix(candidate)
        .is_some_and(|rest| rest.starts_with('('))
}

fn matches_legacy_member_anchor(anchor_val: &str, candidate: &str) -> bool {
    if anchor_val == candidate {
        return true;
    }
    anchor_val
        .strip_prefix(candidate)
        .is_some_and(|rest| rest.starts_with('-'))
}

fn extract_attr_value<'a>(open_tag: &'a str, attr: &str) -> Option<&'a str> {
    let pattern_dq = format!("{attr}=\"");
    if let Some(pos) = open_tag.find(&pattern_dq) {
        let val_start = pos + pattern_dq.len();
        let val_end = open_tag.get(val_start..)?.find('"')?;
        return open_tag.get(val_start..val_start + val_end);
    }
    let pattern_sq = format!("{attr}='");
    if let Some(pos) = open_tag.find(&pattern_sq) {
        let val_start = pos + pattern_sq.len();
        let val_end = open_tag.get(val_start..)?.find('\'')?;
        return open_tag.get(val_start..val_start + val_end);
    }
    None
}

fn find_element_by_tag_and_attr(
    lower: &str,
    tag_name: &str,
    attr_snippets: &[&str],
    start_from: usize,
) -> Option<(usize, usize)> {
    let needle = format!("<{tag_name}");
    let mut pos = start_from;
    while let Some(rel) = lower.get(pos..)?.find(&needle) {
        let open_start = pos + rel;
        let after_name = open_start + needle.len();
        let next_ch = lower.get(after_name..)?.chars().next()?;
        if !next_ch.is_whitespace() && next_ch != '>' {
            pos = after_name;
            continue;
        }
        let tag_end_rel = lower.get(open_start..)?.find('>')?;
        let open_tag = lower.get(open_start..open_start + tag_end_rel + 1)?;
        if attr_snippets.iter().any(|snip| open_tag.contains(snip)) {
            let content_start = open_start + tag_end_rel + 1;
            let content_end = find_matching_close_tag(lower, tag_name, open_start)?;
            return Some((content_start, content_end));
        }
        pos = open_start + tag_end_rel + 1;
    }
    None
}

fn first_div_block_in_range<'a>(
    html: &'a str,
    lower: &str,
    range: (usize, usize),
) -> Option<&'a str> {
    let (range_start, range_end) = range;
    let scoped_lower = lower.get(..range_end)?;
    let (block_start, block_end) =
        find_element_by_tag_and_attr(scoped_lower, "div", &["class=\"block\""], range_start)?;
    if block_end <= range_end {
        html.get(block_start..block_end)
    } else {
        None
    }
}

/// Finds the start byte offset of the matching `</tag_name>` for the `<tag_name ...>` opening at
/// `open_start`.
fn find_matching_close_tag(lower: &str, tag_name: &str, open_start: usize) -> Option<usize> {
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");

    let first_gt = lower.get(open_start..)?.find('>')?;
    let mut pos = open_start + first_gt + 1;
    let mut depth = 1usize;

    while let Some(rest) = lower.get(pos..) {
        let next_open = rest.find(&open_prefix).map(|i| pos + i);
        let next_close = rest.find(&close_tag).map(|i| pos + i);

        match (next_open, next_close) {
            (_, None) => return None,
            (Some(o), Some(c)) if o < c => {
                let after = o + open_prefix.len();
                let is_tag_boundary = lower
                    .get(after..)
                    .and_then(|s| s.chars().next())
                    .is_some_and(|ch| ch.is_whitespace() || ch == '>');
                if is_tag_boundary {
                    depth += 1;
                }
                pos = after;
            }
            (_, Some(c)) => {
                depth -= 1;
                if depth == 0 {
                    return Some(c);
                }
                pos = c + close_tag.len();
            }
        }
    }

    None
}

pub(super) fn html_fragment_to_markdown(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pos = 0usize;
    let mut in_pre = false;
    let mut pre_body_start: Option<usize> = None;
    let mut in_code = false;
    let mut in_backticks = false;
    let mut list_stack: Vec<Option<usize>> = Vec::new();
    let mut link_href_stack: Vec<Option<String>> = Vec::new();
    let mut link_text_start: Option<usize> = None;

    while let Some(rest) = html.get(pos..) {
        if !in_backticks
            && !in_pre
            && rest.starts_with('`')
        {
            in_backticks = true;
            out.push('`');
            pos += 1;
            continue;
        }
        if in_backticks && rest.starts_with('`') {
            in_backticks = false;
            out.push('`');
            pos += 1;
            continue;
        }

        if !in_backticks
            && rest.starts_with('<')
            && let Some(tag_end_rel) = rest.find('>')
        {
            let raw_tag = rest.get(1..tag_end_rel).unwrap_or("");
            let tag_trim = raw_tag.trim();
            let tag_lower = tag_trim.to_ascii_lowercase();
            let is_closing = tag_lower.starts_with('/');
            let name = tag_lower
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("");

            if is_html_tag_name(name) {
                match (is_closing, name) {
                    (false, "p") | (true, "p") | (false, "blockquote") | (true, "blockquote") => {
                        push_paragraph_break(&mut out);
                    }
                    (false, "br") if !out.ends_with('\n') && !out.is_empty() => {
                        out.push('\n');
                    }
                    (false, "pre") => {
                        in_pre = true;
                        push_paragraph_break(&mut out);
                        out.push_str("```\n");
                        pos += tag_end_rel + 1;
                        if let Some(after_pre) = html.get(pos..) {
                            if after_pre.starts_with("\r\n") {
                                pos += 2;
                            } else if after_pre.starts_with('\n') {
                                pos += 1;
                            }
                        }
                        pre_body_start = Some(out.len());
                        continue;
                    }
                    (true, "pre") => {
                        in_pre = false;
                        if let Some(start) = pre_body_start.take()
                            && let Some(body) = out.get(start..)
                        {
                            let trimmed_len = body.trim_end().len();
                            out.truncate(start + trimmed_len);
                        }
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("```");
                        push_paragraph_break(&mut out);
                    }
                    (false, "code") | (false, "tt") if !in_pre && !in_code => {
                        in_code = true;
                        out.push('`');
                    }
                    (true, "code") | (true, "tt") if !in_pre && in_code => {
                        in_code = false;
                        out.push('`');
                    }
                    (false, "b") | (false, "strong") | (true, "b") | (true, "strong")
                        if !in_pre && !in_code =>
                    {
                        out.push_str("**");
                    }
                    (false, "i") | (false, "em") | (true, "i") | (true, "em")
                        if !in_pre && !in_code =>
                    {
                        out.push('*');
                    }
                    (false, "ul") => {
                        list_stack.push(None);
                        push_paragraph_break(&mut out);
                    }
                    (false, "ol") => {
                        list_stack.push(Some(1));
                        push_paragraph_break(&mut out);
                    }
                    (true, "ul") | (true, "ol") => {
                        list_stack.pop();
                        push_paragraph_break(&mut out);
                    }
                    (false, "li") => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        let indent = "  ".repeat(list_stack.len().saturating_sub(1));
                        out.push_str(&indent);
                        match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let _ = write!(out, "{n}. ");
                                *n += 1;
                            }
                            _ => out.push_str("- "),
                        }
                    }
                    (true, "li") if !out.ends_with('\n') => {
                        out.push('\n');
                    }
                    (false, "a") => {
                        let href = extract_attr_value(raw_tag, "href")
                            .map(str::trim)
                            .filter(|h| !h.is_empty() && !h.starts_with('#'))
                            .map(str::to_string);
                        if href.is_some() && !in_pre && !in_code {
                            link_text_start = Some(out.len());
                            out.push('[');
                        }
                        link_href_stack.push(href);
                    }
                    (true, "a") => {
                        if let Some(Some(href)) = link_href_stack.pop()
                            && !in_pre
                        {
                            let has_label =
                                link_text_start.is_some_and(|start| out.len() > start + 1);
                            if has_label {
                                let _ = write!(out, "]({href})");
                            } else if let Some(start) = link_text_start {
                                out.truncate(start);
                            }
                        }
                        link_text_start = None;
                    }
                    _ => {}
                }
                pos += tag_end_rel + 1;
                continue;
            }
        }

        if rest.starts_with('&')
            && let Some((decoded, len)) = decode_html_entity(rest)
        {
            out.push_str(&decoded);
            pos += len;
            continue;
        }

        if let Some(ch) = rest.chars().next() {
            if in_pre || in_backticks {
                out.push(ch);
            } else if ch == '\r' {
                // Skip carriage returns outside `<pre>`.
            } else if ch.is_whitespace() {
                if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                    out.push(' ');
                }
            } else {
                out.push(ch);
            }
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    normalize_markdown_paragraphs(&out)
}

fn is_html_tag_name(name: &str) -> bool {
    matches!(
        name,
        "p" | "br"
            | "pre"
            | "code"
            | "tt"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "ul"
            | "ol"
            | "li"
            | "a"
            | "div"
            | "span"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "table"
            | "thead"
            | "tbody"
            | "tr"
            | "th"
            | "td"
            | "sub"
            | "sup"
            | "hr"
    )
}

fn push_paragraph_break(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        return;
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn normalize_markdown_paragraphs(s: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut in_fence = false;

    for raw in s.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            lines.push(trimmed);
            continue;
        }
        if in_fence {
            lines.push(raw.trim_end());
        } else {
            lines.push(raw.trim());
        }
    }

    // Collapse multiple consecutive blank lines to a single blank line.
    let mut collapsed = String::with_capacity(s.len());
    let mut blank_run = 0usize;
    for line in lines {
        if line.is_empty() {
            blank_run += 1;
            if blank_run == 1 && !collapsed.is_empty() {
                collapsed.push('\n');
            }
        } else {
            blank_run = 0;
            if !collapsed.is_empty() {
                collapsed.push('\n');
            }
            collapsed.push_str(line);
        }
    }

    collapsed.trim().to_string()
}

fn decode_html_entity(s: &str) -> Option<(String, usize)> {
    let semi = s.find(';')?;
    if semi == 0 || semi > 12 {
        return None;
    }
    let entity = s.get(1..semi)?;
    let decoded = match entity {
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "amp" => "&".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        "nbsp" => " ".to_string(),
        _ if entity.starts_with('#') => {
            let code_str = entity.get(1..)?;
            let code = if let Some(hex) = code_str
                .strip_prefix('x')
                .or_else(|| code_str.strip_prefix('X'))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                code_str.parse::<u32>().ok()?
            };
            let ch = char::from_u32(code)?;
            ch.to_string()
        }
        _ => return None,
    };
    Some((decoded, semi + 1))
}
