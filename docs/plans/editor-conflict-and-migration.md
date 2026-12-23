# Plan: Editor LSP Conflict Handling & Configuration Migration

Status: Planned

Tracked per `AGENTS.md` Rule 5. Covers detecting competing Java language servers and migrating existing Java LSP settings into `.java-analyzer.toml` (and future `javafmt.toml`) across both VS Code and the editor-agnostic CLI.

---

## 1. VS Code Extension API (`editors/vscode`)

### 1.1 Competing Java LSP Detection & Suppression *(Done)*
- On activation, check whether known competing Java LSP extensions (`redhat.java`, `oracle.oracle-java`, `asf.apache-netbeans-java`, `georgewfraser.vscode-javac`) are installed/active.
- Offer a non-blocking warning notification with:
  - **Manage Conflicting Extensions** (opens the Extensions view filtered to the detected IDs so the user can disable them for the workspace or globally).
  - **Don't Ask Again** (sets `javaAnalyzer.conflictCheck.enabled = false` in workspace settings, or global settings if no workspace is open, so the prompt is not repeated on next launch).

### 1.2 Settings Migration from `redhat.java` / `oracle.oracle-java` *(Planned)*
- Read `vscode.workspace.getConfiguration("java")` and offer a one-click **"Migrate Java Settings to `.java-analyzer.toml`"** action when non-default overrides are present:
  - `java.jdt.ls.java.home` / `java.configuration.runtimes` → `jdk = "..."` / `release = N` (only if not already uniquely inferred by `probe_workspace`).
  - `java.project.sourcePaths` → `sources.include` in `.java-analyzer.toml`.
  - `java.project.referencedLibraries` → `classpath` in `.java-analyzer.toml`.
  - *(Post-Spec 0014)* `java.format.settings.profile` → `pretty` / `oracle` / `google` / `palantir` preset in `javafmt.toml`.

---

## 2. Editor-Agnostic CLI (`java-analyzer configure --import`) *(Planned)*

- Extend `java-analyzer configure` (`crates/java-analyzer/src/configure.rs`) with `--import <source>` (or auto-detection during interactive `configure`):
  - **`.vscode/settings.json`:** Extract `java.jdt.ls.java.home`, `java.configuration.runtimes`, `java.project.sourcePaths`, and `java.project.referencedLibraries`.
  - **`.zed/settings.json`:** Extract `lsp.jdtls.settings` / `languages.Java` overrides and offer to add `"language_servers": ["java-analyzer", "!jdtls"]` to project `.zed/settings.json` when `jdtls` is not yet excluded.
  - **Eclipse `.classpath` / `.project`:** Extract `<classpathentry kind="src" .../>`, `<classpathentry kind="lib" .../>`, and JRE container release level.
- Emit only minimal deltas in `.java-analyzer.toml` (never hardcoding values already uniquely inferred from Maven/Gradle/Ant/Bazel/Mill/sbt/Elide/JBang).
