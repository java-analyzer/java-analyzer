# Plan: Spec 0011 Follow-ups (References, Highlights, Symbols & Rename)

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0011](../specs/0011-references-symbols-and-rename.md). Captures deferred enhancements outside the initial `v0.2.0` Spec 0011 scope:

1. **Control-Flow Exit-Point Highlighting (`textDocument/documentHighlight`):**
   - When the cursor is on `return`, `throw`, or a method/lambda return type, highlight all matching `return` and `throw` exit sites within the enclosing method or lambda body.
2. **Binary `.class` / JAR Reference Scanning:**
   - Extend `ClasspathIndex` (or an optional bytecode call-site index via `ristretto_classfile`) to scan method-body constant-pool/instruction references inside dependency JARs and map hits back to `src.zip` or synthesized stubs.
3. **Package Rename & Directory Moves:**
   - Support `textDocument/rename` on `package` declarations (`package com.foo` → `package com.bar`), updating `package` headers, imports, qualified references, and emitting `RenameFile` directory/file moves across `SourceRoot`s.
4. **Coupled & Textual Rename Extensions:**
   - Optional coupled renames for JavaBean accessors (`field` ↔ `getField`/`setField`), record accessors, and matching `*Test` classes.
   - Optional previewed rename of symbol occurrences inside Javadoc `{@link ...}`, comments, and string literals.
5. **Library Symbols in `workspace/symbol`:**
   - Support searching `ClasspathIndex` binary types/members (e.g., via a `#` query prefix or workspace setting) alongside workspace source symbols.
6. **Post-Edit Rename Refactoring Code Action (IntelliJ-style In-Place Rename):**
   - When the user manually renames an identifier at its declaration site in-editor (leaving stale references to the old name), detect the prior symbol identity from the preceding revision/snapshot and offer a `textDocument/codeAction` quick-fix (`Rename usages of 'oldName' to 'newName'`) that updates all matching use sites across the workspace.
