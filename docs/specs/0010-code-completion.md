# Spec 0010: Code Completion, Auto-Import & Override Stubs

Status: Accepted

## Motivation

With `v0.1.0` shipped (Specs 0001–0009, 0017–0018, 0020 Phase A, 0021 Phase 1, and 0022), `java-analyzer` has a complete core semantic engine: lossless Java 8–27 CST parsing, position-independent `FileItemTree` + `ModuleIndex` + `WorkspaceIndex` + `ClasspathIndex`, cross-workspace & binary type hierarchies, generic `Ty` substitution & JLS §15.12.2 overload resolution, JSpecify/Java nullability modeling, and `VisibleScope` module/JPMS/MR-JAR isolation.

However, `java-analyzer` does not yet implement `textDocument/completion` or `completionItem/resolve` — the single highest-frequency interactive LSP request during day-to-day Java authoring, and an entire 7-probe category (**Category E — Autocompletion**) in the Spec 0018 benchmark suite (`xtask/bench/probes.toml`).

This specification introduces fast, resilient, type- and module-aware code completion across `hir`, `ide`, and `java-analyzer`, covering dot & `::` member completion (with generic substitution, JSpecify nullability, and JLS §6.6 access control), lexical scope completion, workspace & JDK/JAR type completion with automatic `import` insertion, `import`/`package`/`module-info` path completion, `@Override` method stub generation, expected-type ranking, and lazy Javadoc resolution via `completionItem/resolve`.

---

## Goals

1. **Resilient Completion Context Classification on Incomplete CSTs**:
   - Classify cursor positions directly from the lossless `rowan` CST (without re-lexing or reparsing the file) across half-typed code (`user.`, `box.getValue().`, `Type::`, `return loc;`, `HashSe`, `new ArrayLi`, `@NullM`, `import java.util.`, and bare `pri` inside a class body).
   - Suppress completions inside line/block comments, string/character literals, text blocks, and numeric literals.
2. **JLS §6.6 Access Control (`Visibility`) in `crates/hir`**:
   - Record position-independent `Visibility` (`Public`, `Protected`, `PackagePrivate`, `Private`) on `TypeItem`, `TypeSymbol`, `MemberItem`, and `MemberSymbol` (zero `TextRange`s, preserving Salsa early-cutoff), paired with binary `public`/`protected` flags on `BinaryTypeSymbol` and `BinaryMemberSymbol`.
   - Enforce Java accessibility rules (nestmates/enclosing types, same-package visibility, and `protected` subtype receiver rules) during completion so inaccessible `private` or package-private members of external classes never pollute results.
3. **Sub-Millisecond Type Prefix & CamelCase Index Lookup**:
   - Maintain a secondary simple-name index on `SymbolSlice` and `ClasspathIndex` so prefix (`HashSe` → `HashSet`) and CamelCase hump (`ArrLi` → `ArrayList`, `CHM` → `ConcurrentHashMap`) queries run without scanning all ~30,000 binary FQNs on every keystroke.
   - Strictly honor `VisibleScope::for_file(db, file_id)` (`ModuleId` dependencies, `Main`/`Test` scope isolation, JPMS `requires`/`exports` readability, and JEP 238 MR-JAR overlays) so unexported JDK internals (`jdk.internal.*`, `sun.*`) and unrelated workspace modules are never suggested.
4. **Substituted Generic & Nullability-Aware Member, Scope & Override Candidates**:
   - Dot (`expr.`) and method-reference (`expr::`, `Type::`) completion over workspace and binary types, arrays (`.length`, `.clone()`, `Object` methods), `this`/`super` (including qualified `Outer.this.` / `Interface.super.`), static type receivers (static members, nested types, `.class`), and package prefixes.
   - Full generic `Substitution` (`List<User>.get` displays `(int index)` → `User`) and Spec 0021 concise nullability (`User?` / `User!`).
   - Lexical scope completion (locals declared prior to cursor, method/lambda/catch/foreach/resource parameters, flow-scoped pattern variables, direct & inherited enclosing members respecting `static` boundaries, static imports, in-scope types, and contextual Java keywords).
   - Class/interface/enum/record body override/implement completion (`pri` → `@Override public int priority() { ... }`) substituting type arguments from `extends`/`implements` clauses and skipping `final`/`private`/`static` or already-declared methods.
