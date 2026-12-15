# Spec 0014: Pretty Expressive Java Formatting (`crates/java-fmt`, `crates/java-fmt-cli` & Formatter-Driven Refactoring)

Status: Accepted

## Motivation

Java formatting in modern developer workflows suffers from three persistent pain points:

1. **JVM startup & internal-API friction:** The two dominant opinionated formatters—`google-java-format` (GJF) and `palantir-java-format` (PJF)—run on the JVM and reach into internal `javac` AST APIs (`--add-exports jdk.compiler/com.sun.tools.javac.api=ALL-UNNAMED`, etc.). Cold starts (`300 ms – 2+ s` without a background daemon or GraalVM wrapper) create noticeable lag in editor format-on-save, `jj fix`, and `git` pre-commit hooks, and break routinely when upgrading host JDKs.
2. **Fragmented layout engines across house styles:** Teams choose between Google Java Style (100 columns, 2-space indent, bin-packed arguments), Palantir Java Style (120 columns, 4-space indent, hugged fluent builders/Streams/lambdas), and traditional 4-space Oracle conventions—each historically backed by a separate formatter implementation or opaque XML profile (`jdtls` / Eclipse / IntelliJ).
3. **Greedy vs. non-greedy layout trade-offs on modern Java (8–27):** Modern Java relies heavily on fluent `Stream`/builder pipelines, multi-line lambdas, `switch` expressions with pattern guards (`when`), records, annotations, and text blocks (`"""..."""`). Greedy top-down formatters prematurely break outer calls or miss compact "hugged" layouts, while ad-hoc cost solvers can suffer exponential blowups on deeply nested closures or distort surrounding code around a single unavoidable long string literal.

This specification introduces **`crates/java-fmt`** ("Pretty Expressive Java Format") and **`crates/java-fmt-cli`**:
- A pure, sans-IO, lossless `rowan` CST formatter built on Porncharoenwase, Pombrio & Torlak's **2D Pareto-optimal `Doc` DAG model** (*A Pretty Expressive Printer*, OOPSLA 2023) combined with Ada Böhm's practical **`apfmt`** extensions for `rowan` syntax trees.
- A unified layout engine capable of formatting according to **`pretty`** (our flagship Pretty Expressive / Oracle-rooted Java style), **`oracle`**, **`google`** (plus **`aosp`**), and **`palantir`** presets, backed by a single multicall `java-fmt` binary that switches into flag-compatible `google-java-format` or `palantir-java-format` drop-in mode simply by checking its invoked command/symlink alias name (`argv[0]`).
- First-class **Formatter-Driven Refactoring** hooks between `crates/java-fmt` and `crates/ide`, turning layout-cost hotspots and locally repeated inline code snippets into semantic `refactor.extract` code actions that measurably improve formatted readability.

---

## Background Research & State-of-the-Art Inspiration

> Additional algorithmic notes, proof sketches for context vs. post-filter combinators, and post-`v0.5.0` follow-up tracks are recorded in **[0014-java-fmt-architecture.md](../plans/0014-java-fmt-architecture.md)**.

`crates/java-fmt` draws directly on modern pretty-printing research and production formatter engineering:

1. **Porncharoenwase, Pombrio & Torlak — *A Pretty Expressive Printer* (PACMPL / OOPSLA 2023; [`arXiv:2310.01530`](https://arxiv.org/abs/2310.01530), DOI [`10.1145/3622837`](https://doi.org/10.1145/3622837)):**
   - Introduces $\Sigma_e$ and $\Pi_e$, cleanly separating language-specific *Formatting* (lowering syntax into an acyclic **DAG** of `Doc` combinators where $O(n)$ shared nodes encode exponentially many candidate layouts) from a language-agnostic *Resolver*.
   - Proves that $\Pi_e$ strictly subsumes **Oppen (1980)**, **Wadler (2003)**, **Yelland (2015)**, and **Bernardy (2017)** in expressiveness while keeping optimal resolution fast: by including `(node_id, start_col, indent)` in the memoization key instead of memoizing per-node in isolation, the Pareto frontier collapses from 3D `(height, max_width, last_width)` to **2D `(cost, last_line_end_col)`**, keeping real-world frontiers tiny (`< 10` candidates).
2. **Ada Böhm (`spirali`) — *`apfmt`: A Pretty Expressive Rust formatter* (Dec 2026; [blog post](https://spirali.github.io/blog/apfmt/), [`spirali/apfmt`](https://github.com/spirali/apfmt)):**
   - Demonstrates how to scale $\Pi_e$ to a full industrial language over **`rust-analyzer`'s lossless `rowan` CST** (the exact CST architecture used by `java-analyzer`'s `crates/syntax`) with crucial practical refinements:
     - **3-tier lexicographic cost `(overflow_badness, line_cost, weak_preference)` with linear + constant per-line overflow (`overflow + K`):** Replaces the paper's squared overflow penalty so an unavoidable 120-column string literal never warps surrounding code into introducing *new* small line overflows just to pull the literal 4 columns left.
     - **Explicit line-denominated preferences & `KeepTogether(C)`:** Prices strong layout preferences directly in lines (using half-line `0.5` / `1.5` tie-breakers) and charges a large constant `C` once per broken `KeepTogether` node so the solver minimizes the *number of broken syntactic constructs* before total line count.
     - **Context constraints vs. 2D-safe post-filters:** Distinguishes context-propagated constraints (`Flat`, `FirstLineWithin(n)`, included in the memo key so multi-line candidates cannot evict slightly-overflowing single-line candidates prior to filtering) from post-filters (`ShortLastLine`, `RoomAfter(n)`, `MultiLine`, which are sound post-filters specifically because `last_line_end_col` is a Pareto frontier dimension) and `Fallback(A, B)` (preferring `A` whenever any layout of `A` fits without overflow).
     - **Selective `Alt`-only memoization & per-item arenas:** Caches only branching `Alt` nodes and resolves one top-level item at a time (`13–30 MB` peak RSS, immune to nested-closure exponential blowups, and embarrassingly parallel across files).
     - **Token-cursor + edge-typed lossless comment weaving & post-pass `AlignMark`:** Tracks token cursors and fragment boundary kinds so comments anywhere in the CST (`a /* c */,` $\to$ `a, /* c */` when broken) are never lost, while `IgnoreOverflow` + `AlignMark(group)` align trailing comments in a linear post-pass with outlier rejection.
3. **Oppen (1980) & `google-java-format` ([`google/google-java-format`](https://github.com/google/google-java-format)):**
   - Models [Google Java Style](https://google.github.io/styleguide/javaguide.html) via Oppen-style `Doc` tokens/breaks (`FillMode.UNIFIED` all-or-none breaks vs. `FillMode.INDEPENDENT` bin-packing, `+2` block / `+4` continuation indents, `+4`/`+8` AOSP mode, deterministic 2-block import ordering, and Javadoc HTML paragraph reflow).
4. **Yelland (2015, *A New Approach to Optimal Code Formatting* / `rfmt`), Bernardy (2017, *A Pretty But Not Greedy Printer*), & `palantir-java-format` ([`palantir/palantir-java-format`](https://github.com/palantir/palantir-java-format)):**
   - `palantir-java-format` forked `google-java-format` and replaced its greedy break solver with Yelland's rectangle dynamic-programming solver specifically to support 120-column modern Java with **hugged multi-line lambdas, builder chains, and `Stream` pipelines**. Because $\Pi_e$ formally subsumes Yelland's rectangle algebra with a smaller 2D frontier, `crates/java-fmt` can express both GJF's bin-packed/100-col rules and PJF's 120-col rectangle/hugging rules inside one unified resolver.
5. **Formatter-Driven Refactoring:**
   - Opinionated optimal formatters expose structural complexity visually: deeply nested inline arguments, complex compound conditions, and repeated inline subexpressions force vertical expansion ("staircase formatting") or line overflow. Coupling a cost-based `Doc` resolver (`crates/java-fmt`) with a semantic engine (`crates/hir` + `crates/ide`) enables **formatter-driven local refactorings**—identifying high-cost or locally duplicated inline snippets and offering verified `Extract local variable` / `Extract helper method` code actions that simplify both code structure and formatted layout.

---

## Goals

1. **Pure, Sans-IO `rowan` CST Formatter Library (`crates/java-fmt`):**
   - Depend **solely** on `crates/syntax` (plus pure data-structure crates: `rowan`, `text-size`, `smol_str`, `rustc-hash`, `smallvec`), with zero Salsa, `hir`, `ide`, `lsp-types`, or filesystem/env IO—usable inside `crates/ide`, standalone CLIs, WASM playgrounds, and external Rust tools.
   - Support every Java release and preview feature parsed by `crates/syntax` (Java 8 through Java 27+, including records, sealed classes, pattern `switch` + `when`, text blocks, module declarations, `import module`, compact source files, and explicit receiver parameters).
2. **2D Pareto-Optimal `Doc` DAG Core (`java_fmt::doc` & `java_fmt::resolve`):**
   - Implement a language-agnostic $\Pi_e$ + `apfmt` `Doc` DAG arena and 2D Pareto-frontier resolver with deterministic integer cost arithmetic, selective `Alt`/`Fill` memoization, per-member arena recycling, and post-resolution `AlignMark` padding.
3. **Opinionated Formatting, Configurable Layout (`LayoutConfig` + Named Presets):**
   - Separate **micro-formatting** (strictly opinionated, zero-knob token spacing, K&R/1TBS brace placement, JLS §8.1.1 modifier ordering, and comment/newline hygiene) from **macro-layout** (declaratively configurable line-breaking, wrapping, alignment, chain/lambda hugging, and vertical grouping mapped 1-to-1 onto `Doc` combinators).
   - Express **Pretty Expressive Java Format** (`pretty`, default for `java-fmt`), **Oracle** (`oracle`), **Google Java Style** (`google` and `aosp`), and **Palantir Java Format** (`palantir`) purely as baseline **`LayoutConfig` presets**—giving teams Eclipse-grade *layout* customization in `javafmt.toml` without hardcoded per-style formatter forks or Eclipse's 300-knob micro-spacing sprawl.
4. **Lossless Trivia, Error Resilience & Idempotence Guarantees:**
   - Never drop or reorder non-import program tokens or comments across all **317,000+ Java files** in the Spec 0024 multi-JDK (`8..=27` + preview) and 12-repo workspace conformance suite.
   - Guarantee strict idempotence (`format(format(src)) == format(src)`) and syntax-error safety (malformed CST regions are preserved verbatim as unformatted source slices rather than corrupted or panicked on).
5. **Single Multicall CLI Binary (`crates/java-fmt-cli`) & LSP Formatting (`crates/ide` + `crates/java-analyzer`):**
   - Compile a **single** `java-fmt` binary (`usage-rs` `#[usage(multicall = true)]` + `#[usage(run)]`) that inspects its invoked command/alias basename (`argv[0]`)—so on Linux, macOS, and Unix systems, drop-in `google-java-format` and `palantir-java-format` replacements are lightweight **symlinks** (`ln -s java-fmt google-java-format`) with zero duplicate binary payload (falling back to hardlinks/copies stripped of `.exe` on Windows `.zip` archives, or explicit `java-fmt <applet> ...` subcommand invocation).
   - Accept upstream flags (`--replace`/`-i`, `--dry-run`/`-n`, `--set-exit-if-changed`, `--aosp`, `--palantir`, `--lines`, `--offset`, `--length`, `--skip-sorting-imports`, `--skip-removing-unused-imports`, `-` / `stdin`) for zero-friction integration with `jj fix`, Spotless, pre-commit, and editor save-hooks, and expose `textDocument/formatting` + sub-declaration `textDocument/rangeFormatting` in `java-analyzer`.
6. **Formatter-Driven Refactoring (`crates/java-fmt` Layout Attribution + `crates/ide` Code Actions):**
   - Expose pure structural layout-cost diagnostics (`LayoutHotspot`: overflowing spans, overflowing string literals, multi-break `KeepTogether` hotspots, and high-expansion inline arguments/lambdas) and candidate cost comparison from `crates/java-fmt`.
   - Combine layout hotspots with `crates/hir` type/purity/scope analysis and local CST/HIR expression equivalence in `crates/ide` to offer user-invoked **`refactor.extract` & `refactor.rewrite` Code Actions**:
     - Extracting high-cost or locally reusable inline expressions (respecting pipeline `cost(c, nl)` break-affinity phase boundaries) to `var`/typed local variables.
     - Splitting overflowing `"..."` string literals inline into multi-line JLS §15.28 constant `"..." + "..."` concatenations or converting them into Java 15+ `"""..."""` multiline text blocks (with `\n` newlines or `\<newline>` line-continuation escapes).

## Non-goals (for this spec)

- **Silent semantic mutation during formatting:** `java-fmt` (and LSP `textDocument/formatting`) **never** extracts variables, rewrites expressions, changes control flow, or alters runtime semantics automatically. Formatter-Driven Refactoring is strictly user-invoked via `textDocument/codeAction`.
- **100% bug-for-bug byte identity with every historical `google-java-format` / `palantir-java-format` heuristic quirk:** While `google` and `palantir` presets target full style-guide compliance and high corpus agreement against upstream GJF/PJF test suites (with 100% CLI flag compatibility), the 2D Pareto solver is permitted to pick strictly non-overflowing layouts in edge cases where GJF's legacy greedy heuristics overflow the column limit; intentional divergences are tracked and documented.
- **Micro-formatting knobs (Eclipse XML token-spacing & brace-position sprawl):** `crates/java-fmt` intentionally refuses per-token whitespace toggles (`insert_space_before_opening_paren_in_if`, `insert_space_before_comma`, Allman/GNU/Whitesmiths brace styles, non-JLS modifier orders). Token & punctuation formatting is **strictly opinionated**; customization operates exclusively at the **structural layout** layer (`LayoutConfig`).
- **`textDocument/onTypeFormatting`:** Deferred post-`1.0` per [`docs/comparison.md`](../comparison.md).
- **Formatting embedded code inside Java text blocks & Javadoc code snippets:** Tracked as a post-`v0.5.0` follow-up in [`docs/plans/0014-java-fmt-architecture.md`](../plans/0014-java-fmt-architecture.md) (§3.3) and [`docs/plans/language-injections.md`](../plans/language-injections.md); in `v0.5.0`, `java-fmt` preserves text-block payloads and Javadoc `{@snippet}` / `<pre>` / `///` fenced code blocks verbatim while normalizing outer indentation when safe.

---

## Engineering & Layering Constraints

Implementation adheres to `AGENTS.md` Rules 1–8:

```mermaid
flowchart TD
    SYN["crates/syntax (pure lossless rowan CST)"]
    FMT["crates/java-fmt (pure sans-IO Doc DAG + 2D Pareto formatter)"]
    HIR["crates/hir (Salsa semantic queries & type inference)"]
    IDE["crates/ide (LSP formatting, minimal diffs & formatter-driven refactorings)"]
    LSP["crates/java-analyzer (LSP server, UTF-16 conversion & TOML config IO)"]
    CLI["crates/java-fmt-cli (multicall CLI: java-fmt, google-java-format, palantir-java-format)"]

    SYN --> FMT
    SYN --> HIR
    FMT --> IDE
    HIR --> IDE
    IDE --> LSP
    FMT --> CLI
```

- **Strict Layering (`AGENTS.md` Rules 1 & 6):**
  - `crates/java-fmt` depends **only** on `crates/syntax` (never `hir` or `ide`).
  - `crates/java-analyzer` depends **only** on `crates/ide` (never directly on `java-fmt`, `hir`, or `syntax`); `ide` re-exports pure `FormatConfig` / `StylePreset` value types needed by the server's TOML config loader.
  - `crates/java-fmt-cli` owns all CLI argument parsing, file traversal, atomic writes, and parallel `rayon`/worker-thread scheduling for standalone formatting.
- **Human-Sized Module Cohesion (`AGENTS.md` Rule 6):**
  - Keep modules single-responsibility (~200–700 lines): separate `doc.rs` (arena & combinators), `cost.rs` (3-tier cost & frontier), `resolve.rs` (2D Pareto evaluator & `Alt` memo table), `align.rs` (post-pass `AlignMark` padding), `comments.rs` (cursor/edge trivia weaver), `imports.rs`, `javadoc.rs`, `style.rs`, `hotspots.rs`, and cohesive Java CST lowering submodules (`lower/{mod,decl,stmt,expr,chain,ty,pat,module}.rs`).
- **Determinism & Panic Freedom:**
  - Zero floating-point math in the resolver (half-line penalties use integer half-units `u32`), `FxHashMap` for internal memoization caches (whose results are order-independent sets sorted by `(last_line_col, cost)`), and zero `.unwrap()` / `.expect()` / unchecked indexing in non-test code.

---

## Detailed Design

### 1. Core Engine: `Doc` DAG & 2D Pareto Resolver (`crates/java-fmt`)

#### 1.1 Arena-Backed `Doc` DAG (`doc.rs`)

Nodes are allocated into a per-item `DocArena` and referenced by compact 32-bit `DocId(u32)` handles so sub-documents (`FLAT`, `HUG`, `VERT`, shared call arguments) are built **once** and shared across multiple `Alt` branches in $O(1)$ space:

| `Doc` Variant | $\Sigma_e$ Paper Notation (`arXiv:2310.01530`) | Semantics | Origin |
|---|---|---|---|
| `Empty` | `text("")` / $\epsilon$ | Zero-width empty document | $\Sigma_e$ / $\Pi_e$ |
| `Text(TextSlice)` | `text(s)` | Single-line source slice or static token string with precomputed display column width (UTF-8 / Unicode scalar width) | $\Sigma_e$ / $\Pi_e$ |
| `Newline` | `nl` | Newline indented to current `indent` (`col := indent`) | $\Sigma_e$ / $\Pi_e$ |
| `Reset(DocId)` | `reset(d)` | Evaluates `d` with `indent := 0` (`reset(nl)` resets column to `0`, preserving JLS §3.10.6 incidental whitespace inside Java `"""..."""` text blocks and raw multi-line comments) | $\Sigma_e$ / $\Pi_e$ |
| `Concat(DocId, DocId)` | `d1 <> d2` | Sequential composition (flattened/balanced internally to avoid deep recursion) | $\Sigma_e$ / $\Pi_e$ |
| `Choice(SmallVec<[DocId; 2]>)` | `d1 <\|> d2` | Non-deterministic layout choice (`Alt` in `apfmt`), pruned to the 2D Pareto frontier | $\Sigma_e$ / $\Pi_e$ |
| `Nest(i16, DocId)` | `nest(n, d)` | Increments `indent` by signed offset `n` (e.g. `+2`, `+4`, `+8`) for `nl` inside `d` | $\Sigma_e$ / $\Pi_e$ |
| `Align(DocId)` | `align(d)` | Sets `indent := current_col` for `nl` inside `d` (Oracle §4.2 parameter/expression/ternary alignment) | $\Sigma_e$ / $\Pi_e$ |
| `Flatten(DocId)` | `flatten(d)` | Context constraint (`Flat` in `apfmt`): sets `ctx.flat = true`; under `flat`, `nl` yields an empty frontier (zero layouts) | $\Sigma_e$ + `apfmt` |
| `Cost { cost, child }` | `cost(c, d)` | Adds explicit cost tuple `c` from the Cost Factory (`half_lines`, `weak_pref`) to every layout of `d` | $\Sigma_e$ + `apfmt` |
| `Fill(Box<[DocId]>, DocId)` | *(derived / specialized)* | Bin-packing combinator for comma-separated items (`items`, `sep`) required for `google` style `FillMode.INDEPENDENT` argument & annotation lists | Oppen / GJF + $\Pi_e$ |
| `FirstLineWithin(u16, DocId)` | — | Context constraint: bounds the maximum column allowed before the first `nl` (`min(ctx.first_line_limit, col + n)`) | `apfmt` |
| `Fallback { primary, fallback }` | — | Evaluates `primary`; if at least one layout in `primary` has `overflow_badness == 0`, commits to `primary`; otherwise evaluates `fallback` | `apfmt` |
| `ShortLastLine(u16, DocId)` | — | Frontier post-filter: retains only layouts where `is_multiline => last_line_col <= indent + max_extra` (sound because `last_line_col` is a Pareto dimension) | `apfmt` |
| `RoomAfter(u16, DocId)` | — | Frontier post-filter: retains only layouts with `last_line_col + n <= max_width` (e.g. reserving room for ` {` or ` -> {`) | `apfmt` |
| `MultiLine(DocId)` | — | Frontier post-filter: retains only layouts spanning $\ge 2$ lines | `apfmt` |
| `KeepTogether(u32, DocId)` | — | Adds `half_lines` cost (default `C = 2000` half-lines = `1000` lines) **once** to every layout of child that spans $\ge 2$ lines | `apfmt` |
| `IgnoreOverflow(DocId)` | — | Suppresses `overflow_badness` accumulation inside child (used around trailing line comments so long comments never distort preceding code breaks) | `apfmt` |
| `AlignMark { group: u32 }` | — | Zero-width marker placed before a trailing comment for post-resolution column padding | `apfmt` |

#### 1.2 3-Tier Lexicographic Cost & 2D Pareto Frontier (`cost.rs`, `resolve.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Cost {
    /// Linear overflow + per-overflowing-line constant (e.g. `overflow_cols + 20`).
    /// Strictly dominates all line counts and style preferences.
    pub overflow_badness: u32,
    /// Total newline count + `KeepTogether(C)` + style penalties, in integer half-lines (`1 line = 2`).
    pub line_cost_half: u32,
    /// Fine-grained tie-breaker between layouts of identical overflow and line cost.
    pub weak_pref: i32,
}
```

- **Why linear overflow (`overflow_cols + 20` per overflowing line):** Following `apfmt`, an unavoidable overflowing token (long URL in an annotation, long string literal, or deeply qualified identifier) pays linear column cost rather than quadratic cost, so the solver never introduces extra line overflows or awkward breaks in neighboring code merely to pull the unbreakable token one indent level left.
- **2D Pareto invariant:** At any `DocId` evaluated in context `EvalCtx { col: u16, indent: u16, flat: bool, ignore_overflow: bool, first_line_limit: u16 }`, candidate `A` dominates candidate `B` iff `A.cost <= B.cost && A.last_line_col <= B.last_line_col`. Maintaining candidates sorted strictly increasing in `last_line_col` and strictly decreasing in `cost` keeps merging/pruning $O(|F|)$ with $|F|$ typically $1..8$.
- **Selective Memoization:** Only `Alt` nodes (and `Fill` suffixes) are memoized in `FxHashMap<(DocId, EvalCtx), FrontierId>`, avoiding cache-table overhead on linear `Concat`/`Text`/`Nest` chains.
- **Layout Trace Reconstruction:** Instead of copying output strings across every candidate in the frontier, each `LayoutCandidate` stores a compact persistent choice tree (`PrintChoice` index into a trace arena) materialized into a `String` **once** after the winning root layout is chosen.

---

### 2. Opinionated Formatting vs. Configurable Layout (`LayoutConfig`)

`crates/java-fmt` enforces a strict architectural boundary inspired by the contrast between Eclipse's 350-knob XML formatter and rigid zero-config forks (`google-java-format` vs. `palantir-java-format`):

1. **Formatting (Micro-Typography) is Strictly Opinionated & Fixed:**
   - **Token-edge spacing:** Canonical Java spacing around operators (`a + b`), keywords (`if (x)`, `while (x)`, `catch (E e)`), commas/semicolons (`f(a, b)`), generics (`Map<K, V>`), casts (`(Type) expr`), lambdas (`x -> expr`), and annotations (`@Foo(k = v)`), with zero spaces inside delimiters (`(x)`, not `( x )`).
   - **Braces & keywords:** Canonical K&R / 1TBS ("Egyptian") braces (`{` at end of header line; cuddled `} else {`, `} catch (...) {`, `} finally {`).
   - **Token hygiene:** JLS §8.1.1 / §8.3.1 / §8.4.3 canonical modifier order (`public protected private abstract default static final transient volatile synchronized native strictfp`), UTF-8 `\n` line endings, stripped trailing whitespace, and single trailing newline.
   - Because `oracle`, `google`, `palantir`, and `pretty` all agree on ~98% of micro-formatting, fixing this layer eliminates hundreds of interacting states from `comments.rs` and token-edge emission.
2. **Layout (Macro Line-Breaking, Wrapping, Alignment & Vertical Rhythm) is Configurable (`LayoutConfig`):**
   - Every macro-layout policy corresponds directly to **which $\Pi_e$ + `apfmt` `Doc` combinators and `Cost` weights** wrap a CST construct (`layout.wrap_list(...)`, `layout.wrap_chain(...)`, `layout.wrap_expr(...)`).
   - Named styles (`pretty`, `oracle`, `google`, `aosp`, `palantir`) are **not** separate code paths; each is simply a baseline `LayoutConfig::from_preset(preset)` value onto which a workspace can layer `[layout]` overrides in `javafmt.toml`:

| `LayoutConfig` Axis | Supported Combinator Policies | `pretty` (*Default*) | `oracle` *(Sun/OpenJDK)* | `google` (`aosp`) | `palantir` |
|---|---|---|---|---|---|
| **Geometry** (`max_width` / `indent` / `continuation` / `chain_indent`) | Integer columns (`u16` / `u8`) | `100` / `4` / `+4` / `+4` | `80` *(or `100`)* / `4` / `+8` / `+8` | `100` / `2` / `+4` / `+4` (`4`/`+8`) | `120` / `4` / `+4` / `+4` |
| **List wrapping** (`call_args`, `method_params`, `record_components`, `throws`, `array_init`) | `unified` (`Choice(Flatten, Vert)`) · `packed` (`Choice(Flatten, Fill)`) · `aligned` (`Fallback(Align(Fill), Nest(cont, Fill))`) · `aligned_unified` | `unified` (`packed` for literal arrays) | `aligned` (Oracle §4.2 Rules 4–5) | `packed` (`Fill`) where GJF packs; `unified` where GJF splits | `unified` (1-per-line when broken) |
| **Closing delimiter on broken lists** (`closing_parens`) | `new_line` (block-dedented `\n)`) · `same_line` (cuddled `arg)`) | `new_line` | `same_line` | `same_line` | `new_line` |
| **Fluent method / `Stream` chains** (`method_chains`) | `dot_aligned` (`Fallback(Align, Nest(chain))` at first `.`) · `hug` (`Choice(Flatten, Hug, Vert)` + `ShortLastLine`) · `consistent` | `dot_aligned` + `cost(c, nl)` affinities | `consistent` *(or receiver-`aligned`)* | Grouped `consistent` / `+4` dot break | `hug` |
| **Call-site lambdas & closures** (`lambdas`) | `hug` (keep `x -> {` at arg indent, body `+indent`) · `break_on_multiline` | `hug` (uniform `+4` $\to$ `+8`) | `break_on_multiline` | GJF single-arg hug / multi-arg break | `hug` |
| **Assignment & initializer RHS** (`assignment_rhs`) | `hug` (break after `=` only to save lines) · `break_on_multiline` | `hug` (`0.5` / `1.5` line threshold, `+4`) | `hug` with `+8` fallback | Break after `=` at `+4` when needed | `hug` |
| **Binary & ternary expressions** (`binary_ops`, `ternary`) | `unified` · `packed` · `aligned` (+ `keep_first_cond_flat: bool` via `Fallback`) *(break is always opinionated **before** operator)* | `unified` + `keep_first_cond_flat = true` | `aligned` (`Fallback(Align, Nest(8))`, `:` under `?`) | `packed` / precedence-grouped (`+4`) | `unified` per precedence (`+4`) |
| **Annotations** (`decl_annotations`, `param_annotations`) | `stacked` · `inline_if_single` · `inline_if_flat` | `stacked` / `inline_if_flat` | `stacked` / `inline_if_flat` | `stacked` (`inline_if_single` on fields/locals) | `stacked` / `inline_if_flat` |
| **Imports** (`import_groups`) | Declarative ordered matchers (`"module"`, `"static"`, `"java.*"`, `"*"`, `""` blank line) | `["module", "", "static", "", "java.*", "javax.*", "", "*"]` | `["static", "", "java.*", "", "javax.*", "", "*"]` | `["static", "", "*"]` (Google §3.3.3) | `["static", "", "*"]` |
| **Javadoc** (`javadoc`) | `preserve` (normalize `*` col only) · `reflow` (HTML/Markdown prose reflow) | `preserve` | `preserve` *(or `reflow`)* | `reflow` | `reflow` |
| **Trailing comment alignment** (`align_trailing_comments`) | `none` · `declarations` · `all` (+ `align_outlier_cols`) | `all` (`40` cols) | `declarations` (§5.1.2, §6.1) | `none` (Google §4.8.6.1) | `none` |

#### Why $\Pi_e$ Uniquely Solves Oracle Java Style (§4.2 Rules 1–5)
Unlike Google and Palantir styles—which ban horizontal column alignment—Sun/Oracle's *Code Conventions for the Java Programming Language* (§4.2) and OpenJDK's *Java Style Guidelines* mandate a **context-sensitive alignment rule with a right-margin fallback**:
1. Break after a comma (Rule 1) and before an operator (Rule 2).
2. Prefer higher-level syntactic breaks over lower-level breaks (Rule 3 $\to$ `KeepTogether(C)`).
3. Align the wrapped line with the start of the sibling expression on the previous line, such as after `(` or `=` or under `?` in ternaries (Rule 4 $\to$ `Align(...)`).
4. *"If the above rules lead to confusing code or to code that's squished up against the right margin, just indent 8 spaces instead"* (Rule 5 $\to$ `Fallback(Align(...), Nest(8, ...))` gated on remaining margin width, plus mandatory `+8` continuation on wrapped `if`/`while`/`for` conditions so continuations never collide visually with the `+4` body block).

Rectangle-only engines (Yelland/`rfmt` in `palantir-java-format`) and greedy `Group` engines (Wadler/Prettier) struggle with Rules 4–5 because whether `Align` squishes against column 80/100 depends on the exact runtime column `col` chosen for outer expressions. Because $\Pi_e$ memoizes over `(DocId, col, indent, ...)`, `Fallback(Align(...), Nest(8, ...))` evaluates both layouts at the exact starting column `col` and switches cleanly to `+8` whenever `Align` overflows or exceeds the right-margin squish threshold.

#### Pipeline Stage Break Affinities & Uniform `+4 +4` Continuation in Standard $\Sigma_e$ Notation
Fluent Java pipelines carry strong structural phase boundaries where some dot transitions prefer staying attached while others are natural wrap points, and multi-line call arguments step uniformly by `+4` per nesting level (`+4` arguments, `+4 +4` lambda bodies, block-dedented `);`). No custom combinator is needed—in `arXiv:2310.01530`'s standard $\Sigma_e$ algebra, `align(...)` wraps the chain tail right at the **first `.` after the root receiver** (falling back to `nest(4, ...)` when the root receiver is wide), and each subsequent dot boundary is simply `brk(c) = text("") <|> cost(c, nl)`:

```text
brk(c) := text("") <|> cost(c, nl)      where c_prefer < 0 < c_yield

text("foo")
  <> Fallback(
         align(
             text(".lines()")
          <> brk(c_yield)  <> text(".stream()")
          <> brk(c_prefer) <> text(".map(Token::parse)")
          <> brk(0)        <> text(".filter(Token::isBlockStart)")
          <> brk(c_yield)  <> text(".findFirst()")
          <> brk(0)        <> if_present_or_else_call   // multi-line args use nest(4, nl <> ...) + nl <> ")"
         ),
         nest(4, ...)
     )
```

Under `pretty`'s default `LayoutConfig` (`continuation_indent = 4`, `closing_parens = "new_line"`, `method_chains = "dot_aligned"`), this resolves directly to:

```java
foo.lines().stream()
   .map(Token::parse)
   .filter(Token::isBlockStart).findFirst()
   .ifPresentOrElse(
       t -> addIndent(t),
       () -> ...
   );

doSomethingComplicated(
    foo.lines(),
    line -> {
        var token = parse(line);
        if (token.isBlockStart()) {
            indent.incrementAndGet(4);
        } else if (token.isBlockEnd()) {
            indent.decrementAndGet(4);
        }
    },
    context
);
```

`crates/java-fmt` prices three `BreakAffinity` weights into `cost(c, nl)` inside `lower/chain.rs`:
- **Yielding break (`c_yield > 0`, `BreakAffinity::Yield`):** Assigned to pipeline-entry adapters (`foo.lines()` $\to$ `.stream()`, `.parallelStream()`, `.builder()`) and tightly coupled terminal transitions (`.filter(...)` $\to$ `.findFirst()`). Because `cost(c_yield, nl)` adds an explicit reluctance penalty (`line_cost_half` / `weak_pref > 0`), whenever breaking at `c_prefer` / `0` boundaries suffices to stay within `max_width`, the 2D Pareto solver keeps `foo.lines().stream()` together on line 1 and `.filter(...).findFirst()` together on one stage line while all broken dots align cleanly under the first `.` after `foo`.
- **Preferred stage-transition break (`c_prefer < 0`, `BreakAffinity::Prefer`):** Assigned immediately after pipeline-acquisition calls (`.stream()`, `.parallelStream()`, `.builder()`, `Stream.of(...)`), triggering the first vertical wrap after the hugged acquisition prefix.
- **Regular step break (`0`, `BreakAffinity::Normal`):** Standard `text("") <|> nl` break between peer intermediate stages (`.map(...)` $\to$ `.filter(...)`) and terminal handlers (`.ifPresentOrElse(...)`, `.orElse(...)`, `.collect(...)`).

#### Method, Constructor & `record` Declarations under `pretty`
With `continuation_indent = 4`, `method_params = "unified"`, and `closing_parens = "new_line"`, a dedented `) {` divider cleanly separates `+4` parameter lists from `+4` body statements (eliminating the visual collision that historically motivated `+8` continuation in cuddled `) {` styles):
- **Single-line `throws` after broken parameters:** stays cuddled on the closing line (`) throws IOException, InterruptedException {`).
- **Multi-line `throws` (and multi-line `extends`/`implements`/`permits` clauses):** when the trailing header clause itself wraps across `+4`-indented lines, the body's opening `{` moves to its own dedented line (mirroring Rust `where` clauses) so the last `+4` exception/type never blurs into the first `+4` body member/statement.
- **Long generic method headers:** `Fallback` prefers keeping `<K extends ..., V>` intact and breaking after `>` onto the declaration indent before splitting `<...>` across multiple lines:

```java
public static <K extends Comparable<? super K>, V>
CompletableFuture<ResponsePayload<V>> processRequest(
    HttpClient httpClient,
    RequestContext context,
    @Nullable RetryPolicy retryPolicy,
    Executor executor
) throws
    IOException,
    InterruptedException,
    TimeoutException
{
    var token = context.authToken();
    return execute(httpClient, token, retryPolicy, executor);
}
```

#### Leveraging Flat N-ary `BINARY_EXPR` CST Nodes
`crates/syntax` already parses contiguous same-precedence binary expressions (`a + b - c`, `c1 && c2 && c3`, `"x=" + a + b`) as flat N-ary `BINARY_EXPR` nodes (`e0 op1 e1 op2 e2 ...`). This directly simplifies `Doc` lowering:
- No deep binary-tree recursion during formatting.
- Boolean conditions (`&&`, `||`) wrap `e0` in `Fallback(Flat(e0), e0)` so a concise leading predicate stays intact on the `if (` line instead of breaking internally when a later predicate overflows.
- String concatenations and numeric tables can offer both `VERT` (one operand per line) and `Fill` (packed lines) depending on the active `LayoutConfig`.

---

### 3. Lossless Comments, Pragmas, Per-Member Slicing & Range Formatting

#### 3.1 Token-Cursor & Edge-Typed Trivia Weaving (`comments.rs`)
Every CST lowering helper advances a monotonic `TokenCursor` across `crates/syntax` tokens:
1. **Zero lost trivia:** Before emitting any structural token `T`, the weaver consumes all intervening `WHITESPACE` and `COMMENT` (`//...`, `/*...*/`, `/**...*/`, `///...` JEP 467 Markdown doc comments) tokens between `cursor` and `T`.
2. **Separator comment shifting:** Inline comments preceding `,` or `;` (`foo(a /* note */, b)`) stay before `,` in `Flat` mode and shift cleanly after `,` (`a, /* note */`) when `,` terminates a broken line.
3. **Blank-line clamping:** Preserves intentional single blank lines inside method bodies and up to `max_blank_lines` between class members while normalizing inter-member spacing per preset.
4. **Suppression pragmas:** Honors `// @formatter:off` ... `// @formatter:on` (and `// format: off` / `// format: on`) by emitting the enclosed source byte range verbatim as opaque text.

#### 3.2 Syntax-Error Resilience & Token-Conservation Gate
- **Broken CST isolation:** When `parse.errors()` is non-empty:
  - Declarations or statements whose `TextRange` overlaps a syntax error are emitted **verbatim** from the original source text (preserving exact user indentation and tokens), while error-free sibling methods/classes in the same file still format normally.
  - In `--check` / CI mode on unparseable files, `java-fmt-cli` reports a clear syntax diagnostic and exits non-zero without modifying the file on disk.
- **Debug/Test Token-Conservation Invariant:** Every unit, fuzz, and corpus test asserts that re-lexing the formatted output produces an identical non-trivia token stream (modulo allowed import sorting, explicit `--fix-imports` unused-import pruning, or trailing array-initializer comma adjustments).

#### 3.3 Per-Member Formatting & Sub-Millisecond `rangeFormatting`
1. **Per-member arena lifetime:** Compilation units are formatted header-first (`package` + `import` block), followed by each top-level/nested type header and each class/interface/enum/record body member (`METHOD_DECL`, `FIELD_DECL`, `COMPACT_CONSTRUCTOR_DECL`, initializer block) resolved independently in a recycled `DocArena` at its known enclosing indentation level.
2. **LSP `rangeFormatting` & `--lines` / `--offset`:**
   - Intersects the requested byte range(s) with the smallest enclosing format-independent CST units (class members, or block statements within a single method body), resolves only those units at their enclosing indent, and emits minimal line-aligned `TextEdit`s covering only changed ranges.

---

### 4. Formatter-Driven Refactoring (`crates/java-fmt` + `crates/ide`)

While `crates/java-fmt` itself is strictly semantics-preserving, its 2D Pareto resolver computes exact structural layout telemetry that powers user-invoked **Formatter-Driven Refactorings** in `crates/ide` (`textDocument/codeAction`, kind `refactor.extract`):

#### 4.1 Pure Layout Hotspot Attribution in `crates/java-fmt` (`hotspots.rs`)
Without touching `hir`, `java-fmt` exposes an opt-in inspection API over a resolved CST unit:

```rust
pub struct LayoutHotspot {
    pub node_range: TextRange,
    pub kind: HotspotKind,
    /// Overflow columns contributed by this subtree in the winning layout.
    pub overflow_cols: u32,
    /// Number of `KeepTogether` constructs broken inside or directly forced by this subtree.
    pub broken_constructs: u16,
    /// Vertical line span of this subtree at its resolved nesting depth.
    pub line_span: u16,
    pub indent_col: u16,
}

pub enum HotspotKind {
    /// Subexpression causes or forces line overflow (`overflow_badness > 0`).
    LineOverflow,
    /// Single-line `"..."` string literal exceeds `max_width` (or contains embedded `\n` escapes).
    OverflowingStringLiteral,
    /// Nested inline call/constructor/ternary argument forces multi-level staircase breaking.
    DeepInlineExpression,
    /// Multi-statement or deeply broken inline lambda body inside a call/Stream chain.
    HeavyInlineLambda,
}
```

#### 4.2 Semantic Snippet Extraction & Deduplication in `crates/ide`
When the user requests code actions (`textDocument/codeAction`) on a statement or method body—or places the cursor on a `LayoutHotspot`—`crates/ide` combines `java-fmt::analyze_hotspots` with `crates/hir`:

1. **Candidate Identification (Hotspots & Locally Reusable Snippets):**
   - **Single high-cost inline snippet:** A non-trivial argument, receiver sub-chain, ternary branch, or compound condition flagged as a `LayoutHotspot` (e.g., an inline call/expression at indent $\ge 12$ forcing outer `KeepTogether` breaks or line overflow).
   - **Locally repeated inline snippet:** Two or more structurally equivalent inline expressions (`SyntaxNode` token-normalized equivalence verified against `hir` resolution so identifiers resolve to the same symbols) within the same block or statement whose repetition bloats line width or vertical wrapping.
   - **Phase-aware pipeline sub-chains:** When extracting an intermediate receiver prefix from a fluent chain, candidate cut points honor the pipeline `BreakAffinity` (`cost(c, nl)`) & `hir` receiver-`Ty` phase boundaries (`Collection<T>` $\to$ `Stream<T>` $\to$ `Optional<U>` $\to$ `U`), preferring cuts at `BreakAffinity::Prefer` / `Normal` transitions and avoiding awkward cuts across `BreakAffinity::Yield` pairs (e.g. never extracting `someList.stream()` alone when the transformation pipeline `.map(...).filter(...)` is the logical unit).
   - **Heavy inline lambda *(hotspot telemetry in `v0.5.0`; `Extract Method` action in Phase 2)*:** `HeavyInlineLambda` hotspots are reported by `java-fmt` in `v0.5.0`, while multi-statement lambda-to-private-helper-method extraction (requiring captured control-flow & checked-exception `throws` synthesis) is deferred to Phase 2 ([`docs/plans/0014-java-fmt-architecture.md`](../plans/0014-java-fmt-architecture.md) §3.2).
2. **Semantic Safety Gate (`crates/hir`):**
   - Infers the exact `Ty` of the candidate expression (`var` used on `LanguageLevel >= 10` when unambiguous and idiomatic; explicit rendered `Ty` on Java 8–9 or null/poly expressions).
   - Verifies evaluation-order safety: extracting before the enclosing statement (or deduplicating $k \ge 2$ occurrences) is offered as a **Layout-Improving Extract** only when intervening expressions are free of conflicting writes/side effects and the candidate is not guarded by short-circuiting (`&&`, `||`, `?:`) unless extracted inside the guarded branch.
   - Synthesizes a collision-free local identifier from the expression's method/type/field stem (e.g. `requestCallbackState`, `normalizedPath`).
3. **Closed-Loop Formatter Verification ("Does it actually format better?"):**
   - `crates/ide` formats the candidate refactored block in memory with `crates/java-fmt` using the workspace's active `FormatConfig` and compares root `Cost`:
   - The code action is surfaced as a **Formatter-Driven Refactoring** (e.g., *"Extract local variable `callbackState` to simplify formatting"* or *"Extract 2 occurrences of `user.profile().locale()` to local variable `locale`"*) **only when** the refactored code eliminates line overflow or strictly reduces broken `KeepTogether` constructs / staircase depth—and the returned `WorkspaceEdit` is already formatted cleanly by `java-fmt`.

#### 4.3 Inline Long-String Splitting & Multiline Text-Block Conversion (`refactor.rewrite`)
Unbreakable `"..."` string literals are the single most common source of unavoidable `overflow_badness > 0`. While `crates/java-fmt` never rewrites string tokens silently during formatting, `OverflowingStringLiteral` hotspots unlock two semantics-preserving user-invoked `refactor.rewrite` code actions in `crates/ide`:

1. **Split Long String Inline into Multi-Line Constant Concatenation (`"..." + "..."`, Java 8–27):**
   - Splits an overflowing `"..."` literal across natural whitespace/punctuation boundaries—never bisecting escape sequences (`\uXXXX`, `\n`, `\"`, octal escapes) or UTF-16 surrogate pairs—into a multi-line `"part1 " +\n "part2"` binary expression budgeted to `max_width` at the enclosing indentation and formatted via `crates/java-fmt`.
   - Because JLS §15.28 folds constant string concatenations at compile time into a single `CONSTANT_Utf8` pool entry, this refactoring is 100% bytecode-equivalent and valid even inside `@Annotation("...")` values and `case "..."` labels.
2. **Convert Long String Inline to Multiline Text Block (`"""..."""`, `LanguageLevel >= 15`):**
   - **Multi-line payloads (embedded `\n`):** Converts `"SELECT ...\nFROM ...\nWHERE ..."` into an indented `"""\n...\n"""` text block, unescaping `\"` where safe and preserving significant trailing spaces with `\s` (JLS §3.10.6).
   - **Newline-tolerant injected payloads (single-line SQL/JPQL, JSON, XML, HTML, GraphQL):** When a single-line `"..."` literal is identified as a newline-tolerant embedded language (via `@Language(...)`, `// language=...`, or call-site rules from [`docs/plans/language-injections.md`](../plans/language-injections.md) such as `prepareStatement` / `JdbcClient` / `@Query`), pretty-prints the payload itself across **native multi-line breaks** inside `"""..."""` (unescaping `\"` $\to$ `"` and breaking only at structural clause/delimiter/tag boundaries outside inner quoted strings—no `\` continuation escapes needed).
   - **Opaque single-logical-line strings (plain prose / templates where `\n` changes semantics):** Wraps the literal across multiple indented source lines inside `"""..."""` using JLS §3.10.6 **`\<newline>` line-terminator escapes** so the source stays within `max_width` while evaluating to the exact same single-line runtime `String`.

---

### 5. CLI (`crates/java-fmt-cli`), Configuration & LSP Integration

#### 5.1 Single-Binary Multicall Personalities via `argv[0]` Alias Dispatch (`usage-rs` `multicall` + `#[usage(run)]`)
Per [`docs/plans/usage-config-followups.md`](../plans/usage-config-followups.md), `crates/java-fmt-cli` compiles **one** native executable (`java-fmt`) that inspects its invoked command basename (`argv[0]` via `usage::multicall_basename`, stripping `.exe` on Windows):
- **Linux, macOS & Unix:** Drop-in replacements are zero-overhead **symlinks** (`google-java-format -> java-fmt`, `palantir-java-format -> java-fmt`) bundled in `.tar.gz` release archives, Homebrew, and `mise`—or created locally by users via `ln -s java-fmt google-java-format`.
- **Windows:** `.zip` release archives bundle hardlinks/copies (`google-java-format.exe`, `palantir-java-format.exe`) backed by the exact same `argv[0]` dispatch, and `java-fmt <applet> ...` also works directly without links on any OS.

| Invoked Command / Symlink Alias (`argv[0]`) | Default Preset | Supported Flag Surface |
|---|---|---|
| **`java-fmt`** | `pretty` *(or `javafmt.toml`)* | `--style <pretty\|oracle\|google\|aosp\|palantir>`, `--fix-imports`, `--check`, `--write`/`-w`, `--stdin-filepath`, `--lines <A:B>`, `--offset`/`--length`, `--config <PATH>`, `--jobs <N>`, `completion <SHELL>` |
| **`google-java-format`** | `google` (`--aosp` $\to$ `aosp`) | Drop-in GJF CLI compatibility: `-i`/`--replace`, `-n`/`--dry-run`, `--set-exit-if-changed`, `-a`/`--aosp`, `--lines <A:B>`, `--offset <N>`, `--length <N>`, `--AssumeFilename`, `--skip-sorting-imports`, `--skip-removing-unused-imports`, `--skip-javadoc-formatting`, `-` (`stdin`), `@<argfile>` |
| **`palantir-java-format`** | `palantir` | Drop-in PJF CLI compatibility: `--palantir` (default), `--google`, `--aosp`, `-i`/`--replace`, `-n`/`--dry-run`, `--set-exit-if-changed`, `--lines`, `--offset`, `--length`, `--assumes-filename`, `--skip-removing-unused-imports`, `-` (`stdin`), `@<argfile>` |

> **Syntactic Unused-Import Pruning Policy:** `java-fmt` (by default) and LSP `textDocument/formatting` are **strictly non-destructive on imports** (reordering/grouping only, leaving semantic unused-import cleanup to Spec 0012's `source.organizeImports` code action unless `--fix-imports` is passed). Conversely, the drop-in **`google-java-format`** and **`palantir-java-format`** CLI personalities match upstream behavior by pruning syntactically unused imports by default unless `--skip-removing-unused-imports` is passed—retaining wildcard imports, `import module`, static imports, and any imported simple name referenced anywhere in code or Javadoc `{@link}`/`@see` tags so pure sans-IO formatting never requires classpath indexing.

#### 5.2 Configuration (`javafmt.toml` & `.java-analyzer.toml`)
- Standalone projects may place `javafmt.toml` (or `.javafmt.toml`) at the workspace root; `java-analyzer` also accepts `[format]` inside `.java-analyzer.toml` (with `javafmt.toml` taking precedence if both exist, unified via `usage-config`).
- Every configuration selects a base `style` preset (`"pretty"` by default) and may override **layout** axes without exposing micro-formatting spacing/brace toggles:
  ```toml
  style = "pretty" # Baseline preset: "pretty" | "oracle" | "google" | "aosp" | "palantir"

  [layout]
  max_width = 100
  indent_width = 4
  continuation_indent = 4
  chain_indent = 4
  call_args = "unified"             # "unified" | "packed" | "aligned" | "aligned_unified"
  method_params = "unified"         # "unified" | "packed" | "aligned" | "aligned_unified"
  closing_parens = "new_line"       # "new_line" | "same_line"
  method_chains = "dot_aligned"     # "dot_aligned" | "hug" | "consistent"
  lambdas = "hug"                   # "hug" | "break_on_multiline"
  binary_ops = "unified"            # "unified" | "packed" | "aligned"
  ternary = "unified"               # "unified" | "packed" | "aligned"
  javadoc = "preserve"              # "preserve" | "reflow"
  align_trailing_comments = "all"   # "none" | "declarations" | "all"
  import_groups = ["module", "", "static", "", "java.*", "javax.*", "", "*"]
  ```
- LSP `FormattingOptions` (`tabSize`, `insertSpaces`) apply only as a fallback for `indent_width` when neither `javafmt.toml` nor `.java-analyzer.toml` configures formatting.

---

## Verification & Conformance Strategy

1. **Tier 1 — Combinator, Golden Style & Comment Torture Tests (`crates/java-fmt/tests/`):**
   - Resolver unit tests verifying 2D Pareto pruning, linear overflow stability around long literals, `Flat` vs. post-filter edge cases at column `max_width - 2..max_width + 4`, `Fallback`, `ShortLastLine`, and `AlignMark` outlier rejection.
   - Side-by-side snapshot fixtures rendering the *same* Java 8–27 constructs (Streams, nested lambdas, pattern `switch`, records, annotations, Javadoc, text blocks, comments between every token pair) across `pretty`, `oracle`, `google`, `aosp`, and `palantir`.
2. **Tier 2 — 317,000-File Lossless Token-Conservation & Idempotence Corpus Gate (`xtask` / Dagger):**
   - Run `java-fmt` across the Spec 0024 multi-JDK (`8..=27` + preview) and 12-repo workspace corpus asserting:
     1. Zero panics.
     2. 100% non-trivia token conservation.
     3. 100% idempotence (`fmt(fmt(x)) == fmt(x)`).
3. **Tier 3 — Upstream `google-java-format` & `palantir-java-format` Differential Suite:**
   - Execute `google-java-format` and `palantir-java-format` test-data fixtures against our `google`/`aosp` and `palantir` presets to track agreement percentage and document any intentional layout improvements in a `known-fmt-divergences.toml` ledger.
4. **Tier 4 — Adversarial Scaling & Spec 0018 LSP Benchmarks:**
   - Adversarial nesting benchmark (`x.map(a -> x.map(b -> ...))` at depths `10..100`) verifying sub-second linear/polynomial scaling without exponential blowup.
   - Activate `textDocument/formatting` and `textDocument/rangeFormatting` probes in `cargo xtask bench` (Spec 0018).

---

## Resolved Design Decisions

1. **Separate `pretty` and `oracle` Presets:** `java-fmt` and unconfigured LSP formatting default to **`pretty`** (*Pretty Expressive Java Format*: 100 columns, uniform `4` / `+4` block & continuation indentation, block-dedented closing `);`, `dot_aligned` pipelines with `cost(c, nl)` break affinities and `+4` fallback, hugged call-site lambdas, `KeepTogether` minimal breaks, and trailing-comment alignment), while **`oracle`** remains a distinct preset implementing Sun/Oracle §4.2 `Align` + `+8` right-margin squish fallback, cuddled `);`, and classic Oracle declaration comment alignment.
2. **CLI Drop-In + Style-Guide Fidelity over Bug-for-Bug GJF Overflow Quirks:** `google`/`aosp` and `palantir` guarantee 100% CLI flag compatibility and style-guide fidelity verified against a tracked differential corpus (`known-fmt-divergences.toml`), permitting the 2D Pareto solver to choose non-overflowing layouts where legacy greedy GJF heuristics overflow.
3. **Two-Phase Formatter-Driven Refactoring:** `v0.5.0` ships `LayoutHotspot` attribution in `crates/java-fmt` together with local variable extraction / duplicate inline-snippet deduplication (`refactor.extract`, respecting `cost(c, nl)` pipeline break-affinity boundaries) and inline long-string splitting / `"""..."""` text-block conversion (`refactor.rewrite`) in `crates/ide`; multi-statement inline-lambda-to-helper-method extraction is deferred to Phase 2 ([`0014-java-fmt-architecture.md`](../plans/0014-java-fmt-architecture.md) §3.2).
4. **Non-Destructive Default Imports in `java-fmt` & LSP; Upstream Parity in Drop-In CLIs:** Syntactic unused-import pruning runs by default **only** when invoked as `google-java-format` or `palantir-java-format` (or via `java-fmt --fix-imports`); `java-fmt` and LSP `textDocument/formatting` never delete imports silently.
