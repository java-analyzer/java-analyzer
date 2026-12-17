use hir::{FileId, LexErrorKind, SourceDatabase, SyntaxError, SyntaxErrorKind, WorkspaceLayout};
use syntax::{TextRange, TextSize, syntax_kind::SyntaxKind::*};

use crate::TextEdit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedInformation {
    pub file_id: FileId,
    pub range: TextRange,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub range: TextRange,
    pub severity: Severity,
    pub message: String,
    pub related: Vec<RelatedInformation>,
    pub help: Option<String>,
}

/// Classifies a lexical error kind into `(code, message, help)`.
pub fn classify_lex_error(kind: LexErrorKind) -> (&'static str, &'static str, Option<&'static str>) {
    match kind {
        LexErrorKind::UnterminatedBlockComment => (
            "syntax/unclosed-comment",
            "unclosed comment",
            Some("close the block comment with `*/`"),
        ),
        LexErrorKind::UnterminatedStringLiteral => (
            "syntax/unclosed-literal",
            "unclosed string literal",
            Some("add a closing `\"` before the end of the line"),
        ),
        LexErrorKind::UnterminatedCharacterLiteral => (
            "syntax/unclosed-literal",
            "unclosed character literal",
            Some("add a closing `'` on the same line"),
        ),
        LexErrorKind::UnterminatedTextBlock => (
            "syntax/unclosed-literal",
            "unclosed text block",
            Some("add a closing `\"\"\"` delimiter"),
        ),
        LexErrorKind::MissingTextBlockLineTerminator => (
            "syntax/unclosed-literal",
            "illegal text block open delimiter, missing line terminator",
            Some("start text block content on a new line after `\"\"\"`"),
        ),
        LexErrorKind::InvalidEscapeSequence => (
            "syntax/parse-error",
            "illegal escape character",
            Some("use a valid escape sequence (`\\n`, `\\t`, `\\\"`, `\\\\`, or `\\uXXXX`)"),
        ),
        LexErrorKind::MissingBinaryDigits => (
            "syntax/parse-error",
            "binary numbers must contain at least one binary digit",
            Some("add at least one binary digit (`0` or `1`) after `0b`"),
        ),
        LexErrorKind::MissingHexDigits => (
            "syntax/parse-error",
            "hexadecimal numbers must contain at least one hexadecimal digit",
            Some("add at least one hexadecimal digit (`0`-`9`, `a`-`f`) after `0x`"),
        ),
        LexErrorKind::UnexpectedCharacter => (
            "syntax/illegal-start",
            "unexpected character",
            None,
        ),
    }
}

/// Classifies a [`SyntaxError`] into `(code, message, help)`.
pub fn classify_syntax_error(error: &SyntaxError) -> (&'static str, String, Option<String>) {
    match &error.kind {
        SyntaxErrorKind::Lex(kind) => {
            let (code, message, help) = classify_lex_error(*kind);
            (code, message.to_string(), help.map(str::to_string))
        }
        SyntaxErrorKind::Parse(msg) => classify_parse_error(msg),
    }
}