5. **Pure Auto-Import `TextEdit` Synthesis (`crates/ide`)**:
   - Emit deterministic `additional_edits` inserting `import <fqn>;\n` in sorted order when completing unimported workspace or binary types (or qualifying inline as `pkg.Type` when a conflicting simple name is already in scope).
6. **Expected-Type Ranking & Client-Aware LSP Formatting (`crates/ide` + `crates/java-analyzer`)**:
   - Rank candidates deterministically by expected target type at the cursor (`ExpectedTypeMatch`), prefix/CamelCase match quality, lexical proximity, and symbol kind.
   - Advertise `completionProvider` (`triggerCharacters: [".", ":", "@"]`, `resolveProvider: true`), respect client `snippetSupport` and `labelDetailsSupport` capabilities, and lazily resolve source `/** ... */` Javadoc and binary `src.zip` / `-javadoc.jar` Javadoc in `completionItem/resolve`.
7. **Benchmark Parity (Spec 0018 Category E)**:
   - Achieve 100% hit rate across all 7 Spec 0018 autocompletion probes (`completion_dot_workspace`, `completion_dot_jdk`, `completion_dot_generic`, `completion_scope`, `completion_auto_import`, `completion_override`, `completion_resolve`).

## Non-goals (for this spec)

- Postfix template completions (`expr.var`, `expr.sout`, `expr.nn`, `expr.for`, `expr.return`) — planned as an ergonomic follow-up once core completion is in place.
- Chain completions across two hops (`user.<method>().<target>`) or static-method auto-import search across the entire classpath (`assertEquals` without `import static`) — static members of *already* static-imported types are completed here; global unimported static-member search can be added as an opt-in or follow-up.
- Javadoc tag completions (`@param`, `@return`, `@throws`) inside `/** ... */` comments.
- Embedded language injections inside string literals and text blocks (`@Language("SQL")`, `// language=JSON`, `Pattern.compile("...")`) — Java completions are suppressed inside `"..."` and `"""..."""` here, while the literal guard is structured as a clean dispatch point for future language injections tracked in [docs/plans/language-injections.md](../plans/language-injections.md).
- Machine-learning / statistical token re-ranking (ranking is 100% deterministic and rule-based).

---

## Engineering & Project-Skill Constraints

Implementation adheres to `AGENTS.md` Rules 1–8 and `.agents/skills/` (`rust-best-practices`, `ms-rust-guidelines`, `rust-2024-idioms`), with Rule 6 taking precedence:

- **Strict 4-layer boundary (`AGENTS.md` Rules 1 & 6):**
  - `crates/syntax`: remains pure and Salsa-free (only pure CST/token inspection helpers if needed).
  - `crates/hir`: owns `Visibility`, JLS §6.6 accessibility checks, simple-name index lookups on `SymbolSlice`/`ClasspathIndex`/`VisibleScope`, expected-type inference at cursor, and semantic candidate collection.
  - `crates/ide`: owns `CompletionItem`, `CompletionItemKind`, `InsertTextMode` (plain vs. snippet), replacement `TextRange`, auto-import `TextEdit` calculation, source Javadoc extraction, deterministic `sort_text` formatting, and `Analysis::completions` / `Analysis::resolve_completion`.
  - `crates/java-analyzer`: depends **only** on `ide`; converts UTF-16 `Position` ↔ byte offset, negotiates client capabilities (`snippetSupport`, `labelDetailsSupport`), serializes `CompletionList`, and attaches binary `src.zip`/`-javadoc.jar` Javadoc in `completionItem/resolve`.
- **Salsa 0.28 early-cutoff & determinism:**
  - `Visibility` on `TypeItem`/`MemberItem` and simple-name lookup tables on `SymbolSlice` contain **zero `TextRange`s**. Body edits inside methods continue to leave `file_item_tree`, `module_index`, `workspace_index`, and `workspace_hierarchy_index` completely untouched via Salsa early-cutoff.
  - All candidate deduplication and tie-breaking use deterministic maps/sets (`BTreeMap`, `BTreeSet`, or sorted keys) so completion order never fluctuates across runs.
