# Plan: `java-fmt` Architecture Research Notes & Follow-ups

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0014](../specs/0014-java-formatting.md) (`crates/java-fmt`, `crates/java-fmt-cli`, and Formatter-Driven Refactoring). Captures the algorithmic mechanics, design trade-offs, and post-`v0.5.0` follow-up tracks drawn from state-of-the-art pretty-printing research and industrial `rowan` CST formatters.

---

## 1. Algorithmic Lineage & Why $\Pi_e$ + `apfmt` Unifies Java Formatting

Modern non-greedy code formatters trace a direct lineage across four generations:

| Generation | Representative System | Layout Representation | Solver & Complexity Profile | Key Limitation Solved by Next Generation |
|---|---|---|---|---|
| **1. Stream & Break Levels (1980)** | Oppen (*Prettyprinting*, TOPLAS 1980); **`google-java-format`** (`OpsBuilder` / `Doc`) | Linear stream of tokens, open/close groups, and `UNIFIED` or `INDEPENDENT` (bin-packed) break tags | Sliding-window / break-tag DP over fixed indentation deltas | Cannot cleanly express arbitrary alternative sub-layouts (`Alt`) or rectangle-hugged multi-line closures without ad-hoc token lookahead heuristics |
| **2. Algebraic `group` Trees (2003)** | Wadler (*A Prettier Printer*); Lindig; **Prettier** | Tree of `Concat`, `Nest`, `Group` (flatten-or-break) | Greedy single-line width fit test per `Group` | Greedy top-down decisions commit to outer breaks before seeing whether an inner "hugged" break would fit the page width |
| **3. 3D Rectangle Algebra (2015–2017)** | Yelland (*A New Approach to Optimal Code Formatting* / `rfmt`, 2015); Bernardy (ICFP 2017); **`palantir-java-format`** | Bounding-box rectangles `(height, max_width, last_line_width)` composed horizontally/vertically | Bottom-up DP with **3D Pareto frontier** per AST node | 3D frontier grows up to $O(W^2)$ because nodes are memoized without knowing their starting column/indentation context |
| **4. Contextual `Doc` DAG + 2D Frontier (2023–2026)** | Porncharoenwase, Pombrio & Torlak (*A Pretty Expressive Printer*, OOPSLA 2023, [`arXiv:2310.01530`](https://arxiv.org/abs/2310.01530)); Böhm (**[`apfmt`](https://spirali.github.io/blog/apfmt/)**, 2026); **`crates/java-fmt`** | Acyclic **DAG** of `Doc` combinators ($O(n)$ shared nodes encoding $2^n$ layouts) | Top-down memoized evaluation keyed by `(node_id, col, indent, ...)` with **2D Pareto frontier `(cost, last_line_col)`** | Frontiers stay `< 10` in practice ($O(W)$ theoretical cap), strictly subsuming Oppen, Wadler, and Yelland/Bernardy |

### Key Consequence for Java (`oracle`, `pretty`, `google`, `palantir`)
- **`palantir-java-format`** forked `google-java-format` specifically to replace Oppen-style break tags with Yelland's rectangle solver so 120-column Java `Stream`s, fluent builders, and lambdas could hug cleanly.
- **Oracle's Java Code Conventions (§4.2 Rules 1–5) & OpenJDK's *Java Style Guidelines*** require something neither `google-java-format` nor Yelland's context-free 3D rectangles express cleanly on their own: **column-aligned wrapping (`Align` to opening `(` / sibling expression start / ternary `?`) with an automatic `+8`-space indentation fallback when alignment squishes code against the right margin**, plus higher-level break preference (`KeepTogether(C)`) and aligned field declaration comments (`AlignMark`).
- Because $\Pi_e$ includes `col` and `indent` in its memoization key and formally subsumes **Oppen** (extended with `Fill`), **Wadler**, and **Yelland/Bernardy** (including column-sensitive `Align` + `Fallback(..., Nest(8, ...))`), `crates/java-fmt` does not need separate engines for `oracle`, `pretty`, `google`, and `palantir`—only distinct `LayoutConfig` combinator policies over one shared 2D Pareto resolver.

---

## 2. Critical `apfmt` Engineering Pitfalls to Preserve in `crates/java-fmt`

When implementing Spec 0014 in `v0.5.0`, five non-obvious lessons from `apfmt`'s `rowan` CST implementation must be preserved verbatim:

1. **Linear + Per-Line Overflow (`overflow_cols + 20`), Never Squared Overflow:**
   - $\Pi_e$ used squared overflow (`overflow²`). In real code containing an unavoidable 115-column string literal, annotation URL, or Javadoc link, squaring makes 4 extra columns of indentation cost $19^2 - 15^2 = 136$, outweighing a *brand-new* 1-column overflow elsewhere ($1^2 = 1$).
   - Using `overflow_cols + 20` per overflowing line makes shifting an already-overflowing line cost `4` regardless of how wide the literal is, while creating a new overflowing line costs `21`, keeping overflow damage strictly localized.
2. **Why `Flat` and `FirstLineWithin(n)` Must Be Context Flags (Not Frontier Post-Filters):**
   - Suppose `(Flat (Alt A B))` is evaluated near column `max_width` where `A` is 1 line ending at column `104` (`overflow_badness = 4`) and `B` is 4 lines ending at column `1` (`overflow_badness = 0`).
   - If `Flat` were a post-filter on `(Alt A B)`, `B` would dominate `A` in both dimensions (`cost(B) < cost(A)` and `1 < 104`), evicting `A` inside `Alt`; then `Flat` would discard multi-line `B`, yielding **zero** layouts even though `A` was a valid single-line layout.
   - Propagating `flat: bool` and `first_line_limit: u16` inside `EvalCtx` (and the `Alt` memo key) suppresses `HardLine` *before* `B` is ever constructed.
3. **Why `ShortLastLine`, `RoomAfter(n)`, and `MultiLine` *Are* Safe as Post-Filters:**
   - Because `last_line_col` is one of the two Pareto dimensions, candidate `A` can only evict candidate `B` if `A.last_line_col <= B.last_line_col`. Therefore, if `B` would have passed `last_line_col <= threshold`, `A` passes it too—no valid layout is ever lost without inflating `EvalCtx`.
4. **Why `Fallback(A, B)` Is Needed Alongside `KeepTogether(C)`:**
   - Even with `KeepTogether(C = 1000 lines)`, `overflow_badness` sits in the highest lexicographic tier of `Cost`. Without `Fallback`, `Alt` will still split a short `if (cond)` predicate or `case Pattern ->` header across lines if doing so pulls a long unbreakable string literal in the body 4 columns left. `Fallback(Flat(lhs), broken_lhs)` commits to `Flat(lhs)` whenever `Flat(lhs)` itself has zero overflow.
5. **Selective Memoization (`Alt` + `Fill` Only) & Persistent Choice Traces:**
   - Memoizing every `Concat`/`Text`/`Nest` node wastes hash lookups and memory on linear chains. Only branching combinators (`Alt`, `Fill` step suffixes) cause exponential fan-out and require cache entries.
   - Frontier candidates must record lightweight choice indices into an arena rather than cloning formatted `String` slices during DP exploration.

---

## 3. Deferred Post-`v0.5.0` Follow-up Tracks

The following extensions are intentionally scoped out of the initial `v0.5.0` delivery of Spec 0014 so the core formatter and CLI ship lean and maintainable.

### Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **3.1 Eclipse XML importer & `.editorconfig` fallback** | `S–M` | Med–High | `v0.5.0+` – `v0.6.0` | [Spec 0014](../specs/0014-java-formatting.md) + [editor-conflict-and-migration.md](editor-conflict-and-migration.md) + [usage-config-followups.md](usage-config-followups.md) | Discard ~300 legacy micro-spacing knobs |
| **3.2 Phase 2 formatter-driven refactorings (`crates/ide`)** | `L` | Medium | `v0.6.0` or Post-`1.0` | [Spec 0014](../specs/0014-java-formatting.md) Goal 6 + Post-`1.0` `refactor.extract` ([comparison.md](../comparison.md)) | Keep `crates/java-fmt` strictly `hir`-free |
| **3.3 Embedded formatting (text blocks & Javadoc snippets)** | `M–L` | Med–High | `v0.6.0` or Post-`1.0` | [Spec 0014](../specs/0014-java-formatting.md) + [language-injections.md](language-injections.md) (Spec 0016) | Abort verbatim on placeholders / syntax errors |

### 3.1 Eclipse XML Layout Profile Importer & `.editorconfig` Fallback

**Effort:** `S–M` | **Est. Scope:** ~1.5–2.5 days | **Value:** Medium–High | **Target Milestone:** `v0.5.0+` – `v0.6.0` | **Recommended Pairing:** [Spec 0014](../specs/0014-java-formatting.md) (`v0.5.0` `javafmt.toml` config) + [editor-conflict-and-migration.md](editor-conflict-and-migration.md) + [usage-config-followups.md](usage-config-followups.md)

- **Scope:**
  - Because Spec 0014 establishes a clean split between **opinionated micro-formatting** (fixed token spacing, K&R braces, JLS modifier order) and **configurable macro-layout** (`LayoutConfig` combinator policies in `javafmt.toml`):
    - **Eclipse `formatter.xml` Layout Migration (`java-fmt migrate --from-eclipse <profile.xml>`):** Translate Eclipse's *layout* settings (`lineSplit` $\to$ `max_width`, `tabulation.size` $\to$ `indent_width`, `continuation_indentation` $\to$ `continuation_indent`, and `alignment_for_arguments_in_method_invocation` / `alignment_for_parameters_in_method_declaration` / `alignment_for_selector_in_method_invocation` / `alignment_for_binary_expression` bitmasks $\to$ `unified` | `packed` | `aligned`) into a concise ~15-line `javafmt.toml` `[layout]` table while intentionally discarding ~300 legacy `insert_space_before_*` micro-formatting knobs.
    - **Optional `.editorconfig` Fallback:** Read `max_line_length` and `indent_size` in `crates/java-fmt-cli` and `crates/java-analyzer` as a lowest-precedence geometry fallback when neither `javafmt.toml` nor `.java-analyzer.toml` specifies `[format]`.
    - **`usage-config` Schema Unification:** Unify CLI flags, environment variables, `javafmt.toml`, and `.java-analyzer.toml` via `usage-config` (`#[derive(usage::Config)]`) per [usage-config-followups.md](usage-config-followups.md).
- **Implementation Details & Touchpoints:**
  - Reuse existing workspace dependency `roxmltree` (zero new XML dependency) in `crates/java-fmt-cli` to parse `<setting id="..." value="..."/>` elements, emit the concise `[layout]` TOML, and print a summary count of intentionally discarded micro-spacing keys.
  - Implement `.editorconfig` `[*.java]` (`max_line_length`, `indent_size`, `tab_width`) as a lowest-precedence `usage::config::Layer` beneath `javafmt.toml`, `.java-analyzer.toml` `[format]`, `EnvLayer`, and `CliLayer` — matching `crates/java-analyzer/src/workspace_config/toml_config.rs`, where `usage-config` is already active for workspace settings.
- **Constraints & Pairing Rationale:**
  - Pairs naturally with [Spec 0014](../specs/0014-java-formatting.md)'s `javafmt.toml` schema and [editor-conflict-and-migration.md](editor-conflict-and-migration.md) (`java-analyzer configure --import`) for zero-friction enterprise migration from Eclipse / Spotless `eclipse()`.

### 3.2 Phase 2 Formatter-Driven Refactorings (`crates/ide`)

**Effort:** `L` | **Est. Scope:** ~4–6 days | **Value:** Medium | **Target Milestone:** `v0.6.0` or Post-`1.0` | **Recommended Pairing:** [Spec 0014](../specs/0014-java-formatting.md) Goal 6 (`LayoutHotspot` Phase 1 in `v0.5.0`) + Post-`1.0` `refactor.extract` ([comparison.md](../comparison.md))

- **Scope:**
  - Building on Spec 0014's `LayoutHotspot` attribution and local expression-extraction code actions:
    - **Extract Multi-Statement Inline Lambda to Private Helper Method / Method Reference:** When a `HeavyInlineLambda` hotspot inside a `Stream` pipeline or callback call spans multiple statements, analyze captured locals, `this`/static context, early `return`s, and checked exceptions (`throws`) in `crates/hir` to synthesize a `private` helper method and replace the call site with `this::helper` / `ClassName::helper` or a 1-line lambda—verified via `crates/java-fmt` to collapse the enclosing pipeline cleanly.
    - **Fluent Builder / Stream Chain Splitting & Type-Directed Break Affinities:** In `v0.5.0`, `crates/java-fmt` prices 3-tier syntactic `BreakAffinity` (`Yield`, `Normal`, `Prefer`) directly into chain `Doc` lowering via standard $\Sigma_e$ weighted choices (`text("") <|> cost(c, nl)` with `c_prefer < 0 < c_yield`). In Phase 2, `crates/ide` can also feed semantic `crates/hir` receiver-type transitions (`Collection<T>` $\to$ `Stream<T>` $\to$ `Optional<U>` $\to$ `U`, custom domain fluent builders $\to$ `.build()`) into multi-stage `refactor.extract` pipeline splitting—and optionally expose semantic break-affinity hints for custom user DSLs whose entry/terminal methods cannot be recognized by name alone.
    - **Optional Low-Noise Editor Hint / Code Action Trigger:** Evaluate whether extreme `LineOverflow` hotspots should optionally advertise a subtle `CodeActionKind::RefactorExtract` indicator at the overflowing range without emitting noisy diagnostics by default.
- **Implementation Details & Touchpoints:**
  - Keep `crates/java-fmt` strictly `hir`-free (depending only on `crates/syntax`). Consume `LayoutHotspot` (`HeavyInlineLambda`, `LineOverflow`, `BrokenKeepTogether`) in `crates/ide` alongside `crates/hir::infer` expression types, local capture scanning, `this`/static context, control-flow exit checks, and checked-exception `throws` analysis.
  - Re-run `crates/java-fmt` on the rewritten snippet to verify total formatted `Cost` strictly decreases before surfacing `CodeActionKind::REFACTOR_EXTRACT`.
  - Pass optional `hir`-computed `TextRange -> BreakAffinity` hints from `crates/ide` into `java_fmt` so standalone `java-fmt` retains zero semantic dependencies.
- **Constraints & Pairing Rationale:**
  - Depends on [Spec 0014](../specs/0014-java-formatting.md) Goal 6 shipping `LayoutHotspot` attribution in `v0.5.0` and shares local-extraction/control-flow analysis machinery with Post-`1.0` `refactor.extract` actions in [comparison.md](../comparison.md).

### 3.3 Embedded Code Formatting in Text Blocks (`"""..."""`) & Javadoc Snippets

**Effort:** `M–L` | **Est. Scope:** ~3–5 days (`M` ~1.5–2d Java Javadoc snippets; `M` ~2–3d foreign-language payloads) | **Value:** Medium–High | **Target Milestone:** `v0.6.0` or Post-`1.0` | **Recommended Pairing:** [Spec 0014](../specs/0014-java-formatting.md) (`v0.5.0`) + [language-injections.md](language-injections.md) (`InjectedTextProjection`, Spec 0016 in `v0.6.0`)

- **Scope:**
  - **Recursive Java Snippet Formatting inside Javadoc (`crates/java-fmt`):** Format embedded Java examples inside **JEP 413 `{@snippet : ... }` / `{@snippet lang="java" : ... }`** blocks (Java 18+), **JEP 467 Markdown `///` fenced code blocks** (`` ```java ... ``` ``, Java 23+), and classic **`<pre>{@code ...}</pre>`** blocks directly in-process using `crates/syntax` + `crates/java-fmt`:
    1. Strip the enclosing Javadoc gutter (` * ` or `/// `) and incidental snippet indentation while preserving JEP 413 markup directives (`// @highlight`, `// @replace`, `// @link`, `// @start`, `// @end`) losslessly as standard `//` comments.
    2. Probe error-free parsing across fragment entrypoints (compilation unit $\to$ class-body declarations $\to$ block statements $\to$ single expression); if the snippet contains placeholders (`...`), HTML markup/entities, or any syntax error, leave it **verbatim untouched**.
    3. Format the parsed fragment against the remaining line budget (`max_width - javadoc_gutter_col`) under the active `LayoutConfig` and re-prefix the Javadoc gutter cleanly.
  - **Foreign-Language Payloads in Text Blocks, Injected `"..."` Literals & Javadoc (`InjectedTextProjection`):** Pair `crates/java-fmt` and `crates/ide` with `InjectedTextProjection` from [language-injections.md](language-injections.md) across three surfaces:
    1. **Single-line `"..."` $\to$ formatted `"""..."""` (`refactor.rewrite`):** Convert overflowing single-line `"..."` strings carrying newline-tolerant injected languages (SQL/JPQL, JSON, XML, HTML, GraphQL) directly into pretty-printed native multiline `"""..."""` text blocks (breaking only outside inner payload string tokens and unescaping `\"` $\to$ `"`).
    2. **Existing `"""..."""` text blocks** annotated with `@Language("JSON" | "SQL" | "HTML" | "XML")` or `// language=...`.
    3. **Non-Java Javadoc snippets** (`{@snippet lang="json" | "sql" | "xml" | "properties" : ... }` and `///` fenced `` ```json `` / `` ```sql `` blocks), re-indenting the formatted payload cleanly to the closing `"""` delimiter column or Javadoc comment gutter.
- **Implementation Details & Touchpoints:**
  - Keep Java Javadoc snippet formatting purely inside `crates/java-fmt` + `crates/syntax` (reusing `max_width.saturating_sub(gutter_col)` budget calculation and error-free fragment probing).
  - Keep `crates/java-fmt` free of SQL/JSON/HTML/XML parsers; wire `"..."` $\to$ `"""..."""` `refactor.rewrite` and foreign-language formatting in `crates/ide` + `editors/` via `InjectedTextProjection` ([language-injections.md](language-injections.md)).
- **Constraints & Pairing Rationale:**
  - Java Javadoc snippets can ship independently right after `v0.5.0`, whereas foreign-language payload formatting waits cleanly on `InjectedTextProjection` and Layer 3 virtual-document / formatter forwarding from [language-injections.md](language-injections.md) (Spec 0016, `v0.6.0`).