/// Classifies a raw parser/language-level message into `(code, message, help)`.
///
/// Primary messages use familiar `javac`-like phrasing without internal `SyntaxKind` names
/// or trailing periods on single-sentence messages.
pub fn classify_parse_error(raw_message: &str) -> (&'static str, String, Option<String>) {
    let trimmed = raw_message.trim();

    if let Some(prefix) = trimmed.strip_suffix("; enable preview") {
        let msg = prefix.replace(" in java ", " in Java ");
        return (
            "syntax/preview-required",
            msg,
            Some("pass `--enable-preview` to enable preview language features".to_string()),
        );
    }

    if trimmed.contains("with preview enabled") {
        return (
            "syntax/preview-required",
            trimmed.to_string(),
            Some("upgrade the project language level and pass `--enable-preview`".to_string()),
        );
    }

    if trimmed.contains("require language level") {
        let help = trimmed
            .rsplit_once(' ')
            .and_then(|(_, ver)| ver.parse::<u16>().ok())
            .map_or_else(
                || "upgrade the project language level".to_string(),
                |ver| format!("set the project language level to Java {ver} or newer"),
            );
        return ("syntax/feature-not-supported", trimmed.to_string(), Some(help));
    }

    if trimmed.contains("were removed in language level") {
        return (
            "syntax/feature-not-supported",
            trimmed.to_string(),
            Some("replace the removed language feature".to_string()),
        );
    }

    if trimmed.contains("are not available at language level") {
        return (
            "syntax/feature-not-supported",
            trimmed.to_string(),
            Some("adjust the project language level or replace the unsupported construct".to_string()),
        );
    }

    match trimmed {
        "expected an expression" => (
            "syntax/illegal-start",
            "illegal start of expression".to_string(),
            Some("provide a valid expression here".to_string()),
        ),
        "expected a type" => (
            "syntax/illegal-start",
            "illegal start of type".to_string(),
            Some("provide a valid type here".to_string()),
        ),
        "expected a statement" => (
            "syntax/illegal-start",
            "illegal start of statement".to_string(),
            Some("provide a valid statement or block here".to_string()),
        ),
        "unmatched '}'" => (
            "syntax/illegal-start",
            "unmatched '}'".to_string(),
            Some("remove the extra `}` or add a matching `{`".to_string()),
        ),
        "unexpected token" => ("syntax/illegal-start", trimmed.to_string(), None),
        _ if trimmed.starts_with("unexpected '") => (
            "syntax/illegal-start",
            trimmed.to_string(),
            Some("remove or move this unexpected token".to_string()),
        ),
        "expected ';'" => (
            "syntax/expected-token",
            "';' expected".to_string(),
            Some("add a semicolon at the end of the statement".to_string()),
        ),
        "expected ')'" => (
            "syntax/expected-token",
            "')' expected".to_string(),
            Some("add a closing `)` to match the opening `(`".to_string()),
        ),
        "expected '('" => (
            "syntax/expected-token",
            "'(' expected".to_string(),
            Some("add an opening `(`".to_string()),
        ),
        "expected '}'" => (
            "syntax/expected-token",
            "'}' expected".to_string(),
            Some("add a closing `}` to close the block or declaration".to_string()),
        ),
        "expected '{'" => (
            "syntax/expected-token",
            "'{' expected".to_string(),
            Some("add an opening `{`".to_string()),
        ),
        "expected ']'" => (
            "syntax/expected-token",
            "']' expected".to_string(),
            Some("add a closing `]` to match the opening `[`".to_string()),
        ),
        "expected '>'" => (
            "syntax/expected-token",
            "'>' expected".to_string(),
            Some("add a closing `>` for the type argument list".to_string()),
        ),
        "expected a name" => ("syntax/expected-token", "identifier expected".to_string(), None),
        "expected an annotation name" => (
            "syntax/expected-token",
            "annotation type expected".to_string(),
            None,
        ),
        "expected a parameter" => (
            "syntax/expected-token",
            "parameter declaration expected".to_string(),
            None,
        ),
        "expected a class, interface, enum or record declaration" => (
            "syntax/expected-token",
            "class, interface, enum, or record expected".to_string(),
            None,
        ),
        "expected a member declaration" => (
            "syntax/expected-token",
            "member declaration expected".to_string(),
            None,
        ),
        "expected a module directive" => (
            "syntax/expected-token",
            "module directive expected".to_string(),
            None,
        ),
        _ => {
            if let Some(rest) = trimmed.strip_prefix("expected ")
                && rest.starts_with('\'')
            {
                return ("syntax/expected-token", format!("{rest} expected"), None);
            }
            let sanitized = trimmed.strip_suffix('.').unwrap_or(trimmed).trim();
            let msg = if sanitized.is_empty() {
                "syntax error".to_string()
            } else {
                sanitized.to_string()
            };
            ("syntax/parse-error", msg, None)
        }
    }
}

