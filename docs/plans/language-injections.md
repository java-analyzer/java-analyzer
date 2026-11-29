# Plan: Language Injections in Java Strings & Text Blocks

Status: Planned

Tracked per `AGENTS.md` Rule 5 and referenced from [Spec 0010](../specs/0010-code-completion.md). Captures future IntelliJ-style **language injection** support inside Java string literals (`"..."`) and text blocks (`"""..."""`) across editor clients and `java-analyzer`.

## Motivation

Modern Java codebases — especially since Java 15 text blocks (`"""..."""`) — routinely embed structured languages directly inside string literals: SQL/JPQL queries, regular expressions, JSON/YAML/XML payloads, HTML/CSS templates, GraphQL queries, and `printf`/`MessageFormat` patterns.

In Spec 0010, the completion Trivia/Literal Guard suppresses Java code completions inside `STRING_LITERAL` and `TEXT_BLOCK` tokens, which avoids noisy Java identifier suggestions inside strings while leaving a clean extension point for embedded language support.

---

## 1. Injection Detection Sources

Support three complementary ways of associating an embedded language ID with a `STRING_LITERAL` or `TEXT_BLOCK` (including constant string concatenations `"a" + "b"` where practical):

1. **Explicit `@Language` Annotations (`crates/hir`):**
   - `org.intellij.lang.annotations.Language` (and configurable custom `@Language` annotations) on local variables, fields, record components, method return types, and **method/constructor parameters** (so passing a string literal to `void execute(@Language("SQL") String sql)` automatically injects SQL at every call site, across both source and binary `.class` annotations).
   - Optional `prefix` / `suffix` annotation attributes (e.g. `@Language(value = "RegExp", prefix = "^", suffix = "$")`) so partial fragments parse cleanly.
2. **Leading Injection Comments (`crates/syntax`):**
   - Zero-dependency comment directives immediately preceding a string literal, text block, or variable declaration:
     - `// language=SQL`
     - `/* language=JSON */`
3. **Built-In JDK & Ecosystem Call-Site Rules (Configurable in `.java-analyzer.toml`):**
   - **RegExp:** `java.util.regex.Pattern.compile`, `Pattern.matches`, `String.matches`, `String.replaceAll`, `String.replaceFirst`, `String.split`.
   - **Format Strings:** `String.format`, `String.formatted`, `PrintStream.printf`, `Formatter.format`, `java.text.MessageFormat.format`.
   - **SQL / JPQL:** `java.sql.Connection.prepareStatement`, `Statement.execute*`, Spring `JdbcClient.sql` / `JdbcTemplate`, Jakarta Persistence / Spring Data `@Query` & `@NamedQuery`.

---

## 2. Shared Offset & Escape Mapping (`InjectedTextProjection`)

Any diagnostic, hover, completion, or formatting edit inside an injected Java string must map byte/UTF-16 offsets accurately between the **decoded logical text** and the **raw Java source range**:

- **Escape sequences (JLS §3.10.7):** Map `\n`, `\t`, `\"`, `\\`, `\s`, octal escapes, and `\uXXXX` escapes back to their multi-byte source spans so squiggles and edits never corrupt string escapes.
- **Text-block incidental whitespace (JLS §3.10.6):** Strip common leading indentation and trailing line whitespace the exact way `javac` / `String::stripIndent` does while recording per-line source column offsets, and re-indent multi-line edits when writing back into `"""..."""`.

---

## 3. Progressive Delivery Layers

### Layer 1 — Zero-Round-Trip Editor Syntax Highlighting (`editors/`)
- Ship Tree-sitter `injections.scm` queries for **Zed** (`editors/zed`), **Neovim** (`editors/nvim`), and **Helix** (`editors/helix`), plus embedded TextMate rules for **VS Code** (`editors/vscode`), matching `// language=<id>`, `@Language("<id>")`, `Pattern.compile(...)`, and `@Query(...)` on `"..."` and `"""..."""`.
- Delivers immediate syntax highlighting for SQL, JSON, RegExp, HTML, XML, YAML, and GraphQL with zero LSP latency.

### Layer 2 — Native Java-Aware Micro-Languages in `crates/ide`
- **RegExp validation & completion:** Syntax diagnostics on invalid character classes/groups/escapes, hover explanations, and character-class / backreference / named-group completions.
- **`printf` / `String.formatted` & `MessageFormat` inspections:** Validate format specifiers (`%s`, `%d`, `%.2f`, `{0,number}`) against the actual inferred `Ty` and count of call-site arguments in `hir`, with completions for valid conversion flags.

### Layer 3 — Embedded LSP Virtual Documents (`ide` + `editors/`)
- Expose an LSP request/notification (or standard client-side virtual document middleware in `editors/vscode` and multi-server bridges in Zed/Neovim) returning discovered `{ host_range, language_id, decoded_text, offset_map }` regions for a file.
- Allows editors to forward `textDocument/completion`, `hover`, `diagnostics`, and `formatting` inside injected SQL, JSON, HTML, or GraphQL blocks to the user's installed domain LSP server and map resulting `TextEdit`s back into escaped/indented Java text blocks.
