# Spec 0011: Find References, Document Highlights, Workspace Symbols & Rename

Status: Accepted

## Motivation

`java-analyzer` already supports single-direction navigation (`textDocument/definition`, `textDocument/implementation`, `textDocument/typeDefinition`, `typeHierarchy/*`), semantic `hover`, and context-aware `textDocument/completion` (Specs 0005–0010). To make `java-analyzer` a productive daily-driver Java LSP for `v0.2.0`, developers need the reverse and refactoring workflows:

1. **Find All References (`textDocument/references`):** Locate every usage of a type, field, method (including overridden/overriding declarations across the type hierarchy), constructor, record component, local variable, or parameter across the workspace.
2. **Document Highlights (`textDocument/documentHighlight`):** Highlight all occurrences of the symbol under the cursor in the active file, distinguishing **Write** (declarations, assignments, compound/increment updates) from **Read** accesses.
3. **Workspace Symbol Search (`workspace/symbol`):** Jump to any workspace class, interface, enum, record, annotation, method, or field by prefix or CamelCase query with sub-10ms latency.
4. **Safe Semantic Rename (`textDocument/prepareRename` & `textDocument/rename`):** Rename locals, parameters, fields, methods (across override families), types (including constructors and optional top-level `.java` file rename), and type parameters with preflight validation against Java keywords, invalid identifiers, and binary/JDK read-only targets.

---

## Goals

1. **Unified Semantic Reference Engine (`crates/hir`):**
   - Resolve the symbol at cursor via `resolve_at_offset` into a canonical `SearchTarget` (local binding, type FQN, member signature, type parameter, or package) with optional **override-family expansion** (`find_overridden_method` / `find_overriding_methods`).
   - Pre-filter candidate workspace files by token/identifier presence before running CST/HIR resolution so cross-file `references` and `rename` stay fast on multi-thousand-file repositories.
   - Respect `ModuleId` / `ModuleGraphData` visibility and `VisibleScope` boundaries so unrelated modules' private/internal symbols with identical simple names do not produce false positives.
2. **Read/Write Classification (`textDocument/documentHighlight`):**
   - Classify each in-file occurrence as `Read`, `Write`, or `Text` based on its syntactic role (declaration site, LHS of `=` / `+=` / etc., `++`/`--` operand, `for-each` / `try-with-resources` / pattern binding vs. expression/type reference).
3. **Fast Workspace Symbol Search (`workspace/symbol`):**
   - Search `WorkspaceIndex` types and `FileItemTree` members using `hir::completion::match_identifier` (exact, prefix, CamelCase, substring), sorted by match score and bounded (default cap `200`, configurable/truncation-safe).
4. **Safe, Deterministic Rename (`prepareRename` + `rename`):**
   - Reject unrenamable targets in `prepareRename` (keywords, literals, binary/JDK symbols without workspace sources, unnamed/anonymous constructs) with clear reasons.
   - Validate the proposed `newName` (valid Java identifier per JLS §3.8, not a keyword/contextual reserved literal `true`/`false`/`null`/`var`/`yield`/`record` where invalid, and detect direct scope collisions where practical).
   - Emit deterministic `TextEdit`s (sorted reverse-offset per file) and `RenameFile` resource operations when renaming a top-level public type whose filename matches `<TypeName>.java`.
5. **Strict Layering & Salsa Discipline:**
   - `crates/hir` stays `lsp_types`-free; `crates/ide` exposes pure `find_references`, `document_highlights`, `workspace_symbols`, `prepare_rename`, and `rename` on `Analysis`; `crates/java-analyzer` handles LSP conversion and `WorkspaceEdit` / `DocumentChanges` negotiation.
   - Preserve cancellation (`Cancellable<T>` / `hir::catch_cancelled`) and zero `.unwrap()`/`.expect()` in non-test code.

## Non-goals (for this spec)

> Deferred follow-up tracks below are recorded in **[0011-references-and-rename-followups.md](../plans/0011-references-and-rename-followups.md)**.

- Control-flow exit-point highlighting (`return` / `throw` highlighting in `textDocument/documentHighlight`) — deferred to follow-up polish.
- Searching for references *inside* binary `.class` / `.jar` bytecode or decompiled JDK sources (binary symbols can be *searched from* if referenced in workspace code, or rejected for `rename`, while workspace occurrences are always reported).
- Renaming packages across directory trees (`package com.foo` -> `package com.bar` directory moves).
- Getter/setter/test-class coupled renames (e.g. renaming field `foo` also renaming `getFoo`/`setFoo` or `FooTest`).
- String-literal or comment text search/replace during `rename`.

