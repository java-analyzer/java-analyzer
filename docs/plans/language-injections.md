# Plan: Language Injections in Java Strings & Text Blocks

Status: Planned

Tracked per `AGENTS.md` Rule 5 and referenced from [Spec 0010](../specs/0010-code-completion.md). Captures future IntelliJ-style **language injection** support inside Java string literals (`"..."`) and text blocks (`"""..."""`) across editor clients and `java-analyzer`.

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **Core Foundation (§1 + §2 `InjectedTextProjection`)** | `M` | High | `v0.5.0` – `v0.6.0` | Spec 0016 (`v0.6.0`, [ROADMAP.md](../ROADMAP.md)) + [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md) §3.3 | Exact JLS §3.10.6 / §3.10.7 bidirectional offset maps |
| **Layer 1: Editor syntax highlighting (`editors/`)** | `S–M` | High | `v0.4.0` – `v0.6.0` | Spec 0013 (`v0.4.0` `semanticTokens`) or Spec 0016 ([ROADMAP.md](../ROADMAP.md)) | Suppress monolithic `string` semantic tokens over injections |
| **Layer 2: Native micro-languages (`crates/ide`)** | `M–L` | High | `v0.6.0` *(or `printf` post-Spec 0012)* | Spec 0012 (`v0.3.0`) + Spec 0016 (`v0.6.0`, [ROADMAP.md](../ROADMAP.md)) + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) | Pure-Rust `java.util.regex` dialect semantics |
| **Layer 3: Embedded LSP virtual documents** | `L–XL` | Med–High | `v0.6.0` or Post-`1.0` | Spec 0016 ([ROADMAP.md](../ROADMAP.md)) + [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md) §3.3 + multi-LSP bridges | Editor multi-LSP virtual-document API limitations |

---

## Motivation

Modern Java codebases — especially since Java 15 text blocks (`"""..."""`) — routinely embed structured languages directly inside string literals: SQL/JPQL queries, regular expressions, JSON/YAML/XML payloads, HTML/CSS templates, GraphQL queries, and `printf`/`MessageFormat` patterns.

In Spec 0010, the completion Trivia/Literal Guard suppresses Java code completions inside `STRING_LITERAL` and `TEXT_BLOCK` tokens, which avoids noisy Java identifier suggestions inside strings while leaving a clean extension point for embedded language support.

---

## Core Foundation (§1 Detection Sources + §2 `InjectedTextProjection`)

**Effort:** `M` | **Est. Scope:** ~2–3 days | **Value:** High | **Target Milestone:** `v0.5.0` – `v0.6.0` | **Recommended Pairing:** Spec 0016 (`v0.6.0` in [ROADMAP.md](../ROADMAP.md)) + [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md) §3.3 (text-block & Javadoc payload formatting)

### 1. Injection Detection Sources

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

### 2. Shared Offset & Escape Mapping (`InjectedTextProjection`)

Any diagnostic, hover, completion, or formatting edit inside an injected Java string must map byte/UTF-16 offsets accurately between the **decoded logical text** and the **raw Java source range**:

- **Escape sequences (JLS §3.10.7):** Map `\n`, `\t`, `\"`, `\\`, `\s`, octal escapes, and `\uXXXX` escapes back to their multi-byte source spans so squiggles and edits never corrupt string escapes.
- **Text-block incidental whitespace (JLS §3.10.6):** Strip common leading indentation and trailing line whitespace the exact way `javac` / `String::stripIndent` does while recording per-line source column offsets, and re-indent multi-line edits when writing back into `"""..."""`.

### Implementation Details & Touchpoints
- Build a pure `InjectedTextProjection` in `crates/syntax` handling JLS §3.10.7 escapes (including `\<newline>` line continuations) and JLS §3.10.6 `stripIndent` whitespace with bidirectional `decoded_offset <-> host_range` mapping and re-escaped / re-indented `TextEdit` projection.
- In `crates/hir` (`crates/hir/src/item_tree.rs`, `crates/hir/src/classfile/annotations.rs`), extract `@Language(value, prefix, suffix)` on declarations and call-site `ParamSummary`s alongside `// language=...` comments and `.java-analyzer.toml` call-site FQN rules.
- **Constraints & Pairing Rationale:** Shared prerequisite for both Layer 2/3 below and foreign-language formatting (`"..."` → `"""..."""` `refactor.rewrite`) in [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md) §3.3.

---

## 3. Progressive Delivery Layers

### Layer 1 — Zero-Round-Trip Editor Syntax Highlighting (`editors/`)

