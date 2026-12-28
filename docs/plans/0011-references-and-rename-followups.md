# Plan: Spec 0011 Follow-ups (References, Highlights, Symbols & Rename)

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0011](../specs/0011-references-symbols-and-rename.md) (implemented on `main`). Captures near-term hardening polish and deferred enhancements outside the initial `v0.2.0` Spec 0011 scope, annotated with effort estimates, implementation details, and recommended pairings against remaining specs and milestones in [ROADMAP.md](../ROADMAP.md).

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **Polish: Override-family collision check** | `XS` | Medium | `v0.2.0` | [Spec 0011](../specs/0011-references-symbols-and-rename.md) hardening | Preflight currently inspects only `owner_fqn` |
| ~~**Polish: `comparison.md` status sync**~~ *(Done)* | `XS` | Low–Med | `v0.2.0` | [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) (docs portal) | Synced automatically to GitHub Pages |
| **1. Control-flow exit-point highlighting** | `S` | Medium | `v0.2.0` (or `v0.4.0`) | `v0.2.0` [Human Audit Gate](release-human-audit-gate.md) or Spec 0013 ([ROADMAP.md](../ROADMAP.md)) | Nested lambda / anonymous class boundary scoping |
| **5. Library symbols in `workspace/symbol`** | `S–M` | High | `v0.3.0` – `v0.4.0` | Spec 0013 ([ROADMAP.md](../ROADMAP.md)) or [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phase 2 | Sub-10ms latency & lazy `src.zip`/stub IO |
| **4a. Record accessors & Javadoc links** | `M` | High | `v0.3.0` – `v0.4.0` | Spec 0012 (`v0.3.0`) or Spec 0013 (`v0.4.0`, [ROADMAP.md](../ROADMAP.md)) | Keeping Javadoc updates strictly semantic |
| **3. Package rename & directory moves** | `M–L` | Medium | `v0.6.0` or Post-`1.0` | [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phase 3 + `workspace/willRenameFiles` | Multi-`SourceRoot` moves & mandatory `RenameFile` |
| **4b. JavaBean, `*Test` & textual renames** | `L` | Low–Med | Post-`1.0` | Post-`1.0` `refactor.*` ([comparison.md](../comparison.md)) | No standard LSP pre-rename options dialog |
| **6. Post-edit in-place rename `codeAction`** | `L` | High | `v0.3.0+` or `v0.6.0` | Spec 0012 (`v0.3.0`) + Spec 0016 (`v0.6.0`, [ROADMAP.md](../ROADMAP.md)) | Prior-declaration baseline & broken-ref search |
| **2. Binary `.class` / JAR reference scanning** | `L–XL` | Low–Med | `v0.6.0` or Post-`1.0` | [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phases 2–3 + Spec 0016 ([ROADMAP.md](../ROADMAP.md)) | Startup RAM/CPU regression risk & line mapping |

---

## Near-Term `v0.2.0` Polish (Shipped Spec 0011 Hardening)

- **Override-family `check_rename_collision` coverage** — `Effort: XS` | `Value: Medium` | `Target Milestone: v0.2.0` | `Pairing:` [Spec 0011](../specs/0011-references-symbols-and-rename.md)
  - In `crates/hir/src/search/mod.rs` (`check_rename_collision`), the `MemberKind::Method` branch currently checks for conflicting method signatures only on `owner_fqn`. Extend it to inspect every workspace supertype and subtype in the method's `override_family` (e.g., reject renaming `Base.foo()` to `bar()` when `Sub extends Base` already declares `Sub.bar()`).
- ~~**Comparison matrix status sync**~~ *(Done)* — `Effort: XS` | `Value: Low–Medium` | `Target Milestone: v0.2.0` | `Pairing:` [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)
  - Updated the `Planned (v0.2 · Spec 0011)` rows in [docs/comparison.md](../comparison.md) (`workspace/symbol`, `textDocument/references`, `textDocument/documentHighlight`, `prepareRename` + `rename`) — along with shipped Spec 0010 completion, Spec 0004 quick-fix, and Spec 0015 Phase 1 rows — to reflect `main`.

---

## 1. Control-Flow Exit-Point Highlighting (`textDocument/documentHighlight`)

**Effort:** `S` | **Est. Scope:** ~0.5–1 day | **Value:** Medium | **Target Milestone:** `v0.2.0` (or `v0.4.0`) | **Recommended Pairing:** `v0.2.0` [Human Audit Gate](release-human-audit-gate.md) or Spec 0013 (*Rich Editor Ergonomics*, `v0.4.0` in [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - When the cursor is on `return`, `throw`, `yield` (switch expression), or a method/lambda return type, highlight all matching exit sites within the enclosing callable or switch expression.
- **Implementation Details & Touchpoints:**
  - Add `HighlightKind::Text` to `crates/ide/src/references.rs` and map it to `DocumentHighlightKind::TEXT` in `crates/java-analyzer/src/server/convert.rs` (`to_lsp_document_highlight`).
  - In `crates/hir/src/search/references.rs` (`document_highlights`), when the cursor token is `RETURN_KW`, `THROW_KW`, `YIELD_KW`, or inside a `METHOD_DECL` return-type subtree, walk the nearest enclosing callable (`METHOD_DECL`, `CONSTRUCTOR_DECL`, `LAMBDA_EXPR`) to collect matching exit keywords (`RETURN_STMT`, `THROW_STMT`, and `YIELD_STMT` for switch expressions).
  - Stop traversal at nested `LAMBDA_EXPR`, local classes, and anonymous `NEW_EXPR` (`CLASS_BODY`) boundaries so inner exit points never bleed into the outer callable.
- **Constraints & Pairing Rationale:**
  - Pure single-file CST walk with zero Salsa index or LSP capability changes.
  - [release-human-audit-gate.md](release-human-audit-gate.md) currently lists `textDocument/documentHighlight` as a candidate `v0.2.0` hand-coded litmus feature, which is already implemented — this ~150-LoC follow-up is an ideal replacement candidate for the maintainer's `v0.2.0` hand-coded validation. Otherwise batch naturally with Spec 0013 editor ergonomics (`v0.4.0`).

## 2. Binary `.class` / JAR Reference Scanning

**Effort:** `L–XL` | **Est. Scope:** ~5–8 days | **Value:** Low–Medium | **Target Milestone:** `v0.6.0` or Post-`1.0` | **Recommended Pairing:** [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phases 2–3 (`binary_view` & opt-in `-sources.jar` fetch) + Spec 0016 (`$/progress` & cancellation, [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - Extend reference search to scan method-body constant-pool/instruction references inside dependency JARs and map hits back to `*-sources.jar`, synthesized stubs, or bytecode views.
- **Implementation Details & Touchpoints:**
  - Keep startup `parse_class_bytes` in `crates/hir/src/classfile/mod.rs` header-only (still skipping `Code` attributes and private/anonymous/synthetic classes during eager indexing) so [Spec 0018](../specs/0018-lsp-benchmark-suite.md) startup time and memory budgets never regress.
  - Add a pure byte-slice reference extractor in `crates/hir/src/classfile/` using `ristretto_classfile` to inspect `ConstantPool` entries (`Class`, `FieldRef`, `MethodRef`, `InterfaceMethodRef`, `InvokeDynamic` / `BootstrapMethods`) and `Attribute::Code` `LineNumberTable` — explicitly including private helpers, anonymous inner classes (`$1`), and synthetic lambda classes where real call sites often live.
  - Drive an on-demand two-stage scan from `crates/java-analyzer/src/classpath_loader/` over dependency JARs (excluding JDK `jimage` by default): pre-filter raw `.class` bytes for target UTF-8 constant-pool strings before full `ClassFile::from_slice` decoding, checking `unwind_if_revision_cancelled()` between entries.
  - Map hits via `LineNumberTable` into `JarCompanions` `*-sources.jar`, `crates/ide/src/binary/stub.rs` synthesized stubs, or Spec 0015 Phase 2 bytecode views.
- **Constraints & Pairing Rationale:**
  - Eager indexing across all JARs and JDK `jimage` would severely bloat RAM and startup latency. Pairing with Spec 0015 Phases 2–3 reuses its `binary_view` (`stub` / `bytecode`) and `-sources.jar` fetching infrastructure, while Spec 0016 provides `$/progress` reporting and request cancellation for multi-second JAR scans.

## 3. Package Rename & Directory Moves

**Effort:** `M–L` | **Est. Scope:** ~3–5 days | **Value:** Medium | **Target Milestone:** `v0.6.0` or Post-`1.0` | **Recommended Pairing:** [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phase 3 (`didChangeWatchedFiles` layout re-probing) + `workspace/willRenameFiles` (Post-`1.0` track in [comparison.md](../comparison.md))

- **Scope:**
  - Support `textDocument/rename` on `package` declarations (`package com.foo` → `package com.bar`), updating `package` headers, imports, `module-info.java`, qualified references, and emitting `RenameFile` directory/file moves across `SourceRoot`s.
- **Implementation Details & Touchpoints:**
  - Reuse `SearchTarget::Package { fqn }` in `crates/hir/src/search/mod.rs` and define exact-segment vs. prefix/subpackage cursor semantics on `package com.foo.sub;`.
  - Lift the `SearchTarget::Package` rejection in `crates/ide/src/rename.rs` (`prepare_rename`) and generalize `WorkspaceChange::file_rename: Option<FileRename>` to `Vec<ResourceEdit>` covering all matching `SourceRoot`s in `WorkspaceLayout` (`crates/hir/src/workspace.rs`: `src/main/java`, `src/test/java`, JEP 238 `java<N>` overlays, and multi-module roots).
  - Emit multi-segment `PATH` / `PATH_TYPE` edits across `package` headers, normal/`static`/wildcard `import`s, `module-info.java` (`exports`/`opens`), and qualified inline type references. Synthesize explicit imports whenever partial sub-tree moves split formerly same-package types.
  - Require client `workspace.workspaceEdit.resourceOperations: ["rename"]` in `crates/java-analyzer/src/server/convert.rs` and reject cleanly otherwise — emitting text-only edits without moving files would leave every file with `workspace/package-mismatch`. `GlobalState::rename_files` in `crates/java-analyzer/src/server/state.rs` already remaps nested directory URIs.
- **Constraints & Pairing Rationale:**
  - Shares multi-file move and post-rename layout re-probing logic directly with Spec 0015 Phase 3 (`didChangeWatchedFiles`) and Post-`1.0` `workspace/willRenameFiles`.

## 4. Coupled & Textual Rename Extensions

Split into two sub-tracks with substantially different ROI and LSP ergonomics:

### 4a. Record Component ↔ Accessor Sync & Semantic Javadoc Links

**Effort:** `M` | **Est. Scope:** ~2–3 days | **Value:** High | **Target Milestone:** `v0.3.0` – `v0.4.0` | **Recommended Pairing:** Spec 0012 (`v0.3.0`) or Spec 0013 (`v0.4.0`, [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - Keep Java `record` component renames semantically valid per JLS §8.10.3 and update Javadoc symbol links/param tags losslessly.
- **Implementation Details & Touchpoints:**
  - In `crates/hir/src/search/` and `crates/ide/src/rename.rs`, couple `MemberKind::RecordComponent` renames (`record Point(int x)`) with explicit canonical accessor methods (`public int x()`), compact/canonical constructor parameters, and `p.x()` call sites. Run `check_rename_collision` across both the field/component namespace and the 0-arg method namespace.
  - Parse `DOC_COMMENT` tag references (`@param name`, `@throws Type`, `{@link Type#member}`, `{@linkplain ...}`, `{@value ...}`) and resolve targets via `hir::resolve` so Javadoc updates are strictly semantic with zero false positives.
- **Constraints & Pairing Rationale:**
  - Pairs cleanly with Spec 0012 (`v0.3.0`) semantic checking (where stale record accessors/Javadoc tags become diagnostics) or Spec 0013 (`v0.4.0`) semantic token/Javadoc work.

### 4b. JavaBean Accessors (`get`/`set`/`is`), `*Test` Classes & String/Comment Text

**Effort:** `L` | **Est. Scope:** ~3–5 days | **Value:** Low–Medium | **Target Milestone:** Post-`1.0` | **Recommended Pairing:** Post-`1.0` structural refactorings (`refactor.*` in [comparison.md](../comparison.md)) & `.java-analyzer.toml` opt-in settings

- **Scope:**
  - Optional coupled renames for JavaBean accessors (`field` ↔ `getField`/`setField`/`isField`) and matching `*Test` classes.
  - Optional previewed rename of symbol occurrences inside non-tag comments and string literals.
- **Implementation Details & Touchpoints:**
  - Gate all heuristic/textual edits behind explicit opt-in `.java-analyzer.toml` flags (via `usage-config`).
  - Attach `WorkspaceEdit::change_annotations` with `needsConfirmation: true` when the client advertises `workspace.workspaceEdit.changeAnnotationSupport` in `initialize`.
- **Constraints & Pairing Rationale:**
  - Standard LSP `textDocument/rename` provides no pre-rename options dialog, and Zed, Neovim, and Helix do not offer VS Code's interactive `changeAnnotations` checkbox preview. Enabling heuristic renames unconditionally would risk silent unwanted edits across editors, making this Post-`1.0` opt-in territory.

## 5. Library Symbols in `workspace/symbol`

**Effort:** `S–M` | **Est. Scope:** ~1–2 days | **Value:** High | **Target Milestone:** `v0.3.0` – `v0.4.0` | **Recommended Pairing:** Spec 0013 (*Rich Editor Ergonomics*, `v0.4.0` in [ROADMAP.md](../ROADMAP.md)) or [Spec 0015](../specs/0015-dependency-resolution-and-file-watching.md) Phase 2 (`v0.6.0`)

- **Scope:**
  - Search `ClasspathIndex` binary types and members (e.g., via a `#` query prefix such as `#HashMap` / `#List.of`, or a workspace setting) alongside workspace source symbols.
- **Implementation Details & Touchpoints:**
  - Query `db.classpath_index()` (`crates/hir/src/classpath.rs`) from `crates/hir/src/search/workspace_symbols.rs` when `#` prefix or config opt-in is active.
  - Search binary *types* (`types_by_simple_name` / `types_by_fqn`) first and scan binary *members* only when the query contains `.` (`Type.member`) to stay within `<10ms` across 30k+ JDK/JAR classes.
  - Generalize `ide::WorkspaceSymbol` (`crates/ide/src/workspace_symbols.rs`) from `file_id: FileId` to a `Source` vs. `Binary(BinaryTarget)` location (mirroring `NavigationTarget`).
  - In `crates/java-analyzer/src/server/handlers.rs` and `convert.rs`, avoid calling `materialize_binary_location` synchronously on 200 binary hits (which would unpack 200 `src.zip`/JAR entries on every keystroke). Advertise `WorkspaceSymbolOptions { resolve_provider: Some(true), .. }` and extract source/stub URIs lazily in `workspaceSymbol/resolve` (or cap eager binary hits to ~25–50).
- **Constraints & Pairing Rationale:**
  - High reuse of existing `ClasspathIndex` and `materialize_binary_location`. Pairs naturally with Spec 0013 editor navigation ergonomics (`v0.4.0`) or Spec 0015 Phase 2 (`v0.6.0`) when `binary_view` (`stub` / `bytecode`) configures what opening a library symbol displays.

## 6. Post-Edit Rename Refactoring Code Action (IntelliJ-style In-Place Rename)

**Effort:** `L` | **Est. Scope:** ~4–6 days | **Value:** High | **Target Milestone:** `v0.3.0+` (post-Spec 0012) or `v0.6.0` | **Recommended Pairing:** Spec 0012 (`v0.3.0` unresolved-symbol diagnostics & `crates/ide` `codeAction` pipeline) + Spec 0016 (`v0.6.0` `TextDocumentSyncKind::INCREMENTAL`, [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - When the user manually renames an identifier at its declaration site in-editor (leaving stale references to the old name), detect the prior symbol identity from a retained declaration baseline and offer a `textDocument/codeAction` (`Rename usages of 'oldName' to 'newName'`) that updates all matching use sites across the workspace.
- **Implementation Details & Touchpoints:**
  - `GlobalState::set_text` (`crates/java-analyzer/src/server/state.rs`) currently overwrites Salsa `file_text` immediately, and `crates/java-analyzer/src/server/code_actions.rs` currently handles only workspace-config quick-fixes.
  - Retain a lightweight per-open-file declaration baseline (last clean `FileItemTree` + declaration `AstId`s, owner FQN, `MemberKind`, parameter arity, and local scope anchors). Detect single-declaration edits where the identifier changed (`oldName` → `newName`) while kind, owner, and arity stayed intact.
  - Because stale call sites still spell `oldName` and no longer resolve to the mutated declaration, compute the `WorkspaceEdit` either via a transient shadow snapshot with `oldName` restored at the declaration span (remapping active-file byte offsets by `newName.len() - oldName.len()`) or by matching unresolved `oldName` tokens inside the prior `VisibleScope` / `override_family`.
  - Expose through `crates/ide` and `crates/java-analyzer/src/server/code_actions.rs` as both `quickfix` (attached to Spec 0012 unresolved-`oldName` diagnostics) and `refactor.rewrite` (at the edited declaration site).
- **Constraints & Pairing Rationale:**
  - Wait until **Spec 0012 (`v0.3.0`)** moves general semantic diagnostics and `codeAction` plumbing into `crates/ide`; **Spec 0016 (`v0.6.0`)** incremental document sync (`didChange` ranges) further simplifies pinpointing exact single-token edits without full-text diffing.