/// Diagnostics for a file: lexical/syntax errors plus optional package-vs-layout mismatch errors.
pub fn diagnostics_with_layout(
    db: &dyn SourceDatabase,
    file_id: FileId,
    layout: Option<(&WorkspaceLayout, &str)>,
) -> Vec<Diagnostic> {
    let mut diags: Vec<Diagnostic> = db
        .syntax_errors(file_id)
        .iter()
        .map(|error| {
            let (code, message, help) = classify_syntax_error(error);
            Diagnostic {
                code,
                range: error.range,
                severity: Severity::Error,
                message,
                related: Vec::new(),
                help,
            }
        })
        .collect();

    if let Some((layout, rel_path)) = layout {
        let syntax_tree = db.syntax_tree(file_id);
        if let Some(pkg_diag) = layout.check_file_package(file_id, rel_path, &syntax_tree) {
            let help = if pkg_diag.expected.is_empty() {
                "remove the `package` declaration or move the file into a matching directory"
                    .to_string()
            } else {
                format!(
                    "change the package declaration to `package {};` or move the file",
                    pkg_diag.expected
                )
            };
            diags.push(Diagnostic {
                code: "workspace/package-mismatch",
                range: pkg_diag.range,
                severity: Severity::Error,
                message: pkg_diag.message(),
                related: Vec::new(),
                help: Some(help),
            });
        }
    }

    diags
}

/// Diagnostics for a file: currently its lexical and syntax errors, ordered by position.
pub fn diagnostics(db: &dyn SourceDatabase, file_id: FileId) -> Vec<Diagnostic> {
    diagnostics_with_layout(db, file_id, None)
}

/// A quick-fix edit resolving a `workspace/package-mismatch` diagnostic in a Java source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFix {
    pub title: String,
    pub expected_package: String,
    pub diagnostic_range: TextRange,
    pub edit: TextEdit,
}

fn removal_range_for_package_decl(text: &str, decl_range: TextRange) -> TextRange {
    let start = usize::from(decl_range.start());
    let mut end = usize::from(decl_range.end());
    let rest = text.get(end..).unwrap_or("");
    let mut consumed = 0usize;
    for b in rest.bytes() {
        if b == b' ' || b == b'\t' {
            consumed += 1;
        } else {
            break;
        }
    }
    let after_ws = rest.get(consumed..).unwrap_or("");
    let at_line_start = start == 0 || text.get(..start).is_some_and(|p| p.ends_with('\n'));
    if at_line_start {
        let nl = if after_ws.starts_with("\r\n") {
            2
        } else if after_ws.starts_with('\n') {
            1
        } else {
            0
        };
        if nl > 0 {
            consumed += nl;
            let after_nl = rest.get(consumed..).unwrap_or("");
            if after_nl.starts_with("\r\n") {
                consumed += 2;
            } else if after_nl.starts_with('\n') {
                consumed += 1;
            }
        }
    }
    end += consumed;
    TextRange::new(decl_range.start(), TextSize::from(end as u32))
}

/// Computes a quick-fix [`PackageFix`] for `file_id` when its `package` declaration disagrees with
/// `layout` at `rel_path`.
pub fn package_mismatch_fix(
    db: &dyn SourceDatabase,
    file_id: FileId,
    layout: &WorkspaceLayout,
    rel_path: &str,
) -> Option<PackageFix> {
    let syntax_tree = db.syntax_tree(file_id);
    let mismatch = layout.check_file_package(file_id, rel_path, &syntax_tree)?;
    let text = db.file_text(file_id);

    let edit = if mismatch.expected.is_empty() {
        let pkg_decl = syntax_tree.children().find(|n| n.kind() == PACKAGE_DECL)?;
        TextEdit {
            range: removal_range_for_package_decl(&text, pkg_decl.text_range()),
            new_text: String::new(),
        }
    } else if mismatch.declared.is_some() {
        TextEdit {
            range: mismatch.range,
            new_text: mismatch.expected.clone(),
        }
    } else if let Some(shebang) = syntax_tree.first_token().filter(|t| t.kind() == SHEBANG) {
        TextEdit {
            range: TextRange::empty(shebang.text_range().end()),
            new_text: format!("\npackage {};", mismatch.expected),
        }
    } else {
        let new_text = if text.is_empty() || text.starts_with('\n') || text.starts_with("\r\n") {
            format!("package {};\n", mismatch.expected)
        } else {
            format!("package {};\n\n", mismatch.expected)
        };
        TextEdit {
            range: TextRange::empty(0.into()),
            new_text,
        }
    };

    let title = if mismatch.expected.is_empty() {
        "Remove `package` declaration".to_string()
    } else if mismatch.declared.is_some() {
        format!("Change package to `{}`", mismatch.expected)
    } else {
        format!("Add `package {};`", mismatch.expected)
    };

    Some(PackageFix {
        title,
        expected_package: mismatch.expected,
        diagnostic_range: mismatch.range,
        edit,
    })
}