- **Panic-free & allocation-conscious:**
  - Zero `.unwrap()`, `.expect()`, or unchecked slice indexing in non-test code (enforced by workspace Clippy lints).
  - Cap returned unimported type items (`MAX_UNIMPORTED_TYPES = 100`) and return `CompletionList { is_incomplete: true, items }` whenever candidates are capped or prefix-gated, keeping JSON payloads small and latency low.

---

## Detailed Design

### 1. Access Modifiers & JLS §6.6 Accessibility (`crates/hir`)

#### 1.1 `Visibility` Enum (`crates/hir/src/symbols.rs`, `item_tree.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Visibility {
    Public,
    Protected,
    #[default]
    PackagePrivate,
    Private,
}
```

Lowering rules in `lower_file_item_tree` (`crates/hir/src/item_tree.rs`):
- Explicit `public` → `Visibility::Public`, `protected` → `Visibility::Protected`, `private` → `Visibility::Private`.
- Implicit Java defaults when no explicit access modifier is present:
  - Members and nested types directly inside an `interface` or `@interface` default to `Visibility::Public` (JLS §9.3, §9.4, §9.5).
  - `enum` constants and generated `record` component accessors default to `Visibility::Public`; `enum` constructors default to `Visibility::Private` (JLS §8.9.2).
  - Compact-source (`JEP 512`) top-level members and all other declarations default to `Visibility::PackagePrivate`.

#### 1.2 Accessibility Predicate (`crates/hir/src/scope.rs` / `resolve`)

Given caller `(caller_file, caller_package, caller_top_level_type_fqn, caller_enclosing_type_fqns)` and a candidate symbol owned by `(owner_package, owner_top_level_type_fqn, owner_fqn, visibility)`:
1. `Visibility::Public`: accessible (provided the owner type and its JPMS package are visible in `VisibleScope`).
2. `Visibility::Private`: accessible iff `caller_top_level_type_fqn == owner_top_level_type_fqn` (JLS §6.6.1 nestmate access across outer/inner classes in the same top-level compilation unit type).
3. `Visibility::PackagePrivate`: accessible iff `caller_package == owner_package` (and within the same JPMS module when named).
4. `Visibility::Protected`: accessible iff `caller_package == owner_package`, OR at least one enclosing type `C` of the caller is a subtype of `owner_fqn` (and for instance members accessed via `expr.`, `expr`'s erased receiver type is a subtype of `C` or `expr` is `this`/`super`).

Binary symbols (`BinaryTypeSymbol`, `BinaryMemberSymbol`) already filter out `private` and package-private entries during `.class` indexing (`is_public == true` → `Public`, `is_public == false` → `Protected`), so the exact same predicate applies uniformly.

---

### 2. Fast Simple-Name Type & Package Lookup (`crates/hir`)

To avoid linear scans over ~30,000 JDK/JAR types during `completion_auto_import`:

1. **`SymbolSlice` (`crates/hir/src/symbols.rs`) & `ClasspathIndex` (`crates/hir/src/classpath.rs`)**:
   - Add `types_by_simple_name: BTreeMap<SmolStr, Vec<String>>` mapping each visible top-level (and public/protected static nested) type's `simple_name` to its canonical FQNs in deterministic sorted order.
   - Built once during `build_module_index` and `ClasspathIndex::finalize()`. Contains zero `TextRange`s.
2. **Prefix & CamelCase Matcher (`crates/hir/src/completion/matcher.rs` or `ide`)**:
   - Supports three match tiers over `(query, candidate_name)`:
     - `ExactPrefix` (`"HashSe"` matches `"HashSet"` case-sensitively)
     - `CaseInsensitivePrefix` (`"hashse"` matches `"HashSet"`)
     - `CamelCaseHump` (`"HSet"`, `"HS"`, or `"ArrLi"` matches `"HashSet"` / `"ArrayList"` along uppercase word boundaries)
   - When `query` starts with an ASCII uppercase letter `C` and CamelCase/case-sensitive matching is used, `BTreeMap::range` can fast-path exact-prefix hits before scanning remaining uppercase buckets if needed, keeping full JDK scans under ~0.5–1.5 ms.
3. **`VisibleScope` Iteration Helpers (`crates/hir/src/scope.rs`)**:
   - `visit_visible_types_matching(&self, matcher, limit)` iterates caller's own module slices → reachable `deps` slices (filtering `dep.is_package_visible(pkg)`) → `classpath` (filtering `self.is_binary_type_visible(bin)`), deduplicating shadowed MR-JAR overlays (`src/main/java<N>` overriding `src/main/java`).
   - `visible_subpackages_and_types(&self, package_prefix: &str)` powers `import java.util.<cursor>` and qualified `java.util.<cursor>` completions in logarithmic `BTreeMap::range` time.

---

### 3. Syntactic Context Classification & CST Recovery

Given `(root: &SyntaxNode, text: &str, offset: u32)`:

1. **Trivia / Literal Guard**:
   - Inspect token(s) touching `offset`. Return `None` (no completions) when `offset` is strictly inside a `LINE_COMMENT` (after `//`), `BLOCK_COMMENT` (between `/*` and `*/`), `STRING_LITERAL`, `TEXT_BLOCK`, `CHAR_LITERAL`, or numeric literal (`INT_NUMBER`, `DOUBLE_NUMBER`, etc., unless immediately after `.` on a valid receiver). *(Future embedded language completions for `STRING_LITERAL` / `TEXT_BLOCK` hook in at this check; see [docs/plans/language-injections.md](../plans/language-injections.md).)*
