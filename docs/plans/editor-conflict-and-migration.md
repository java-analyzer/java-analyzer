# Plan: Editor LSP Conflict Handling & Configuration Migration

Status: Planned

Tracked per `AGENTS.md` Rule 5. Covers detecting competing Java language servers and migrating existing Java LSP settings into `.java-analyzer.toml` (and future `javafmt.toml`) across both VS Code and the editor-agnostic CLI.

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Status | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|--------|-------|------------------|--------------------------|----------------------------------|
| ~~**1.1 VS Code conflict detection & suppression**~~ | Done | — | High | `v0.1.0` | [Spec 0022](../specs/0022-release-process-and-publishing.md) | Shipped in `editors/vscode/src/conflicts.ts` |
| **1.2 VS Code settings migration** | Planned | `S–M` | High | `v0.2.0` – `v0.3.0` *(formatter in `v0.5.0`)* | Track 2 + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) + [Spec 0014](../specs/0014-java-formatting.md) | Delegate minimal-delta synthesis to CLI (no TS duplication) |
| **2. CLI `java-analyzer configure --import`** | Planned | `M` | High | `v0.3.0` – `v0.6.0` | [Spec 0004](../specs/0004-lightweight-project-and-workspace-model.md) + [0004-workspace-model-followups.md](0004-workspace-model-followups.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | JSONC comment stripping & minimal-delta TOML output |

---

## 1. VS Code Extension API (`editors/vscode`)

### ~~1.1 Competing Java LSP Detection & Suppression~~ *(Done)*
- On activation, check whether known competing Java LSP extensions (`redhat.java`, `oracle.oracle-java`, `asf.apache-netbeans-java`, `georgewfraser.vscode-javac`) are installed/active.
- Offer a non-blocking warning notification with:
  - **Manage Conflicting Extensions** (opens the Extensions view filtered to the detected IDs so the user can disable them for the workspace or globally).
  - **Don't Ask Again** (sets `javaAnalyzer.conflictCheck.enabled = false` in workspace settings, or global settings if no workspace is open, so the prompt is not repeated on next launch).

### 1.2 Settings Migration from `redhat.java` / `oracle.oracle-java` *(Planned)*

**Effort:** `S–M` | **Est. Scope:** ~1–2 days | **Value:** High | **Target Milestone:** `v0.2.0` – `v0.3.0` *(`javafmt.toml` profile extension in `v0.5.0`)* | **Recommended Pairing:** Track 2 (`java-analyzer configure --import`) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) (*Migrating from VS Code Java* how-to) + [Spec 0014](../specs/0014-java-formatting.md) (`v0.5.0` formatter preset mapping)

- **Scope:**
  - Read `vscode.workspace.getConfiguration("java")` and offer a one-click **"Migrate Java Settings to `.java-analyzer.toml`"** action when non-default overrides are present:
    - `java.jdt.ls.java.home` / `java.configuration.runtimes` → `jdk = "..."` / `release = N` (only if not already uniquely inferred by `probe_workspace`).
    - `java.project.sourcePaths` → `sources.include` in `.java-analyzer.toml`.
    - `java.project.referencedLibraries` → `classpath` in `.java-analyzer.toml`.
    - *(Post-Spec 0014)* `java.format.settings.profile` → `pretty` / `oracle` / `google` / `palantir` preset in `javafmt.toml`.
- **Implementation Details & Touchpoints:**
  - Extend `editors/vscode/src/conflicts.ts` and `editors/vscode/src/extension.ts` to inspect non-default `vscode.workspace.getConfiguration("java")` values and register a `javaAnalyzer.migrateJavaSettings` command + toast action.
  - Delegate `.java-analyzer.toml` delta synthesis to `java-analyzer configure --import` (passing live VS Code config JSON via stdin/args so user-scope settings work too) rather than duplicating `probe_workspace` minimal-delta logic in TypeScript.
- **Constraints & Pairing Rationale:**
  - Wait on Track 2 so VS Code and CLI share a single authoritative migration path; defer `java.format.settings.profile` mapping until [Spec 0014](../specs/0014-java-formatting.md) defines `javafmt.toml` in `v0.5.0`.

---

## 2. Editor-Agnostic CLI (`java-analyzer configure --import`) *(Planned)*

**Effort:** `M` | **Est. Scope:** ~2–3 days | **Value:** High | **Target Milestone:** `v0.3.0` – `v0.6.0` | **Recommended Pairing:** [Spec 0004](../specs/0004-lightweight-project-and-workspace-model.md) + [0004-workspace-model-followups.md](0004-workspace-model-followups.md) (interactive `configure` TUI) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)

- **Scope:**
  - Extend `java-analyzer configure` (`crates/java-analyzer/src/configure.rs`) with `--import <source>` (or auto-detection during interactive `configure`):
    - **`.vscode/settings.json`:** Extract `java.jdt.ls.java.home`, `java.configuration.runtimes`, `java.project.sourcePaths`, and `java.project.referencedLibraries`.
    - **`.zed/settings.json`:** Extract `lsp.jdtls.settings` / `languages.Java` overrides and offer to add `"language_servers": ["java-analyzer", "!jdtls"]` to project `.zed/settings.json` when `jdtls` is not yet excluded.
    - **Eclipse `.classpath` / `.project`:** Extract `<classpathentry kind="src" .../>`, `<classpathentry kind="lib" .../>`, and JRE container release level.
  - Emit only minimal deltas in `.java-analyzer.toml` (never hardcoding values already uniquely inferred from Maven/Gradle/Ant/Bazel/Mill/sbt/Elide/JBang).
- **Implementation Details & Touchpoints:**
  - Add `--import <auto|vscode|zed|eclipse>` to `ConfigureArgs` (`crates/java-analyzer/src/cli.rs` and `crates/java-analyzer/src/configure.rs`), regenerate `crates/java-analyzer/java-analyzer.usage.kdl`, and smoke-test the CLI end-to-end per `AGENTS.md` Rule 7.
  - Strip JSONC `//` / `/* */` comments and trailing commas before parsing `.vscode/settings.json` and `.zed/settings.json` with `serde_json`; parse Eclipse `.classpath` / `.project` via existing `roxmltree` helpers (`crates/java-analyzer/src/workspace_config/xml.rs`).
  - Feed imported values through `render_minimal_toml(&probe, &desired)` so settings already uniquely inferred from build manifests are omitted.
  - Require explicit `--write-editor-settings` or interactive confirmation before editing `.zed/settings.json` to add `"language_servers": ["java-analyzer", "!jdtls"]`.
- **Constraints & Pairing Rationale:**
  - Powers Track 1.2 without duplicating inference logic in editors and pairs cleanly with the interactive `configure` TUI ([0004-workspace-model-followups.md](0004-workspace-model-followups.md)) and [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) migration guides.
