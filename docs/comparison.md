# Java Language Server Feature Comparison

This document compares **`java-analyzer`** against the established Java Language Server Protocol (LSP) implementations across four dimensions:

1. **Runtime, Licensing & Operational Profile**
2. **Standard LSP Feature Completeness**
3. **Refactorings, Quick-Fixes & Code Generation**
4. **Ecosystem, Build Systems, Formatting & Debugging**

For reproducible latency, memory (`peak_rss_mb` / `steady_rss_mb`), and hit-rate measurements across 9 repositories, see **[BENCHMARKS.md](../BENCHMARKS.md)**. For parser conformance across OpenJDK and real-world corpora, see **[CONFORMANCE.md](../CONFORMANCE.md)**.

---

## Servers Compared

| Server | Architecture & Frontend | Primary Editor Distributions |
| :--- | :--- | :--- |
| **`java-analyzer`** | Native Rust (`rowan` lossless CST + `salsa` incremental queries + `ristretto_classfile`) | Zed, VS Code / Open VSX, Neovim, Helix, Emacs (`stdio`) |
| **Eclipse JDT.LS (`jdtls`)** | Headless Eclipse OSGi runtime + Eclipse Compiler for Java (`ECJ`) | VS Code (`redhat.java`), Zed (`java`), Neovim (`nvim-jdtls`), Helix |
| **Oracle / NetBeans LSP (`nbls`)** | Apache NetBeans runtime + OpenJDK `nb-javac` compiler | VS Code (`oracle.oracle-java`, `asf.apache-netbeans-java`) |
| **`java-language-server` (`jls`)** | Lightweight JVM server over JDK `javax.tools` (`javac` Compiler API) | VS Code (`georgewfraser.vscode-javac`), generic LSP clients |
| **JetBrains IntelliJ Server** | Headless IntelliJ IDEA Ultimate PSI / UAST engine | VS Code & Cursor (`JetBrains.intellij-server`) |

> [!NOTE]
> **Status Legend for `java-analyzer`:**
> - **Yes ([`v0.1`][v0.1.0])** — Shipped in a tagged GitHub Release (e.g. [`v0.1.0`][v0.1.0]).
> - **Yes ([`v0.2`][v0.2.0] nightly)** — Landed and verified on `main` for the active milestone ([`v0.2.0`][v0.2.0]), available today in the rolling [`nightly`][nightly] build.
> - **Planned (`v0.X`)** — Scheduled on the pre-`1.0` [Roadmap](ROADMAP.md) with an assigned specification (unlinked until active or released).
> - **Post-`1.0`** — Desirable capability deferred past `v1.0.0` to keep the `1.0` scope focused.
> - **External (by design)** — Intentionally delegated to composable standard tools (e.g. DAP debuggers, build-tool test runners, or framework-specific companion LSPs) rather than bundling a monolithic IDE runtime.

---

## 1. Runtime, Licensing & Operational Profile

| Dimension | `java-analyzer` | Eclipse `jdtls` | Oracle / NetBeans `nbls` | `georgewfraser/jls` | JetBrains IntelliJ Server |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **License** | Apache-2.0 OR MIT | EPL-2.0 | Apache-2.0 | MIT | Proprietary (requires paid IntelliJ IDEA Ultimate subscription) |
| **Requires JVM to run server** | **No** (single static native binary) | Yes (JDK 21+) | Yes (JDK 21+) | Yes (JDK 17+) | Yes (JetBrains Runtime) |
| **Cold start latency** *(small/medium repo)* | **~10–50 ms** | ~2–12 s | ~3–15 s | ~1–4 s | ~4–15 s |
| **Steady-state RAM (RSS)** | **~25–90 MB** | ~400 MB – 1.5+ GB | ~500 MB – 1.5+ GB | ~250 – 700 MB | ~800 MB – 2+ GB |
| **Java language versions** | Java 8 – 27 (per-file/module `LanguageLevel`, preview JEPs, `#!` shebang) | Java 8 – latest GA | Java 8 – latest GA & EA (`nb-javac`) | Matches host `javac` | Java 8 – latest GA & preview |
| **Zero-config plain folders** | **Yes ([`v0.1`][v0.1.0], first-class)** | Limited (standalone file mode or manual `.classpath`) | Limited (Maven/Gradle-centric) | Partial (manual `java.classPath`) | Partial |
| **Pure `stdio` LSP portability** | **Yes ([`v0.1`][v0.1.0])** (zero custom URI schemes required) | Partial (`jdt://` binary URIs & custom refactor commands expect client shims) | Partial (tightly coupled to VS Code extension commands) | Yes | Tied to proprietary VS Code client |