2. **Identifier Prefix & Replacement Range**:
   - If the token immediately preceding `offset` is an `IDENT` or keyword (`return`, `pri`, `var`, `new`, etc.) whose range contains or ends at `offset`, `prefix = &text[tok.start..offset]` and `replace_range = TextRange::new(tok.start, tok.end)` (replacing the partial word cleanly; see Section 6 for `insertReplace` / `replace_range` behavior). Otherwise `prefix = ""` and `replace_range = TextRange::empty(offset)`.
3. **Context Variants**:
   - **`ImportDecl` (`IMPORT_DECL`)**:
     - `import <path>.<prefix>`: subpackages + visible types in `<path>` (+ `*` when `<prefix>` is empty).
     - `import static <type_path>.<prefix>`: accessible `static` fields, `static` methods, enum constants, and `static` nested types on `<type_path>` (or subpackages/types while `<type_path>` still resolves to a package) + `*`.
     - `import module <prefix>`: readable workspace and binary JPMS module names (`java.base`, `java.sql`, etc.).
   - **`ModuleDirective` (`MODULE_DECL` / `MODULE_DIRECTIVE`)**:
     - `requires <prefix>` → visible JPMS module names (+ `transitive`, `static` modifiers).
     - `exports <prefix>` / `opens <prefix>` → packages declared in the current module.
   - **`DotAccess` (`FIELD_ACCESS_EXPR`, `METHOD_CALL_EXPR`, `CLASS_LITERAL`, `THIS_EXPR`, `SUPER_EXPR`, or trailing `.` in `PATH_TYPE` / `NEW_EXPR`)**:
     - Note: our parser (`expressions.rs::dot_suffix`) already parses `user.` and `box.getValue().` as `FIELD_ACCESS_EXPR` with the receiver expression as its first child and a missing `NAME_REF`!
     - Distinguish receiver kind:
       1. **Value expression receiver** (`user.`, `box.getValue().`, `"abc".`, `arr.`, `this.`): infer `recv_ty = infer_expr_ty(db, file_id, &receiver, None)` and collect accessible instance & static members across `recv_ty` and its linearized supertypes with generic `Substitution` and nullability applied. For `Ty::Array`, offer `length` (`int`) + `clone()` (`T[]`) + `java.lang.Object` methods. For `Ty::TypeVar` / `Ty::Intersection`, collect across upper bounds / intersection components.
       2. **`super.` / `Type.super.` receiver**: resolve supertype(s) via `resolve_super_target_type` and collect accessible non-`private` instance methods and fields (excluding `abstract` methods on superclass/superinterface unless `Interface.super.<defaultMethod>`).
       3. **Type receiver** (`String.`, `Map.`, `Outer.`): offer accessible `static` fields, enum constants, `static` methods, accessible nested types, `class` (`Class<T>`), and (when `Outer` is an enclosing class/superinterface of caller) `this` / `super`.
       4. **Package prefix receiver** (`java.util.`): offer visible subpackages and visible types in that package.
   - **`MethodRef` (`METHOD_REF_EXPR`: `lhs::<prefix>`)**:
     - On a type receiver (`User::`, `ArrayList::`): `new` (if instantiable), accessible `static` methods, and accessible instance methods (unbound method reference).
     - On a value receiver (`user::`, `this::`, `super::`): accessible instance methods.
   - **`Annotation` (`ANNOTATION`: `@<prefix>` or `@pkg.<prefix>`)**:
     - Visible `@interface` types (`TypeKind::Annotation`) in scope + unimported visible `@interface` types with auto-import (restricted to annotations valid at the target syntax site when known).
   - **`NewExpr` (`NEW_EXPR`: `new <prefix>` or `outer.new <prefix>`)**:
     - Instantiable types (non-abstract classes, records, interfaces/abstract classes for anonymous class creation, primitive/reference types for array creation). When an expected target type `Ty::Class { fqn, type_args }` is known and generic, offer diamond `TypeName<>($1)` / `TypeName<>()` and rank matching subtypes at the top.
   - **`TypePosition` (`PATH_TYPE` inside `EXTENDS_CLAUSE`, `IMPLEMENTS_CLAUSE`, `PERMITS_CLAUSE`, `THROWS_LIST`, `TYPE_ARGS`, `TYPE_PARAM`, parameter/return/field type)**:
     - Enclosing type parameters, in-scope types, primitive types (where syntactically valid, e.g. not in `extends`/`implements`/`TYPE_ARGS`), and unimported visible types with auto-import, filtered by clause constraints (`extends` on class → non-`final` classes; `implements` → interfaces).
   - **`ClassBodyMember` (inside `CLASS_BODY` or `ENUM_BODY` member area)**:
     - Matches:
       1. Cursor directly inside `CLASS_BODY` / `ENUM_BODY` (after `;` in enum),
       2. Cursor on a partial identifier at member start (e.g. `pri` parsed as leading `PATH_TYPE` of an incomplete field/method, OR `pri { ... }` parsed as a parameterless `CONSTRUCTOR_DECL` whose name differs from the enclosing type — matching Spec 0018's `completion_override` probe!),
       3. Cursor after member modifiers (`@Override public <cursor>`).
     - Offers:
       - **Override / implement method stubs** for all accessible overridable/abstract methods on supertypes not yet declared with the same erased signature on the enclosing type,
       - Valid member modifiers & declaration keywords (`public`, `protected`, `private`, `static`, `final`, `abstract`, `default`, `synchronized`, `void`, `class`, `interface`, `enum`, `record`),
       - In-scope & unimported return/field types (when not preceded by `@Override`).
   - **`UnqualifiedExprOrStmt` (inside `BLOCK`, `EXPR_STMT`, `RETURN_STMT`, `ARG_LIST`, `LAMBDA_EXPR`, initializer, etc.)**:
     - Locals & parameters visible at `offset` (reusing the exact lexical scope rules of `resolve/lexical.rs`: locals declared before `offset` in enclosing `BLOCK`/`FOR_STMT`, `FOREACH_STMT`, `CATCH_CLAUSE`, `TRY_STMT` resources, `LAMBDA_PARAMS`, positive `instanceof` pattern variables in `&&` / `if`, `SWITCH_LABEL` pattern variables, and method/constructor `PARAM_LIST`), with `var` and untyped lambda parameter types inferred via `infer_local_ty`.
     - Direct and inherited fields, record components, enum constants, and methods of enclosing type(s) (filtering to `is_static == true` once crossing a `static` method/field/initializer/nested-type boundary, plus JEP 512 compact-source `top_level_members`).
     - Static single and on-demand imported fields, enum constants, and methods.
     - Enclosing type parameters, local types, nested types, and imported/same-package/`java.lang` types.
     - Contextual statement/expression keywords (`return`, `if`, `else`, `for`, `while`, `do`, `switch`, `case`, `break`, `continue`, `try`, `catch`, `finally`, `throw`, `new`, `var`, `this`, `super`, `true`, `false`, `null`, `instanceof`, `yield` inside switch).
     - Unimported visible workspace & binary types with auto-import when `prefix.len() >= 2` (or `prefix.len() >= 1` when `prefix` starts with an ASCII uppercase letter, e.g. `H` / `HashSe`), setting `is_incomplete = true` when `prefix.len() < 2` so clients re-query on subsequent characters.

---

### 4. Expected-Type Inference & Relevance Ranking

#### 4.1 Expected Target Type (`crates/hir`)
Reuse and expose `InferCtx`'s bidirectional target-type logic at the cursor node:
- `Type x = <cursor>` / `x = <cursor>`: declared/inferred type of `x`.
- `return <cursor>`: enclosing method's return type (or enclosing lambda's SAM return type).
- `foo(a, <cursor>)`: `k`-th parameter type of callee `foo`'s candidate overload(s).
- `if (<cursor>)` / `while (<cursor>)` / `! <cursor>`: `boolean`.
- `throw <cursor>`: `java.lang.Throwable`.