**Effort:** `S–M` | **Est. Scope:** ~1–2 days | **Value:** High | **Target Milestone:** `v0.4.0` – `v0.6.0` | **Recommended Pairing:** Spec 0013 (`v0.4.0` `semanticTokens`) or Spec 0016 (`v0.6.0` client packaging, [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - Ship Tree-sitter `injections.scm` queries for **Zed** (`editors/zed`), **Neovim** (`editors/nvim`), and **Helix** (`editors/helix`), plus embedded TextMate rules for **VS Code** (`editors/vscode`), matching `// language=<id>`, `@Language("<id>")`, `Pattern.compile(...)`, and `@Query(...)` on `"..."` and `"""..."""`.
  - Delivers immediate syntax highlighting for SQL, JSON, RegExp, HTML, XML, YAML, and GraphQL with zero LSP latency.
- **Implementation Details & Touchpoints:**
  - Add `injections.scm` query files under `editors/zed/`, `editors/nvim/`, and `editors/helix/`, plus a TextMate `injectionSelector` grammar contribution in `editors/vscode/package.json`.
- **Constraints & Pairing Rationale:**
  - **Critical Spec 0013 coordination:** `textDocument/semanticTokens` (`v0.4.0`) must suppress emitting monolithic `string` semantic tokens over injected string/text-block interiors so LSP semantic tokens do not paint over embedded SQL/JSON/RegExp highlighting.

### Layer 2 — Native Java-Aware Micro-Languages in `crates/ide`

**Effort:** `M–L` | **Est. Scope:** ~3–5 days *(`M` `printf`/`MessageFormat` checker; `M` `java.util.regex` parser/validator/completions)* | **Value:** High | **Target Milestone:** `v0.6.0` *(or `printf` inspection post-Spec 0012 in `v0.3.0+`)* | **Recommended Pairing:** Spec 0012 (`v0.3.0` semantic diagnostics) + Spec 0016 (`v0.6.0`, [ROADMAP.md](../ROADMAP.md)) + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) Tier 1 caret snapshots

- **Scope:**
  - **RegExp validation & completion:** Syntax diagnostics on invalid character classes/groups/escapes, hover explanations, and character-class / backreference / named-group completions.
  - **`printf` / `String.formatted` & `MessageFormat` inspections:** Validate format specifiers (`%s`, `%d`, `%.2f`, `{0,number}`) against the actual inferred `Ty` and count of call-site arguments in `hir`, with completions for valid conversion flags.
- **Implementation Details & Touchpoints:**
  - Cross-check `java.util.Formatter` (`%d`, `%f`, `%s`, `%1$...`) and `MessageFormat` (`{0,number}`) placeholders against inferred call-site argument `Ty`s from `crates/hir/src/infer/`.
  - Implement a pure-Rust `java.util.regex.Pattern` validator/hover/completion module in `crates/ide` (covering `\Q...\E`, `\p{...}`, possessive quantifiers, and `(?<name>...)` named groups), projecting all spans through `InjectedTextProjection`.
- **Constraints & Pairing Rationale:**
  - Reuses Spec 0012 semantic diagnostics and [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) Tier 1 caret snapshots (`crates/ide/src/diag_snapshot.rs`) for exact diagnostic span verification.

### Layer 3 — Embedded LSP Virtual Documents (`ide` + `editors/`)

**Effort:** `L–XL` | **Est. Scope:** ~5–8 days | **Value:** Medium–High | **Target Milestone:** `v0.6.0` or Post-`1.0` | **Recommended Pairing:** Spec 0016 (`v0.6.0` in [ROADMAP.md](../ROADMAP.md)) + [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md) §3.3 + Post-`1.0` multi-server client bridges

- **Scope:**
  - Expose an LSP request/notification (or standard client-side virtual document middleware in `editors/vscode` and multi-server bridges in Zed/Neovim) returning discovered `{ host_range, language_id, decoded_text, offset_map }` regions for a file.
  - Allows editors to forward `textDocument/completion`, `hover`, `diagnostics`, and `formatting` inside injected SQL, JSON, HTML, or GraphQL blocks to the user's installed domain LSP server and map resulting `TextEdit`s back into escaped/indented Java text blocks.
- **Implementation Details & Touchpoints:**
  - Expose a custom `java-analyzer/injectedRegions` request from `crates/java-analyzer/src/server/` backed by `crates/ide` and `InjectedTextProjection`.
  - Land `editors/vscode` virtual-document middleware first (`registerTextDocumentContentProvider` + request forwarding to installed SQL/JSON/HTML language servers and `InjectedTextProjection` edit write-back).
- **Constraints & Pairing Rationale:**
  - Zed, Neovim, and Helix rely on Layer 1 `injections.scm` until upstream multi-LSP virtual-document APIs mature, keeping `editors/vscode` as the initial reference client.