---

## 2. Standard LSP Feature Completeness

| LSP Capability / Method | `java-analyzer` | Eclipse `jdtls` | Oracle / NetBeans `nbls` | `georgewfraser/jls` | JetBrains IntelliJ Server |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Document Sync & Lifecycle** | | | | | |
| `didOpen` / `didChange` (Full) / `didClose` | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | Yes | Yes |
| `didChange` (Incremental) | Planned (`v0.6` · Spec 0016) | Yes | Yes | Yes | Yes |
| `workspace/didChangeWatchedFiles` | Planned (`v0.6` · Spec 0015 Phase 3) | Yes | Yes | Yes | Yes |
| `$/progress` & request cancellation | Planned (`v0.6` · Spec 0016) *(Salsa cancellation wired in [`v0.1`][v0.1.0])* | Yes | Yes | Partial | Yes |
| **Navigation & Hierarchies** | | | | | |
| `textDocument/definition` (workspace sources) | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | Yes | Yes |
| `textDocument/definition` (JDK `src.zip`, `-sources.jar`, `.class` stubs) | **Yes ([`v0.1`][v0.1.0]; Maven/Gradle/Coursier/Ivy `-sources.jar` in [`v0.2`][v0.2.0] nightly)** (standard `file://` cache stubs; works in every editor) | Yes (requires `jdt://` client handler for `.class`) | Yes | Partial (requires `-sources.jar`) | Yes (Fernflower decompiler) |
| `textDocument/typeDefinition` | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | No | Yes |
| `textDocument/implementation` | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | No | Yes |
| `typeHierarchy/*` (`supertypes` & `subtypes`) | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | No | Yes |
| `callHierarchy/*` (`incomingCalls` & `outgoingCalls`) | Post-`1.0` | Yes | Yes | No | Yes |
| **Symbols, Search & References** | | | | | |
| `textDocument/documentSymbol` (outline) | **Yes ([`v0.1`][v0.1.0])** | Yes | Yes | Yes | Yes |
| `workspace/symbol` | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0011)** | Yes | Yes | Yes | Yes |
| `textDocument/references` | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0011)** | Yes | Yes | Yes | Yes |
| `textDocument/documentHighlight` | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0011)** | Yes | Yes | No | Yes |
| **Hover, Completion & Signatures** | | | | | |
| `textDocument/hover` (signatures, generics, Javadoc) | **Yes ([`v0.1`][v0.1.0]; `-javadoc.jar` HTML extraction in [`v0.2`][v0.2.0] nightly)** | Yes | Yes | Yes | Yes |
| `textDocument/hover` concise nullability (`T?` / `T!`, JSpecify 1.0) | **Yes ([`v0.1`][v0.1.0] · Spec 0021)** | No (raw annotations only) | No | No | Yes (contract rendering) |
| `textDocument/completion` (dot, scope, generics, auto-import, override) | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0010)** | Yes | Yes | Yes | Yes |
| `completionItem/resolve` (lazy Javadoc) | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0010)** | Yes | Yes | Yes | Yes |
| `textDocument/signatureHelp` | Planned (`v0.4` · Spec 0013) | Yes | Yes | Yes | Yes |
| **Diagnostics** | | | | | |
| Syntax & language-level errors | **Yes ([`v0.1`][v0.1.0] · Spec 0020A)** (`javac`-like headlines + `rustc`-style spans & `help:` hints) | Yes (ECJ messages) | Yes (`javac` messages) | Yes (`javac` messages) | Yes (IntelliJ messages) |
| Semantic / typecheck diagnostics | Planned (`v0.3` · Spec 0012 + 0020B) | Yes | Yes | Yes | Yes |
| JSpecify 1.0 (`@NullMarked`) & null-safety inspections | Planned (`v0.3` · Spec 0021-P2) *(model shipped in [`v0.1`][v0.1.0])* | Partial (Eclipse `@NonNullByDefault`; partial JSpecify) | Basic | No | Yes |
| **Editor Presentation & Formatting** | | | | | |
| `textDocument/inlayHint` (`var`, params, chains) | Planned (`v0.4` · Spec 0013) | Yes | Yes | No | Yes |
| `textDocument/semanticTokens` | Planned (`v0.4` · Spec 0013) | Yes | Yes | No | Yes |
| `textDocument/foldingRange` | Planned (`v0.4` · Spec 0013) | Yes | Yes | Yes | Yes |
| `textDocument/selectionRange` | Post-`1.0` | Yes | Yes | No | Yes |
| `textDocument/codeLens` (refs / impls / run) | Post-`1.0` | Yes | Yes | Partial (tests) | Yes |
| `textDocument/formatting` & `rangeFormatting` | Planned (`v0.5` · Spec 0014) | Yes | Yes | No | Yes |
| `textDocument/onTypeFormatting` | Post-`1.0` | Yes | Yes | No | Yes |

