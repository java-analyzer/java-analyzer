# Pre-Release Manual Audit & Hand-Coded Validation Gate

Status: Active Release Gate (Blocking **Every** Release `v0.2.0` → `v1.0.0`+)

## Policy

1. **Before Every Release (`v0.2.0`, `v0.3.0`, `v0.4.0`, `v0.5.0`, `v0.6.0`, ...):**
   - **Manual Delta Audit:** The maintainer manually reviews the changes introduced since the previous release tag (`<prev-tag>..HEAD`) to verify architectural clarity, module cohesion, and absence of accidental complexity.
   - **Hand-Coded Feature Litmus Test (Zero AI Coding Involvement):** Before cutting the release tag, the maintainer implements at least one small, genuine feature or enhancement **entirely by hand without AI coding assistance** in the newly added/modified subsystems.
   - **Gate Criterion:** If navigating the crates, understanding invariants, threading types, or adding tests by hand feels opaque, brittle, or friction-heavy, the affected modules must be simplified/refactored before the release is tagged.
2. **Before `v1.0.0`:**
   - In addition to the per-release delta audit and hand-coded feature validation, **no `v1.0.0` release may be cut until the maintainer has completed a full-codebase manual audit** across every crate, CLI/CI script, and editor integration and signed off that the entire system is cleanly maintainable by humans.

Passing automated CI, Clippy, conformance suites, and benchmarks is **necessary** for a release, but **never sufficient** without this human sign-off.

---

## Continuous Maintainability Standards (Enforced Ahead of Each Audit)

To keep hand-coding ergonomic before every release:

1. **Human-Sized, Single-Responsibility Modules**:
   - Aim for ~200–700 lines of production code per file; split multi-thousand-line monoliths into cohesive submodules behind a thin, well-documented `mod.rs` facade.
   - Keep large unit-test suites in dedicated `tests.rs` submodules rather than appending 1,000+ lines of tests to core implementation files.
   - ~~**Pre-`v0.2.0` module-splitting targets**~~ *(Done)*:
     - ~~`crates/hir/src/completion.rs`~~ → split into `crates/hir/src/completion/{mod,matcher,access,expected_ty,members,dot,scope,enclosing,in_scope_types,override_stubs,tests}.rs`
     - ~~`crates/hir/src/lib.rs`~~ → inline unit tests moved into `crates/hir/src/tests.rs`
     - ~~`crates/ide/src/binary.rs`~~ → split into `crates/ide/src/binary/{mod,stub,source_doc,html_doc,tests}.rs`
     - ~~`crates/ide/src/completion/mod.rs`~~ → split into `crates/ide/src/completion/{mod,import_module,type_position,expr_member,type_items}.rs`
     - ~~`crates/java-analyzer/src/server.rs`~~ → split into `crates/java-analyzer/src/server/{mod,state,handlers,code_actions,convert,tests}.rs`
     - ~~`xtask/src/bench/mod.rs`~~ → split into `xtask/src/bench/{mod,runner,ops,env}.rs`
   - **Current `>1,000`-line module-splitting watchlist** *(Pre-`v0.2.0` / Pre-`v1.0.0` audits, `Effort: S` per split)*:
     - `crates/hir/src/workspace.rs` (~1,990 lines, including ~700 lines of inline `#[cfg(test)]` tests → split `tests.rs` + layout/dependency submodules)
     - `crates/hir/src/resolve/mod.rs` (~1,435 lines → extract expression/type/import resolution helpers into submodules)
     - `crates/hir/src/scope.rs` (~1,400 lines), `crates/hir/src/item_tree.rs` (~1,400 lines, including ~370 lines of inline tests), `crates/hir/src/symbols.rs` (~1,365 lines), `crates/hir/src/hierarchy.rs` (~1,240 lines, including inline tests), and `crates/hir/src/infer/call.rs` (~1,190 lines)
     - `crates/java-analyzer/src/classpath_loader/cache.rs` (~1,025 lines, added in Spec 0015 Phase 1 → split Maven POM closure vs. local cache layout scanners)
     - `xtask/src/report.rs` (~1,475 lines) and `xtask/src/conformance.rs` (~1,115 lines)
2. **Explicit Top-Down Orientation**:
   - Each crate `lib.rs` / subsystem `mod.rs` should state its responsibility, key invariants (e.g. Salsa early-cutoff rules, `VisibleScope` isolation, UTF-16 boundary conversion), and where to look when adding a new capability.
   - Zero duplicated resolution or generic-substitution logic between `hir` and `ide`.
3. **Plain, Direct Rust & TypeScript**:
   - Prefer explicit structs, enums, and pure functions over clever macros, deep trait towers, or implicit state.

---

