# Spec 0019: Statically Generated GitHub Pages Site & Documentation

Status: Accepted

## Motivation

A developer hearing about `java-analyzer` for the first time — or clicking a link shared by a colleague — currently lands on a raw GitHub repository where installation instructions, editor setup, benchmarks, and design notes are scattered across standalone Markdown files. That creates unnecessary friction at the exact moment someone is deciding whether to try a new Java LSP:

- **No clear front door for adoption:** Newcomers need an immediate, honest overview of what `java-analyzer` is, why they would consider it over heavyweight JVM-based Java LSPs, and how to start using it in their editor.
- **No structured end-user documentation:** Once installed, users need well-organized documentation that separates hands-on tutorials, task-focused how-to guides, accurate CLI/config/LSP references, and conceptual explanations (following [Diátaxis](https://diataxis.fr/)).
- **No unified home for contributors and live reports:** Contributors and power users should be able to browse the roadmap, design specifications, parser conformance results, and interactive benchmark visualizations on the web — published automatically from canonical repository files with zero manual duplication.

This spec defines the architecture, information design, and publishing pipeline for a statically generated project website and documentation portal deployed to GitHub Pages. It is intended to be implemented once the initial round of core LSP functionality is largely complete, documenting what users can actually use at launch (with an honest pointer to the Roadmap for what comes next, and zero speculative promises).

---

## Goals

1. **Dedicated First-Glance Landing Page (`index.mdx`)**:
   - Standalone splash structure (separate from the Diátaxis docs sidebar), geared toward developers interested in or stumbling upon a Java Language Server Protocol implementation. Three things must be unmistakable at first glance:
     1. **What it is**: A fast, lightweight Java Language Server written in Rust (`rowan` lossless CST + `salsa` incremental queries), with primary CTA (**Start Using It**) and secondary CTA (**See Benchmarks** / **GitHub**).
     2. **Why you would consider it**: Native speed, low memory footprint (backed by real benchmark data and an embedded light/dark SVG chart), zero-config workspace discovery across plain folders and standard Java build tools (Maven, Gradle, Ant+Ivy, JPMS), modern Java grammar support, and an honest summary of shipped capabilities.
     3. **How you can start using it**: Copyable install command and tabbed editor setup snippets (**Zed**, **VSCode**, **Neovim**, **Helix**, **Emacs**), leading directly into the First Project Tutorial and Diátaxis documentation entry cards.
2. **Diátaxis End-User Documentation ([diataxis.fr](https://diataxis.fr/))**:
   - Strictly grounded in shipped, verifiable capabilities (never speculative future features):
     - **Tutorials** *(learning-oriented)*: Hands-on, step-by-step lessons (e.g. installing `java-analyzer` and analyzing a first zero-config Java project; working with a multi-module build-tool workspace).
     - **How-to Guides** *(task-oriented)*: Focused practical recipes — configuring editors (Zed, VSCode, Neovim, Helix, Emacs), customizing source roots/JDKs/dependencies with `.java-analyzer.toml`, and diagnosing workspace layout with `java-analyzer inspect` / `configure`.
     - **Reference** *(information-oriented)*: Authoritative technical lookup — `.java-analyzer.toml` schema, CLI commands & flags, shipped LSP capabilities & editor settings matrix, Java LSP ecosystem comparison (`docs/comparison.md`), Java parser conformance (`CONFORMANCE.md`), and LSP benchmarks (`BENCHMARKS.md`, `charts/*.svg`, and hosted interactive Vega-Lite report at `/benchmarks/report/`).
     - **Explanation** *(understanding-oriented)*: Conceptual deep-dives — why a native Rust Java LSP, how zero-config workspace & binary classpath discovery work, and the 4-layer `rowan` + `salsa` architecture.
3. **Dedicated Contributors Section (Also Following Diátaxis)**:
   - Clearly separated from end-user docs so users never trip over internal contributor concerns, while organizing contributor material along the same **[Diátaxis](https://diataxis.fr/) quadrants** to the extent possible:
     - **Tutorials** *(learning-oriented)*: Setting up the toolchain (`mise`, `jj`, Rust) and walking through a first end-to-end contribution with TDD and the verification gate.
     - **How-to Guides** *(task-oriented)*: Practical contributor recipes — proposing & landing a feature spec, and running the `xtask` conformance & LSP benchmark suites.
     - **Reference** *(information-oriented)*: Authoritative technical lookup — the **Crate & Module Map** (`contributors/reference/crate-map.md`, covering every acronym/abbreviation, module scope/role, crate relationships, and low-to-high layered groupings), the auto-synced **Roadmap** (`docs/ROADMAP.md`), and the browsable **Specifications** library (`docs/specs/*.md`).
     - **Explanation** *(understanding-oriented)*: Contributor design rationale & invariants (strict 4-layer crate boundaries, Salsa early-cutoff discipline, lossless CST design, and spec-driven development).
4. **Single Source of Truth (No Drifting Copies)**:
   - Canonical repo documents (`docs/ROADMAP.md`, `docs/comparison.md`, `docs/specs/*.md`, `CONFORMANCE.md`, `BENCHMARKS.md`, `charts/*.svg`, and `results.json`) remain authoritative in Git and are ingested/transformed automatically at site build time into gitignored build inputs.
5. **Zero-Friction Local Dev & CI Deployment**:
   - Local `mise` tasks (`site-install`, `site-sync`, `site-dev`, `site-build`, `site-check`) for live preview, static production build, and broken-link/asset validation.
   - Canonical public URL at **`https://java-analyzer.github.io/`** (`SITE_URL=https://java-analyzer.github.io`, `SITE_BASE=/`) hosted under the `java-analyzer` GitHub organization (`java-analyzer/java-analyzer.github.io`), while keeping `SITE_URL` / `SITE_BASE` env-configurable so subpath previews and future custom domains work without structural changes.
   - GitHub Actions workflow (`.github/workflows/pages.yml`) that validates builds on PRs and publishes the built static site automatically on pushes to `main`.
6. **Simple, Maintainable Web Stack**:
   - Standardize on **Astro + Starlight** defaults (built-in Pagefind search, light/dark toggle, keyboard navigation, Shiki syntax highlighting, and `<Tabs>`/`<Card>` components) plus a single Mermaid plugin for `docs/ROADMAP.md` and architecture diagrams.
   - Strictly isolated from the Rust Cargo workspace (`site/` directory) so `cargo test` and `cargo clippy` remain fast and unaffected.

---

## Non-goals (for this spec)

- Dynamic server-side rendering, databases, or user accounts.
- Analytics and tracking (deferred until after launch when needed to measure usage and optimize SEO; static SEO basics like `<meta>` tags, canonical URLs, and `sitemap.xml` are included out of the box via Astro + Starlight).
- Replacing `README.md`, `BENCHMARKS.md`, or `CONFORMANCE.md` in the repository root (those remain first-class for GitHub repository visitors).
- Publishing `cargo doc` rustdoc API pages (`/api/`) in v1 (deferred as a follow-up CI step).
- Versioned multi-release docs (e.g. `v0.1` vs `v0.2` switcher) until `java-analyzer` begins cutting stable semver releases.
- Writing speculative documentation for unimplemented features.

---

## Resolved Design Decisions

1. **Static Site Generator:** **Astro + Starlight** (with Starlight's out-of-the-box defaults including Pagefind search, light/dark toggle, keyboard navigation, and Shiki highlighting, plus a Mermaid plugin). Reuses `node = "lts"` already pinned in `mise.toml`.
2. **Hosting URL / Domain:** **`https://java-analyzer.github.io/`** under the `java-analyzer` GitHub organization (`java-analyzer/java-analyzer.github.io`, `SITE_BASE=/`), with `SITE_URL` and `SITE_BASE` kept environment-driven so subpath previews or a future custom domain require zero structural changes.
3. **Interactive Vega-Lite Benchmark Report:** **Included** — check in `results.json` so CI regenerates and publishes the interactive Vega-Lite `report.html` at `/benchmarks/report/` alongside `BENCHMARKS.md` and `charts/*.svg`.
4. **Rustdoc (`/api/`):** **Deferred** — out of scope for v1; can be added as a follow-up step in the same Pages workflow later.

---

## Architecture & Site Structure

### 1. Directory Layout (`site/`, isolated from Cargo workspace)

```text
site/
├── package.json                  # Astro + Starlight + Mermaid plugin
├── astro.config.mjs              # Env-driven SITE_URL/SITE_BASE, Starlight sidebar
├── scripts/
│   └── sync-docs.mjs             # Deterministic pre-build sync from canonical repo files
├── public/
│   ├── favicon.svg               # Project icon
│   ├── charts/                   # Synced (gitignored) from root charts/*.svg
│   └── benchmarks/report/        # Synced (gitignored) interactive Vega-Lite HTML report
└── src/
    ├── styles/                   # Minimal accessible overrides (e.g. wide benchmark tables)
    └── content/docs/
        ├── index.mdx             # Splash landing page (What · Why · How to start)
        ├── tutorials/            # Diátaxis: Learning-oriented
        │   ├── first-project.md
        │   └── multi-module.md
        ├── how-to/               # Diátaxis: Task-oriented
        │   ├── editors.md
        │   ├── configure-workspace.md
        │   └── troubleshoot.md
        ├── reference/            # Diátaxis: Information-oriented
        │   ├── configuration.md
        │   ├── cli.md
        │   ├── lsp-capabilities.md
        │   ├── comparison.md     # Synced (gitignored) from docs/comparison.md
        │   ├── conformance.md    # Synced (gitignored) from CONFORMANCE.md
        │   └── benchmarks.md     # Synced (gitignored) from BENCHMARKS.md
        ├── explanation/          # Diátaxis: Understanding-oriented
        │   ├── why-java-analyzer.md
        │   ├── workspace-model.md
        │   └── architecture.md
        └── contributors/         # Contributors section (also structured via Diátaxis)
            ├── tutorials/
            │   └── first-contribution.md
            ├── how-to/
            │   ├── propose-a-spec.md
            │   └── benchmarking.md
            ├── reference/
            │   ├── crate-map.md  # Crate & module map (acronyms, roles, low-to-high layers)
            │   ├── roadmap.md    # Synced (gitignored) from docs/ROADMAP.md
            │   └── specs/        # Synced (gitignored) from docs/specs/*.md + generated index
            └── explanation/
                └── design-invariants.md
```

Synced files (`src/content/docs/contributors/reference/specs/`, `src/content/docs/contributors/reference/roadmap.md`, `src/content/docs/reference/comparison.md`, `src/content/docs/reference/benchmarks.md`, `src/content/docs/reference/conformance.md`, `public/charts/`, `public/benchmarks/`) are **generated at build time and gitignored** so the repo never carries duplicate copies.

### 2. Content Sync & Link-Rewriting Contract (`site/scripts/sync-docs.mjs`)

The pre-build sync script must be deterministic, idempotent, and zero-dependency (Node ESM `node:fs`/`node:path`):

1. **Frontmatter injection**: Extract the leading `# Title` from synced Markdown files (`docs/specs/*.md`, `docs/ROADMAP.md`, `docs/comparison.md`, `BENCHMARKS.md`, `CONFORMANCE.md`) into YAML frontmatter (`title`, `description`, and sidebar status badge for specs), stripping the duplicate H1.
2. **GitHub Alert compatibility**: Convert GitHub-flavored admonitions (`> [!NOTE]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!TIP]`) into Starlight aside syntax (`:::note`, `:::caution`, `:::tip`).
3. **Link & asset rewriting**:
   - Rewrite `charts/<name>.svg` references in `BENCHMARKS.md` to respect `SITE_BASE`.
   - Rewrite inter-spec links (`0004-*.md`, `docs/specs/...`) to site routes and deferred `plans/*.md` links to GitHub blob URLs.
4. **Interactive Benchmark Report**:
   - Regenerate (via `cargo xtask bench-plot --out html` from checked-in `results.json`) or copy `report.html` into `site/public/benchmarks/report/index.html` and link it prominently from `reference/benchmarks.md`.

### 3. Contributor Crate & Module Map Content (`contributors/reference/crate-map.md`)

`site/src/content/docs/contributors/reference/crate-map.md` provides an authoritative map of the codebase for contributors, structured into four parts:

1. **Acronyms & Naming Glossary**:
   - **`CST`** (*Concrete Syntax Tree* — lossless `rowan` Red/Green tree vs. trivia-dropping *AST*), **`hir`** (*High-level Intermediate Representation*), **`ty`** (*Type* representation & algebra), **`infer`** (bidirectional type *Inference*), **`sam`** (*Single Abstract Method* on `@FunctionalInterface`, JLS §9.8), **`AstId`** (*AST Identifier* decoupling position-independent `FileItemTree` from `AstIdMap` byte ranges for Salsa early-cutoff), **`FQN`** (*Fully Qualified Name*), **`JPMS`** (*Java Platform Module System*), **`MR-JAR`** (*Multi-Release Java Archive*, JEP 238), **`jimage`** (*JDK 9+ Modular Image* at `lib/modules`), **`ide`** (*Integrated Development Environment* sans-IO API layer), **`LSP`** (*Language Server Protocol*), **`VFS`** (*Virtual File System* open-buffer overlay), **`xtask`** (Cargo *Xternal Task* automation), **`jtreg`** (*Java Test Regression* harness), and **`RSS`** (*Resident Set Size* memory footprint).
2. **Low-to-High Layered Grouping & Crate Dependency Diagram** (Mermaid `flowchart TD` enforcing strict upward-only dependencies and Tier-4-only IO):
   - **Tier 1 — Low-Level Syntax Foundation (Pure, Sans-IO, Salsa-Free)**:
     - **`crates/syntax`** (depends *only* on `rowan`): `lib.rs`, `syntax_kind.rs`, `language_level.rs` (Java 8–27 + preview gates), `lexer.rs`, `parser/{mod,tree_builder,lookahead,grammar,statements,expressions}.rs`, and `ext.rs`.
   - **Tier 2 — Mid/Low-Level Semantic & Incremental Engine (Pure, Sans-IO, Salsa-Backed)**:
     - **`crates/hir`** (*High-level Intermediate Representation*, depends on `syntax` + `salsa` + `ristretto_classfile`), subdivided into:
       - **Tier 2A — Structural, Module & Bytecode Indexes** *(position-independent, cached across body edits)*: `lib.rs` (`RootDatabase`, `SourceDatabase`, `DefDatabase`), `workspace.rs` (`WorkspaceLayout`, `ModuleId`, `SourceRoot`, `RootScope`), `item_tree.rs` (`FileItemTree` + `AstIdMap` early-cutoff barrier), `symbols.rs` (`ModuleIndex`, `WorkspaceIndex`, JSpecify `NullnessScope`, Valhalla `TypeIdentity`), `classfile/{mod,signature,annotations}.rs` (`.class` bytecode decoder), `classpath.rs` (`ClasspathIndex`, MR-JAR selector), `scope.rs` (`VisibleScope` module/JPMS/MR-JAR visibility), and `hierarchy.rs` (`WorkspaceHierarchyIndex`, supertypes/subtypes, `@Override`).
       - **Tier 2B — Type System, Name Resolution & Expression Inference** *(on-demand semantic queries)*: `ty/{mod,parse,scope,subtype}.rs` (`Ty` IR, generic `Substitution`, subtyping), `resolve/{mod,lexical,member,overload}.rs` (lexical/import/member lookup & JLS §15.12.2 3-phase overload resolution), `infer/{mod,scope,call,sam}.rs` (bidirectional expression/`var`/diamond/lambda inference), and `test_fixture.rs`.
   - **Tier 3 — High-Level Editor Feature Facade (Pure, Sans-IO, Protocol-Agnostic)**:
     - **`crates/ide`** (depends on `hir` + `syntax` + `line-index`; zero `lsp-types` or disk IO): `lib.rs` (`AnalysisHost` writer & `Analysis` snapshot), `navigation.rs`, `hover.rs`, `document_symbols.rs`, `diagnostics.rs`, `diag_snapshot.rs`, and `binary.rs` (`.class` stub synthesis & Javadoc extraction). *(Planned in `v0.5`: **`crates/java-fmt`**, pure CST formatter library depending only on `syntax`.)*
   - **Tier 4 — Outermost Boundary: Protocol, Filesystem IO, Clients & Automation**:
     - **4A — `crates/java-analyzer`** (production binary; depends **only** on `ide`, never directly on `hir` or `syntax`; owns all disk/env/`stdio` IO): `main.rs` & `cli.rs` (`usage-rs` CLI & shell completions), `server.rs` (`GlobalState`, O(1) `Arc` snapshots, worker pool, VFS, JSON-RPC dispatch), `convert.rs` (`Uri` ↔ `PathBuf`, UTF-8 ↔ UTF-16 `LineIndex`), `workspace_config/{mod,maven,gradle,ant_ivy,toml_config,jdk,scan,xml,versions}.rs`, `classpath_loader/{mod,jdk,jimage,archive}.rs` & `jimage.rs`, `inspect.rs`, and `configure.rs`. *(Planned in `v0.5`: **`crates/java-fmt-cli`**.)*
     - **4B — `xtask/`** (out-of-band Rust dev automation): `cli.rs`, `conformance.rs`, `jtreg.rs`, `isolate.rs`, `diag_conformance.rs`, `bench/{mod,client,probes,rss,synth,report,charts,html}.rs`, `report.rs`, `release_prep.rs`, and `dist.rs`.
     - **4C — `editors/`** (thin editor clients): `editors/zed` (Rust/WASM), `editors/vscode` (TypeScript/VSIX), `editors/nvim` (Lua), and `editors/helix` (TOML).
3. **Inter-Crate Boundary Invariants**: Explicit summary of why `java-analyzer → ide → hir → syntax` is one-way, why `FileItemTree` forbids `TextRange`s, and why `ide` stays `lsp-types`-free.
4. **"Where Does My Change Belong?" Routing Guide**: Task-to-tier lookup table mapping grammar/recovery edits (Tier 1), type/bytecode/resolution rules (Tier 2), editor features/wording (Tier 3), LSP/config/disk loaders (Tier 4A), and benchmarks/packaging (Tier 4B).

### 4. `mise.toml` Tasks

- `mise run site-install` — `npm --prefix site ci`
- `mise run site-sync` — `node site/scripts/sync-docs.mjs`
- `mise run site-dev` — run `site-sync` and start Astro dev server
- `mise run site-build` — run `site-sync` and build production static output in `site/dist/` (defaults to `SITE_URL=https://java-analyzer.github.io` and `SITE_BASE=/`)
- `mise run site-check` — build and verify `site/dist/index.html`, all expected routes, SVG assets, and zero broken internal links (checking both root `SITE_BASE=/` and subpath `SITE_BASE=/java-analyzer`)

### 5. GitHub Actions Deployment (`.github/workflows/pages.yml`)

- **Repositories**: Site source (`site/`), canonical docs, and the build workflow live in **`java-analyzer/java-analyzer`**; the built static output (`site/dist/`) is published to the companion **`java-analyzer/java-analyzer.github.io`** repository so GitHub Pages serves it at the root **`https://java-analyzer.github.io/`** (`SITE_BASE=/`).
- **Triggers**: `push` to `main`, `pull_request` targeting `main` (build + link check only, no deploy), and `workflow_dispatch`.
- **Concurrency**: `group: pages`, `cancel-in-progress: false`.
- **Steps**: Checkout → setup Node LTS (matching `mise.toml` with npm cache) → `npm --prefix site ci` → generate interactive benchmark report (`cargo xtask bench-plot --out html` from checked-in `results.json`) → `SITE_URL=https://java-analyzer.github.io` `SITE_BASE=/` sync & build → link/asset check → push `site/dist/` (with `.nojekyll`) to `java-analyzer/java-analyzer.github.io` via an SSH deploy key (`PAGES_DEPLOY_KEY`) on `main`.

---

## Verification & Acceptance Criteria (When Implemented)

1. **Local build & smoke test (`AGENTS.md` Rule 7)**:
   - `mise run site-build` and `mise run site-check` succeed cleanly from a fresh checkout and produce `site/dist/index.html` plus all expected sections (`tutorials`, `how-to`, `reference`, `explanation`, `contributors`) and `/benchmarks/report/index.html` with zero broken internal links or missing SVG assets (including under a non-root `SITE_BASE`).
2. **Single source of truth & idempotency**:
   - Running `mise run site-sync` twice produces byte-identical output and `jj status` shows zero untracked generated files.
   - Updating a spec in `docs/specs/` or `BENCHMARKS.md` / `CONFORMANCE.md` automatically reflects in `site/dist/` without editing files under `site/src/content/docs/`.
3. **Workspace isolation**:
   - `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace --all-targets` continue to pass with zero regressions.
4. **Honesty & visual sanity**:
   - Landing page communicates **what it is**, **why consider it**, and **how to start using it** at first glance, documents only shipped capabilities, and renders cleanly across desktop/mobile viewports and light/dark themes.