---

## 3. Refactorings, Quick-Fixes & Code Generation

| Refactoring / Code Action | `java-analyzer` | Eclipse `jdtls` | Oracle / NetBeans `nbls` | `georgewfraser/jls` | JetBrains IntelliJ Server |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Rename** | | | | | |
| `prepareRename` + `rename` (locals, fields, override-aware methods, types) | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0011)** (including top-level `.java` `RenameFile`) | Yes | Yes | Basic | Yes |
| `workspace/willRenameFiles` (update `package` & imports on file move) | Post-`1.0` | Yes | Yes | No | Yes |
| **Imports & Quick-Fixes (`quickfix` / `source`)** | | | | | |
| Auto-import on completion | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0010)** | Yes | Yes | Yes | Yes |
| Auto-import unresolved symbol quick-fix | Planned (`v0.3` · Spec 0012) | Yes | Yes | Yes | Yes |
| Organize / remove unused imports | Planned (`v0.3` · Spec 0012) | Yes | Yes | Partial | Yes |
| Implement missing interface / abstract methods | Planned (`v0.3` · Spec 0012) | Yes | Yes | Yes | Yes |
| Fix `package` mismatch / workspace config conflict | **Yes ([`v0.1`][v0.1.0] · Spec 0004)** | Yes | Yes | No | Yes |
| New Java type templates (`class`, `interface`, `record`, `enum`, `package-info`, `module-info`) | Planned (`v0.3` · Spec 0012) | Yes (via VS Code client) | Yes | No | Yes |
| Add `throws` / surround with `try-catch` | Post-`1.0` | Yes | Yes | Basic | Yes |
| Create missing method / field / class from usage | Post-`1.0` | Yes | Yes | No | Yes |
| **Code Generation** | | | | | |
| Override superclass / interface method (`@Override` stub) | **Yes ([`v0.2`][v0.2.0] nightly · Spec 0010)** | Yes | Yes | No | Yes |
| Generate constructors, getters/setters, `equals`/`hashCode`, `toString` | Post-`1.0` | Yes | Yes | No | Yes |
| **Structural Refactorings (`refactor.*`)** | | | | | |
| Extract variable (`var` / explicit) | Planned (`v0.5` · Spec 0014 hotspot extract) · general Post-`1.0` | Yes | Yes | No | Yes |
| Extract method / constant / field | Post-`1.0` | Yes | Yes | No | Yes |
| Inline variable / method | Post-`1.0` | Yes | Yes | No | Yes |
| Change method signature / Move class | Post-`1.0` | Yes (requires client command UI) | Yes | No | Yes |
| Syntax modernization (anonymous ↔ lambda, `class` → `record`, pattern `switch`) | Post-`1.0` | Yes | Yes | No | Yes |

---

## 4. Ecosystem, Build Systems, Formatting & Debugging