## Effort Scale & Release Audit Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Release Gate | Milestone Specs (`<prev-tag>..HEAD`) | Audit + Litmus Effort | Primary Subsystems Audited | Candidate Hand-Coded Litmus Ideas |
|--------------|--------------------------------------|-----------------------|----------------------------|-----------------------------------|
| **`v0.2.0`** | `0010`, `0011`, `0015-P1`, `0019`, `0023`–`0025` (+ Tier 2 manifests & `usage-config`) | `M` *(~1–2d delta audit + `XS–S` ~0.5–1d litmus)* | `crates/hir/src/{completion,search}`, `crates/ide/src/{completion,references,rename,workspace_symbols}`, `crates/java-analyzer/src/{classpath_loader,workspace_config}`, `.dagger/`, `xtask/` | Postfix completion (`expr.var` / `expr.nn`), override-family `check_rename_collision`, or exit-point highlighting ([0011-references-and-rename-followups.md](0011-references-and-rename-followups.md)) |
| **`v0.3.0`** | `0012`, `0020B`, `0021-P2` | `M` *(~1–2d audit + `XS–S` litmus)* | `crates/hir/src/{infer,ty}`, `crates/ide/src/{diagnostics,diag_snapshot}`, `crates/java-analyzer/src/server/code_actions.rs` | Focused semantic inspection or quick-fix code action |
| **`v0.4.0`** | `0013` | `S–M` *(~1–1.5d audit + `XS–S` litmus)* | `crates/ide/` (`signature_help`, `inlay_hints`, `semantic_tokens`, `folding_ranges`), `crates/java-analyzer/src/server/` | Inlay hint kind or folding range rule |
| **`v0.5.0`** | `0014` | `M–L` *(~2–3d audit + `XS–S` litmus)* | `crates/java-fmt`, `crates/java-fmt-cli`, `crates/ide` formatting/hotspot actions | `java-fmt` formatting rule, CLI flag, or `.editorconfig` geometry fallback ([0014-java-fmt-architecture.md](0014-java-fmt-architecture.md)) |
| **`v0.6.0`** | `0015-P2/P3`, `0016` | `M` *(~1.5–2d audit + `XS–S` litmus)* | `crates/java-analyzer/src/{server,classpath_loader,configure.rs}`, `editors/{zed,vscode,nvim,helix}` | Build-tool detector tweak, Layer 1 `injections.scm` ([language-injections.md](language-injections.md)), or `configure --import` slice ([editor-conflict-and-migration.md](editor-conflict-and-migration.md)) |
| **`v1.0.0`** | Full-codebase end-to-end audit ([ROADMAP.md](../ROADMAP.md)) | `XL` *(~1–2 weeks)* | Every crate (`syntax`, `hir`, `ide`, `java-analyzer`, `java-fmt*`), `xtask/`, `.dagger/`, `editors/`, CI/release workflows | End-to-end feature validation across crates + explicit maintainer sign-off |

---

## Per-Release Sign-Off Log & Candidate Hand-Coded Litmus Ideas

*(Candidate ideas below are optional suggestions — the maintainer picks any small feature they want to build by hand.)*

- [ ] **`v0.2.0` (`0010`, `0011`, `0015-P1`, `0019`, `0023`–`0025`)** — `Effort: M` (~1–2d delta audit + `XS–S` litmus) — e.g. a postfix completion like `expr.var` / `expr.nn` in `ide::completion`, override-family `check_rename_collision`, or control-flow exit-point highlighting in `textDocument/documentHighlight` per [0011-references-and-rename-followups.md](0011-references-and-rename-followups.md)
- [ ] **`v0.3.0` (`0012`, `0020B`, `0021-P2`)** — `Effort: M` (~1–2d audit + `XS–S` litmus) — e.g. a focused semantic inspection or quick-fix code action
- [ ] **`v0.4.0` (`0013`)** — `Effort: S–M` (~1–1.5d audit + `XS–S` litmus) — e.g. an inlay hint kind or folding range rule
- [ ] **`v0.5.0` (`0014`)** — `Effort: M–L` (~2–3d audit + `XS–S` litmus) — e.g. a `java-fmt` formatting rule, CLI flag, or `.editorconfig` geometry fallback per [0014-java-fmt-architecture.md](0014-java-fmt-architecture.md)
- [ ] **`v0.6.0` (`0015-P2/P3`, `0016`)** — `Effort: M` (~1.5–2d audit + `XS–S` litmus) — e.g. a build-tool detector tweak, Layer 1 `injections.scm` per [language-injections.md](language-injections.md), or a `configure --import` slice per [editor-conflict-and-migration.md](editor-conflict-and-migration.md)
- [ ] **`v1.0.0` Full-Codebase Audit** — `Effort: XL` (~1–2 weeks) — Complete end-to-end manual audit across `crates/syntax`, `crates/hir`, `crates/ide`, `crates/java-analyzer`, `crates/java-fmt*`, `xtask/`, `.dagger/`, `editors/`, and CI/release workflows + hand-coded validation + explicit maintainer sign-off