#### 4.2 Deterministic `sortText` Key (`crates/ide`)
Format `sortText` as a fixed-width ASCII key `"{tier:02}_{type_score:01}_{match_score:01}_{origin_score:01}_{name}"`:
1. `type_score`: `0` = exact expected type match (`Ty` equality ignoring `Unspecified` nullability), `1` = assignable subtype/widening match to expected type, `2` = neutral / no expected type.
2. `match_score`: `0` = exact case-sensitive prefix, `1` = case-insensitive prefix, `2` = CamelCase hump match.
3. `tier` + `origin_score`:
   - `01`: Local variables & parameters (innermost block first)
   - `02`: Enclosing type direct fields/methods & override stubs (in `@Override` context, override stubs move to `00`)
   - `03`: Inherited supertype fields/methods (nearest supertype first; `java.lang.Object` methods like `wait`/`notify`/`notifyAll` demoted below domain methods)
   - `04`: Static-imported members
   - `05`: Already-imported, enclosing, same-package, and `java.lang` types
   - `06`: Contextual keywords & primitive types
   - `07`: Unimported workspace types (auto-import)
   - `08`: Unimported `java.util.*`, `java.io.*`, `java.nio.*`, `java.time.*`, `java.math.*`, and external JAR types (auto-import)
   - `09`: Other unimported JDK module types (auto-import)