---

## Detailed Design

### 1. Canonical Target Identity & Search Scope (`crates/hir/src/search.rs`)

Define a canonical target representation derived from `ResolvedSymbol`:

```rust
pub enum SearchTarget {
    Local { file_id: FileId, focus_range: TextRange, name: SmolStr },
    TypeParam { file_id: FileId, focus_range: TextRange, name: SmolStr },
    Type { fqn: String, simple_name: SmolStr },
    Member {
        owner_fqn: String,
        kind: MemberKind,
        name: SmolStr,
        params_sig: Option<String>, // for methods/constructors
        override_root: Option<(String, String)>, // (root_owner_fqn, params_sig)
    },
    Package { fqn: String },
}
```

- **Override-family matching (Methods):**
  - When targeting a method, compute its root overridden signature via `hierarchy::find_overridden_method` (walking up until no supertype method is overridden, including interfaces) and collect all overriding implementations via `hierarchy::find_overriding_methods` + `all_subtypes`.
  - Any call site, method reference (`Type::method`), or declaration resolving to any member in that override family matches the `SearchTarget`.
- **Constructor ↔ Type coupling:**
  - When `references` targets a **class/record/enum**, constructor declarations and `new TypeName(...)` expressions resolving to its constructors are included as references to the type (and `TypeName` in `new TypeName(...)` is renamed when the type is renamed).
  - When `references` targets a **specific constructor** (`new Foo(1)` or `Foo::new` or constructor declaration), match calls/references resolving to that constructor overload (while `rename` on a constructor renames the owning type, or `prepareRename` redirects/informs cleanly).
- **Candidate file pre-filtering:**
  - For `Local` / `TypeParam` targets, restrict search to the single `file_id` (and for `Local`, the enclosing method/initializer/block span).
  - For `Type` / `Member` / `Package` targets, scan `db.workspace_files()` using a fast token/substring check on `db.file_text(file_id)` (checking for `simple_name` or, for `Type`, `package` / `import` / subtype references) before parsing CST and calling `resolve_at_offset` on matching identifier tokens.
  - Check `salsa::Cancelled` between files so stale queries abort immediately on keystrokes.

### 2. Reference Access Classification (`Read` vs `Write`)

Each matched occurrence records:

```rust
pub enum ReferenceAccess {
    Read,
    Write,
    Declaration,
}
```

Syntactic classification at the matched identifier token:
- `Declaration`: identifier is the `focus_range` of a type, field, method, constructor, parameter, record component, enum constant, or local variable declaration.
- `Write`:
  - Direct LHS of `ASSIGN_EXPR` (`x = ...`, `this.x = ...`, `x += ...`, etc.) when the identifier is the rightmost name of the LHS target (not an intermediate qualifier in `a.b = 1`, where `a` is `Read` and `b` is `Write`).
  - Operand of prefix/postfix `++` or `--`.
- `Read`: all other usages (expressions, type positions, imports, method calls, qualifiers).

In `ide::document_highlights`:
- `Declaration` and `Write` map to `HighlightKind::Write`; `Read` maps to `HighlightKind::Read`.

### 3. Workspace Symbols (`crates/hir/src/search.rs` & `crates/ide/src/workspace_symbols.rs`)

- Query `db.workspace_index()` (all modules / `SymbolSlice`s) and iterate types and their `FileItemTree` members (`Field`, `Method`, `Constructor`, `EnumConstant`, `RecordComponent`).
- Empty query (`""`): return top-N types (e.g. sorted deterministically, capped at `limit`) so clients that issue an initial empty `workspace/symbol` request get fast results without scanning everything.
- Non-empty query: score simple name (and qualified name fallback when query contains `.`) using `completion::match_identifier`.
- Return `WorkspaceSymbolItem { name, container_name, kind, file_id, full_range, focus_range, score }` sorted by `(score DESC, name ASC, container_name ASC)`, truncated to `limit` (default `200`).

### 4. Prepare Rename & Rename (`crates/ide/src/rename.rs`)