| Feature Area | `java-analyzer` | Eclipse `jdtls` | Oracle / NetBeans `nbls` | `georgewfraser/jls` | JetBrains IntelliJ Server |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Build Systems & Project Layout** | | | | | |
| Plain folders & custom source layouts (`.java-analyzer.toml`) | **Yes ([`v0.1`][v0.1.0])** | Partial | Limited | Partial | Partial |
| JEP 458 multi-file source launch & JEP 512 compact `#!` scripts | **Yes ([`v0.1`][v0.1.0])** | Partial | Yes | Partial | Yes |
| Maven (`pom.xml`, multi-module, parent POMs) | **Yes ([`v0.1`][v0.1.0] layout; [`v0.2`][v0.2.0] nightly `~/.m2` & `.pom` closure · Spec 0015)** | Yes (bundled `m2e`) | Yes | Yes (reads `~/.m2`) | Yes |
| Gradle (`build.gradle`, `build.gradle.kts`, version catalogs) | **Yes ([`v0.1`][v0.1.0] layout; [`v0.2`][v0.2.0] nightly `~/.gradle` & `classpath_command` · Spec 0015)** | Yes (bundled `Buildship`) | Yes | Partial (reads `~/.gradle`) | Yes |
| Ant + Ivy (`build.xml`, `ivy.xml`) | **Yes ([`v0.1`][v0.1.0] layout; [`v0.2`][v0.2.0] nightly `~/.ivy2` cache · Spec 0015)** | No (requires Eclipse `.classpath`) | Partial | No | Partial |
| Bazel, Mill, sbt, Elide, JBang | **Yes ([`v0.2`][v0.2.0] nightly manifest & local-cache resolution · Spec 0004 & 0015)** | Via external BSP/plugins | No | Via manual `classPath` | Bazel built-in; sbt via plugin |
| JPMS (`module-info.java`, JEP 511 `import module`) | **Yes ([`v0.1`][v0.1.0] · Spec 0009)** | Yes | Yes | Limited | Yes |
| JEP 238 Multi-Release JARs & source roots (`src/main/java<N>`) | **Yes ([`v0.1`][v0.1.0] · Spec 0006 & 0009)** | Partial (MR-JARs; manual source overlays) | Partial | No | Yes |
| CLI workspace health inspector & config wizard | **Yes ([`v0.1`][v0.1.0] — `java-analyzer inspect` & `configure`)** | No | No | No | No |
| **Formatting** | | | | | |
| Built-in lossless formatter library (`crates/java-fmt`) | Planned (`v0.5` · Spec 0014) | Yes (Eclipse XML formatter) | Yes (NetBeans formatter) | No | Yes (IntelliJ formatter) |
| Standalone native CLI + drop-in `google-java-format` & `palantir-java-format` binaries | Planned (`v0.5` · Spec 0014) | No | No | No | No |
| **Debugging & Test Execution** | | | | | |
| Debug Adapter Protocol (DAP / JDWP) | **External (by design)** — pairs with standard `java-debug` / editor DAP | Via OSGi plugin (`vscode-java-debug`) | Bundled (NetBeans JDI DAP) | Basic (`org.javacs.debug`) | Bundled (IntelliJ DAP) |
| JUnit / TestNG test runner UI | **External (by design)** — build tool or editor test adapter | Via OSGi plugin (`vscode-java-test`) | Bundled | Basic (CodeLens) | Bundled |
| **Bytecode, Annotation Processing & Frameworks** | | | | | |
| Binary `.class` viewing without source JARs | **Yes ([`v0.1`][v0.1.0] — pure-Rust stub synthesis)** · bytecode view in `v0.6` (Spec 0015 Phase 2) | Via decompiler plugin (Fernflower/CFR) | Yes (`javap`-style stubs) | No | Yes (Fernflower decompiler) |
| `javac` Annotation Processors (`APT` — MapStruct, Immutables, AutoValue) | **Indexes generated sources** (`target/generated-sources`, `build/generated`); never executes arbitrary JVM processors in-process | Yes (runs APT in-process) | Yes (runs APT in-process) | Partial | Yes |
| Lombok (`@Data`, `@Builder`, etc.) | Not built-in (requires `delombok`; AST synthesis evaluated post-`1.0`) | Via `-javaagent:lombok.jar` | Partial | No | Yes (bundled plugin) |
| Framework intelligence (Spring Boot, Quarkus, Jakarta EE, Micronaut) | **External (by design)** — standard Java annotations work; framework DSLs live in companion LSPs | Via companion extensions (`sts4`, `lsp4mp`, Quarkus) | Partial (Micronaut / GraalVM) | No | Yes (Spring / Jakarta built in) |

---

## Summary: When to Choose Which

- **Choose `java-analyzer`** when you want instant startup (`< 50 ms`), a tiny memory footprint (`< 100 MB`), zero-config support across plain folders, scripts, Maven, Gradle, Ant+Ivy, Bazel, Mill, sbt, Elide, and JBang, modern Java 8–27 + JSpecify nullability, and clean, standard `stdio` LSP behavior across Zed, Neovim, Helix, VS Code, and Emacs without spinning up a multi-gigabyte background JVM.
- **Choose Eclipse `jdtls` or Oracle `nbls`** when you want an open-source, full-featured JVM IDE backend today with mature structural refactorings, in-process `javac`/ECJ annotation processing, Lombok (`jdtls`), and bundled VS Code debug/test packs — and can afford multi-second startup and ~0.5–1.5+ GB RAM per workspace.
- **Choose JetBrains IntelliJ Server** when you already hold an IntelliJ IDEA Ultimate subscription, work in VS Code/Cursor on large Spring Boot / Kotlin+Java / Bazel monorepos, and want IntelliJ's proprietary inspections and refactorings remotely driving your editor.

[v0.1.0]: https://github.com/java-analyzer/java-analyzer/releases/tag/v0.1.0
[v0.2.0]: https://github.com/java-analyzer/java-analyzer/releases/tag/nightly
[nightly]: https://github.com/java-analyzer/java-analyzer/releases/tag/nightly