---

### 5. Auto-Import `TextEdit` Synthesis (`crates/ide`)

Pure helper `compute_auto_import_edit(text: &str, root: &SyntaxNode, file_tree: &FileItemTree, target_fqn: &str) -> AutoImportPlan`:

1. Split `target_fqn` into `(target_pkg, simple_name)` (handling nested types: if completing `Map.Entry` or `Entry`, import `java.util.Map` or `java.util.Map.Entry` cleanly).
2. **Already in scope**:
   - `target_pkg.is_empty()`, OR `Some(target_pkg) == file_tree.package.as_deref()`, OR existing `ImportKind::SingleType` matches `target_fqn`, OR `target_pkg == "java.lang"` (and no single-type import or file-local type shadows `simple_name`) → **`AutoImportPlan::AlreadyInScope`** (insert `simple_name`, no additional edit).
3. **Name collision**:
   - Another `SingleType` / `StaticSingle` import ends with `simple_name` (pointing to a different FQN), OR an enclosing/top-level type in `file_tree` is named `simple_name` → **`AutoImportPlan::QualifyInline`** (insert `target_fqn` directly at the cursor, no `import` edit).
4. **Insert `import <target_fqn>;\n`**:
   - Scan existing non-static `IMPORT_DECL` nodes in `root`:
     - Insert immediately before the first non-static `IMPORT_DECL` whose path sorts lexicographically after `target_fqn`, or immediately after the last non-static `IMPORT_DECL` (`\nimport <target_fqn>;`).
   - If only `import static` / `import module` declarations exist: insert `import <target_fqn>;\n\n` before the first static/module import.
   - Else if `PACKAGE_DECL` exists: insert `\n\nimport <target_fqn>;` right after `PACKAGE_DECL`.
   - Else (unnamed package): insert `import <target_fqn>;\n\n` at byte `0` (or after a leading `#!...` `SHEBANG` line).

---

### 6. `ide` & LSP Protocol Surface