- **`prepare_rename(db, file_id, offset) -> Result<PrepareRenameResult, RenameError>`:**
  - Resolves cursor token to a `SearchTarget`.
  - Rejects:
    - Non-symbol tokens (keywords, literals, operators, comments).
    - Binary/JDK symbols (`resolved.file_id.is_none()`).
    - `Package` targets (out of scope for Spec 0011).
  - Returns `{ range: TextRange, placeholder: SmolStr }` (the identifier's `focus_range` and current name).
- **`rename(db, file_id, offset, new_name) -> Result<WorkspaceChange, RenameError>`:**
  - Validates `new_name`: non-empty valid Java identifier (`is_valid_java_identifier(new_name)` and not a Java keyword/boolean/null literal; also reject `var`, `yield`, `record`, `sealed`, `permits` when renaming a type).
  - Runs `find_references` with `include_declaration: true`.
  - For `Type` renames:
    - Includes all constructor declaration identifiers of that type (since Java constructors share the class name).
    - If the renamed type is a top-level public type whose file basename equals `<OldName>.java`, emits a `FileRename { file_id, old_path, new_path }` alongside the text edits.
  - Conflict detection (preflight):
    - Checks for same-scope shadowing/collision at the declaration site (e.g., another local variable in the same scope, another field/type in the same owner/package with `new_name`) and returns a descriptive `RenameError` instead of silently producing broken Java.
  - Produces `WorkspaceChange { edits: BTreeMap<FileId, Vec<TextEdit>>, file_renames: Vec<FileRename> }`.

### 5. LSP Capabilities & Handlers (`crates/java-analyzer/src/server/`)

- `capabilities()` in `convert.rs`:
  - `references_provider: Some(OneOf::Left(true))`
  - `document_highlight_provider: Some(OneOf::Left(true))`
  - `workspace_symbol_provider: Some(OneOf::Left(true))`
  - `rename_provider: Some(OneOf::Right(RenameOptions { prepare_provider: Some(true), work_done_progress_options: Default::default() }))`
- `GlobalStateSnapshot` handlers in `handlers.rs` + dispatch in `mod.rs`:
  - `textDocument/references` (`ReferenceRequest`)
  - `textDocument/documentHighlight` (`DocumentHighlightRequest`)
  - `workspace/symbol` (`WorkspaceSymbolRequest`)
  - `textDocument/prepareRename` (`PrepareRenameRequest`)
  - `textDocument/rename` (`RenameRequest`) — checks client `workspace.workspaceEdit.documentChanges` / `resourceOperations` capability: if `rename` resource operation is supported, emit `DocumentChanges` (`TextDocumentEdit` + `RenameFile`); otherwise emit `WorkspaceEdit::changes` (text edits only, with a warning/note if top-level file rename couldn't be emitted).

---

## Verification Strategy

1. **Unit tests (`crates/hir`, `crates/ide`):**
   - `find_references`: local variable shadowing, field vs. parameter shadowing, overloaded methods, interface/subclass override chains, static imports, `this`/`super` constructor calls, `include_declaration` toggle.
   - `document_highlights`: read vs. write classification across declarations, assignments, compound assignments (`+=`), `++`/`--`, and method calls.
   - `workspace_symbols`: CamelCase (`"HM"` -> `HashMap`), prefix, qualified (`"pkg.Foo"`), empty query, cap/determinism.
   - `prepare_rename` & `rename`: valid renames across files, constructor sync, top-level `.java` file rename, rejection of JDK symbols/keywords/invalid identifiers, and local/member name collision errors.
2. **LSP integration tests (`crates/java-analyzer/tests/`):**
   - End-to-end JSON-RPC tests for `references`, `documentHighlight`, `workspace/symbol`, `prepareRename`, and `rename` (both `changes` and `documentChanges` with `RenameFile`).

---

## Resolved Design Decisions

1. **Override-chain rename behavior:** `textDocument/rename` on an overriding/interface method automatically renames the entire workspace override family (all supertypes and subtypes in the workspace). If the root declaration is in a **binary/JDK** supertype (e.g. overriding `Object.toString` or `List.size`), `prepareRename` / `rename` rejects with a clear message explaining the method overrides a read-only binary supertype.
2. **Top-level type file rename:** Renaming a top-level `public` type in `<OldName>.java` to `NewName` emits `RenameFile` (`<OldName>.java` → `<NewName>.java`) automatically when the client advertises `workspace.workspaceEdit.resourceOperations: ["rename"]`, falling back to text edits otherwise.
3. **Scope of `workspace/symbol`:** Searches workspace source symbols only in Spec 0011 to keep latency sub-10ms without scanning 30k+ binary JDK classes; extending search to library/dependency symbols is deferred to [0011-references-and-rename-followups.md](../plans/0011-references-and-rename-followups.md).
