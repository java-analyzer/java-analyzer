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
   - **Pre-`v0.2.0` module-splitting targets** *(Done)*:
     - ~~`crates/hir/src/completion.rs`~~ → split into `crates/hir/src/completion/{mod,matcher,access,expected_ty,members,dot,scope,enclosing,in_scope_types,override_stubs,tests}.rs`
     - ~~`crates/hir/src/lib.rs`~~ → inline unit tests moved into `crates/hir/src/tests.rs`
     - ~~`crates/ide/src/binary.rs`~~ → split into `crates/ide/src/binary/{mod,stub,source_doc,html_doc,tests}.rs`
     - ~~`crates/ide/src/completion/mod.rs`~~ → split into `crates/ide/src/completion/{mod,import_module,type_position,expr_member,type_items}.rs`
     - ~~`crates/java-analyzer/src/server.rs`~~ → split into `crates/java-analyzer/src/server/{mod,state,handlers,code_actions,convert,tests}.rs`
     - ~~`xtask/src/bench/mod.rs`~~ → split into `xtask/src/bench/{mod,runner,ops,env}.rs`
2. **Explicit Top-Down Orientation**:
   - Each crate `lib.rs` / subsystem `mod.rs` should state its responsibility, key invariants (e.g. Salsa early-cutoff rules, `VisibleScope` isolation, UTF-16 boundary conversion), and where to look when adding a new capability.
   - Zero duplicated resolution or generic-substitution logic between `hir` and `ide`.
3. **Plain, Direct Rust & TypeScript**:
   - Prefer explicit structs, enums, and pure functions over clever macros, deep trait towers, or implicit state.

---

## Per-Release Sign-Off Log & Candidate Hand-Coded Litmus Ideas

*(Candidate ideas below are optional suggestions — the maintainer picks any small feature they want to build by hand.)*

- [ ] **`v0.2.0` (`0010`, `0011`, `0019`)** — Delta audit + hand-coded feature (e.g. a postfix completion like `expr.var` / `expr.nn` in `ide::completion`, or `textDocument/documentHighlight`)
- [ ] **`v0.3.0` (`0012`, `0020B`, `0021-P2`)** — Delta audit + hand-coded feature (e.g. a focused semantic inspection or quick-fix code action)
- [ ] **`v0.4.0` (`0013`)** — Delta audit + hand-coded feature (e.g. an inlay hint kind or folding range rule)
- [ ] **`v0.5.0` (`0014`)** — Delta audit + hand-coded feature (e.g. a `java-fmt` formatting rule or CLI flag)
- [ ] **`v0.6.0` (`0015`, `0016`)** — Delta audit + hand-coded feature (e.g. a build-tool detector tweak or client polish)
- [ ] **`v1.0.0` Full-Codebase Audit** — Complete end-to-end manual audit across `crates/syntax`, `crates/hir`, `crates/ide`, `crates/java-analyzer`, `crates/java-fmt*`, `xtask/`, `.dagger/`, and `editors/` + hand-coded validation + explicit maintainer sign-off