#### 6.1 Pure `ide` Types (`crates/ide/src/completion.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionItemKind {
    Method,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Enum,
    EnumMember,
    Struct,       // Record
    Module,       // Package / JPMS module
    Property,     // Record component
    TypeParameter,
    Keyword,
    Snippet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: TextRange,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResolveTarget {
    /// Workspace declaration `(file_id, ast_id)` for source Javadoc lookup, OR binary target.
    pub workspace_decl: Option<(FileId, hir::AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    /// Primary visible label (e.g. `"getName"`, `"HashSet"`, `"priority"`).
    pub label: String,
    /// Optional signature tail shown inline next to `label` (e.g. `"(int index)"`, `" - Override in Base"`).
    pub label_detail: Option<String>,
    /// Optional right-aligned type or package origin (e.g. `"User?"`, `"java.util"`).
    pub label_description: Option<String>,
    /// Full signature detail fallback (`"(int index) -> User?"`, `"java.util.HashSet<E>"`).
    pub detail: Option<String>,
    pub kind: CompletionItemKind,
    pub lookup_filter: Option<String>,
    pub sort_text: String,
    /// Primary replacement edit (plain text, e.g. `"getName()"` or `"getName"`).
    pub plain_edit: TextEdit,
    /// Optional LSP snippet replacement when client supports snippets (e.g. `"substring($1, $2)$0"` or `@Override` method stub).
    pub snippet_edit: Option<TextEdit>,
    /// Additional edits in the same file (e.g. auto-import insertion).
    pub additional_edits: Vec<TextEdit>,
    pub deprecated: bool,
    pub resolve_target: Option<CompletionResolveTarget>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionList {
    pub is_incomplete: bool,
    pub items: Vec<CompletionItem>,
}
```

`Analysis` methods (`crates/ide/src/lib.rs`):
- `pub fn completions(&self, file_id: FileId, offset: u32) -> Cancellable<Option<CompletionList>>`
- `pub fn resolve_completion_doc(&self, file_id: FileId, ast_id: hir::AstId) -> Cancellable<Option<String>>` (extracts leading `/** ... */` Javadoc above a source declaration using `extract_javadoc_from_source`).

#### 6.2 LSP Capabilities & Handlers (`crates/java-analyzer/src/server.rs`)

- Advertise in `ServerCapabilities`:
  ```rust
  completion_provider: Some(CompletionOptions {
      resolve_provider: Some(true),
      trigger_characters: Some(vec![".".into(), ":".into(), "@".into()]),
      ..Default::default()
  }),
  ```
- Capture `CompletionClientCaps` during `initialize`:
  - `snippet_support`: `params.capabilities.text_document.completion.completion_item.snippet_support` (default `false`).
  - `label_details_support`: `params.capabilities.text_document.completion.completion_item.label_details_support` (default `false`).
- In `textDocument/completion`:
  - Select `snippet_edit` (with `InsertTextFormat::SNIPPET`) when `snippet_support == true` and `snippet_edit.is_some()`, otherwise `plain_edit` (`InsertTextFormat::PLAIN_TEXT`).
  - When `(` already immediately follows the replacement range in source text (e.g. editing an existing call `user.getN(0)`), strip trailing `(...)` from method edits so existing arguments are never duplicated!
  - Populate `label_details` when `label_details_support == true`; always populate `detail` as fallback.
  - Serialize `resolve_target` compactly into `CompletionItem.data` (`serde_json::Value`).
- In `completionItem/resolve`:
  - Deserialize `CompletionItem.data`.
  - For `workspace_decl`: call `analysis.resolve_completion_doc(file_id, ast_id)` and attach Markdown `Documentation::MarkupContent`.
  - For `binary_target`: call `lookup_binary_javadoc(resolved_jdk, &jar_companions, &target)` (reusing Spec 0006's `src.zip` & `-javadoc.jar` extractor) and attach Markdown `Documentation::MarkupContent`.

---

## Verification & Test Plan (TDD)

1. **`crates/hir` Unit Tests**:
   - `Visibility` extraction (`public`, `protected`, package-private, `private`, implicit `public` in interfaces/annotations/records/enum constants, implicit `private` enum constructors).
   - JLS §6.6 accessibility checks across nestmates, same-package classes, `protected` subclasses, and unrelated packages/modules.
   - Simple-name prefix & CamelCase index lookups respecting `VisibleScope` (`Main`/`Test` isolation, JPMS unexported `jdk.internal` filtering, JEP 238 MR-JAR overlay deduplication).
   - Salsa early-cutoff invariant test: editing a method body does **not** recompute `file_item_tree`, `module_index`, or `workspace_index`.
2. **`crates/ide` Unit Tests**:
   - Dot completion on workspace types, binary JDK types (`String`, `List`), generic chains (`box.getValue().`, `users.get(0).`), arrays (`arr.length`, `arr.clone()`), `this.`, `super.`, static `Type.`, and `Type::` method references.
   - JSpecify nullability rendering in completion details (`@NullMarked` / `@Nullable` → `User?` / `User!`).
   - Lexical scope completion: shadowing, forward-reference exclusion (`int x = 1; <cursor>; int later = 2;` excludes `later`), `for`/`foreach`/`try-with-resources`/`catch`/lambda parameters, `instanceof` pattern variables, static boundary enforcement, and compact source files.
   - Auto-import `additional_edits`: empty file, file with `package` only, sorted insertion among existing imports, skipping `java.lang` / same-package / already-imported types, and inline qualification (`java.sql.Date`) when `java.util.Date` is already imported.
   - Override stub completion inside `CLASS_BODY` (both empty line, after `@Override`, and bare `pri` / `pri { ... }` partial syntax) with generic type parameter substitution.
   - Expected-type ranking (`int n = <cursor>` ranks `int` candidates above `String` candidates).
   - Suppression inside `//` comments, `/* */` comments, and `"..."` string literals.
   - Existing parentheses preservation (`user.getN()` replaces `getN` with `getName`, not `getName()()`).
   - Source `/** ... */` Javadoc extraction via `resolve_completion_doc`.
3. **`crates/java-analyzer` LSP Integration Tests**:
   - End-to-end JSON-RPC tests for `textDocument/completion` with `snippetSupport: true` vs `snippetSupport: false`, UTF-16 multi-byte offset handling, auto-import `additionalTextEdits`, and `completionItem/resolve` Javadoc attachment (both workspace source Javadoc and JDK/JAR binary Javadoc).
4. **Benchmark & Workspace Verification Gate**:
   - `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings).
   - `cargo test --workspace --all-targets` (all passing).
   - Smoke-test `cargo xtask bench --repo plain-small=... --ops completion --warmup 1 --iterations 3` verifying 100% hit rate across all 7 Category E completion probes.

---

## Resolved Design Decisions

1. **Method Call Parentheses when `snippetSupport == false`**:
   - When `snippetSupport == true` (VS Code, Zed, Neovim `blink.cmp`/`nvim-cmp`, Helix), 0-arg methods insert `foo()$0` and multi-arg methods insert `foo($1)$0` (unless `(` already follows the cursor).
   - When `snippetSupport == false` (plain LSP clients / benchmark harness), `plain_edit` inserts `foo()` for 0-arg methods and bare `foo` for `>=1`-arg methods so plain clients never trap the cursor *after* `()` when arguments are required.
2. **Overloaded Methods in Completion Lists**:
   - Each distinct accessible overload of a method (`println()`, `println(int)`, `println(String)`, ...) appears as its **own** `CompletionItem` (using `labelDetails.detail = "(String x)"` and filtering shadowed/overridden superclass duplicates with the exact same erased parameter signature), matching IntelliJ IDEA and `jdtls`.
3. **Minimum Prefix Length for Unimported Auto-Import Types in Unqualified Scope**:
   - In explicit type/annotation/`new`/`import` positions (`new <cursor>`, `extends <cursor>`, `@<cursor>`), unimported types are queried immediately or after 1 character.
   - Inside general statement/expression blocks (`{ <cursor> }`), unimported classpath/workspace auto-import scanning starts at **1 uppercase character** (`H` → `HashMap`, `HashSet`, ...) or **2 lowercase characters** (`ha` → `HashMap`), returning `isIncomplete: true` on empty/1-lowercase-char prefixes so empty `{ <cursor> }` stays snappy and focused on locals, members, and keywords.
