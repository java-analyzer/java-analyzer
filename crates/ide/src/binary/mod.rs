//! Pure, IO-free binary symbol stub synthesis, source location, and Javadoc formatting.
//! See `docs/specs/0006-jdk-and-jar-classpath-indexing.md`.

mod html_doc;
mod source_doc;
mod stub;
#[cfg(test)]
mod tests;

pub use self::html_doc::extract_javadoc_from_html;
pub use self::source_doc::{extract_javadoc_from_source, locate_binary_symbol_in_source};
pub(crate) use self::source_doc::{find_leading_doc_comment, format_source_javadoc};
pub use self::stub::synthesize_binary_stub;

/// Inserts Markdown `javadoc` cleanly between the fenced Java signature and the trailing
/// `*from ...*` origin line (if present).
#[must_use]
pub fn append_javadoc_to_hover(content: &str, javadoc: &str) -> String {
    let doc = javadoc.trim();
    if doc.is_empty() {
        return content.to_string();
    }

    let trimmed = content.trim_end();
    if let Some((prefix, last_line)) = trimmed.rsplit_once('\n')
        && last_line.starts_with("*from ")
        && last_line.ends_with('*')
    {
        return format!("{}\n\n{doc}\n\n{last_line}", prefix.trim_end());
    }

    format!("{trimmed}\n\n{doc}")
}
