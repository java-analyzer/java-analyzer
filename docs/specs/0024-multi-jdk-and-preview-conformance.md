# Spec 0024: Multi-JDK Release Matrix, Preview Variants & Experimental Conformance

Status: Accepted

## Motivation

Today `dagger call conformance` (`mise run conformance-jdk`) and `conformance-report` only evaluate a **single** OpenJDK release (`jdk-27-ga`) parsed at `LanguageLevel::latest()` (`Release(27), preview: false`):

1. **Historical language-level blind spot (`8..=26`):** `crates/syntax` supports every Java release from `Release::FLOOR` (`8`) to `Release::LATEST` (`27`), including release-dependent contextual keywords (`_` as an identifier in Java 8, `var` below 10, `yield` below 14, `record` below 16, `sealed`/`permits`/`non-sealed` below 17, `when` guards, and `module` imports below 25). Parsing only `jdk-27-ga` at `--release 27` never exercises real-world JDK 8–26 source trees at their own declared `--release <N>`.
2. **Preview syntax blind spot (`--enable-preview`):** OpenJDK's `src/` standard library mostly avoids preview syntax, while preview language syntax variations (e.g. switch expressions in 12–13, text blocks in 13–14, records and `instanceof` patterns in 14–15, sealed classes in 15–16, switch/record patterns in 17–20, unnamed variables in 21, compact source files in 21–24, module imports in 23–24, and newer preview JEPs in 25–27) live in `test/langtools/tools/javac` jtreg preview fixtures (`@enablePreview` / `--enable-preview`).
3. **Upcoming mainline & Project Valhalla readiness:** Ahead of upcoming JDK preview releases and Project Valhalla (`value class`, `T!`/`T?` null-restricted types, Spec 0021), we need a dedicated, non-blocking experimental conformance target wired up and ready to measure syntax coverage without coupling experimental grammar work to baseline CI.

This spec extends `xtask conformance`, `xtask report`, `.dagger/`, and `mise.toml` to run parser conformance across **every integer release `8..=27`** (or any caller-selected subset), evaluate **`--enable-preview` syntax variants**, and expose a separate **`conformance-experimental`** target for upcoming preview and Valhalla repositories.

---

## Goals

1. **Full Integer Release Coverage (`8..=27`):** Pin and evaluate official OpenJDK GA source corpora for every integer Java release from `Release::FLOOR` (`8`) through `Release::LATEST` (`27`), parsing each JDK `N` corpus at its matching `LanguageLevel { release: Release(N), preview: false }`.
2. **Arbitrary Subset Selection (`--jdk-spec`):** Allow selecting `all` (`8..=27`), `lts` (`8,11,17,21,25`), `latest` (`27`), `none`, or any comma-separated combination of single releases and inclusive ranges (e.g. `8,17,21..27`).
3. **`--enable-preview` Syntax Variant Coverage:** For selected releases that carry preview syntax variations, extract positive preview jtreg fixtures (`@enablePreview` / `@compile ... --enable-preview`) from `test/langtools/tools/javac` and evaluate them at `LanguageLevel { release: Release(N), preview: true }`.
4. **Multi-Core Execution in `xtask conformance`:** Parallelize per-file isolated parsing across worker threads and accept per-source `LanguageLevel` metadata in a single `xtask conformance` invocation so the full 20-JDK matrix runs efficiently and emits one unified `report.json`.
5. **Separate Experimental / Upcoming-Preview Suite (`conformance-experimental`):** Provide an independent, report-only target (`dagger call conformance-experimental` / `mise run conformance-experimental`) against `openjdk/jdk` (`master` HEAD with `--preview`) and `openjdk/valhalla` (`lworld` HEAD with `--preview`).

## Non-goals (for this spec)

- Implementing new parser grammar support for Project Valhalla (`value class`, `T!`/`T?` type suffixes) or unannounced JDK 28+ preview syntax features — adding language support for those features is separate follow-up work once measured by `conformance-experimental`.
- Running full `javac` differential attribution across all 20 historical JDK toolchains inside containers (only OpenJDK source/jtreg archives are fetched; `xtask` remains a pure-Rust static binary).
- Changing `workspace-corpus` (the 12 external Maven/Gradle/Ant repositories in Section 3 of `CONFORMANCE.md`).

---

## Relationship to Other Specs

- **Amends Spec 0003 (`0003-java-parser-conformance-testing.md`):** Delivers multi-level `jdk-src` and `openjdk-langtools` preview corpus execution with per-source `LanguageLevel` tagging.
- **Amends Spec 0017 (`0017-automated-conformance-reporting.md`):** Adds a `Level` column to Section 2 of `CONFORMANCE.md` (`latest`, `Java 8`, `Java 21 (preview)`, etc.) while keeping `report.json` schema v1 backwards-compatible via optional fields.
- **Amends Spec 0023 (`0023-dagger-ci-and-release-pipeline.md`):** Generalizes `--jdk-spec` to set/range expressions and adds `dagger call conformance-experimental`.
- **Pairs with Spec 0021 (`0021-nullability-and-null-restricted-types.md`):** Prepares the Valhalla (`openjdk/valhalla` `lworld`) syntax conformance harness ahead of Java 28+ null-restricted and value-class parser work.

---

## Design

### 1. JDK Release Manifest & Repository Layouts (`8..=27`)

OpenJDK's repository and tag conventions changed twice across `8..=27` (pre-JPMS forest in JDK 8, build-number GA tags in JDK 9–11, and `-ga` tags in unified `openjdk/jdk` from JDK 12+):

| Release(s) | Upstream GitHub Repo | Pinned GA Tag Pattern | Java Source Subdirectories |
|---|---|---|---|
| **Java 8** | `openjdk/jdk8u` | `jdk8u442-ga` | `jdk/src/share/classes`, `langtools/src/share/classes` |
| **Java 9** | `openjdk/jdk` *(or `openjdk/jdk9u`)* | `jdk-9+181` | `jdk/src` + `langtools/src` *(forest)* or `src` *(verified at unpack time)* |
| **Java 10** | `openjdk/jdk` | `jdk-10+46` | `src` |
| **Java 11** | `openjdk/jdk` | `jdk-11+28` (`jdk-11-ga`) | `src` |
| **Java 12 – 27** | `openjdk/jdk` | `jdk-<N>-ga` | `src` (plus `test/langtools/tools/javac` for preview variants) |

All GA archive URLs are immutable tag tarballs fetched via `dag.http(...)`, so BuildKit caches every downloaded JDK tarball permanently across local and CI runs.

---

### 2. Subset Selector Grammar (`--jdk-spec`)

Accepted by `dagger call conformance --jdk-spec=...`, `dagger call conformance-report --jdk-spec=...`, and `mise run conformance-jdk [spec]`:

| Token | Expansion |
|---|---|
| `none` | `[]` (pinned library corpora only) |
| `latest` | `[27]` (or highest entry in the release manifest) |
| `lts` | `[8, 11, 17, 21, 25]` |
| `all` | `[8, 9, 10, ..., 27]` (every supported integer release `FLOOR..=LATEST`) |
| `<N>` | Single integer release in `8..=27` (e.g. `17`) |
| `<A>..<B>` / `<A>-<B>` | Inclusive integer range in `8..=27` (e.g. `21..27`) |
| `<expr>,<expr>` | Union of selectors, deduplicated and sorted ascending (e.g. `8,17,21..25,latest`) |

Invalid release numbers (outside `8..=27` or `A > B`) fail fast with a clear usage error.

#### Default Selection
- **`mise run conformance-jdk` (interactive local default):** Defaults to `latest` (`27`) for fast inner-loop checks, while `mise run conformance-jdk all` or `mise run conformance-jdk 8,17,21..27` runs any subset.
- **`dagger call conformance-report` / Nightly CI:** Defaults to `all` (`8..=27` + preview variants) so `CONFORMANCE.md` and nightly compliance cover every supported JVM version, while still accepting `--jdk-spec=<subset>` for targeted local report runs.

---

### 3. `--enable-preview` Syntax Variants

Controlled via `--preview-variants` (`auto` | `all` | `none`, default `auto`):

1. **Which releases run a preview variant under `auto`:**
   - Every selected release `N >= 12` (Java 12 introduced `--enable-preview` via JEP 12; `8..=11` had no JEP 12 preview language features).
2. **How the preview corpus is extracted (`jdk-<N>-preview`):**
   - From `jdk-<N>`'s `test/langtools/tools/javac` tree, extract `.java` files that:
     - Carry a jtreg `@enablePreview` tag or `@compile` action with `--enable-preview` (and no `/fail` expectation), **and**
     - Do not carry `@compile/fail` or parser-error negative tags.
   - Each extracted `jdk-<N>-preview` corpus is evaluated as `Kind::Valid` with `LanguageLevel { release: Release(N), preview: true }`.
   - If a release's `test/langtools/tools/javac` has 0 matching positive preview files, it is recorded as skipped/omitted cleanly rather than failing.

*(Additionally, `xtask` unit/conformance tests verify that positive jtreg preview header filtering excludes `@compile/fail` negative cases and helper files.)*

---

### 4. `cargo xtask conformance` Enhancements

#### Per-Source Language Level & IDs
Extend `cargo xtask conformance` so multiple releases and preview variants execute in a single invocation without breaking existing flags:

```text
--valid <SPEC>     Directory (or ID=DIR[@RELEASE[+preview]]) of valid .java files (repeatable)
--invalid <SPEC>   Directory (or ID=DIR[@RELEASE[+preview]]) of invalid .java files (repeatable)
--jobs <N>         Worker threads for parallel file parsing [available parallelism]
```

Examples:
- Backwards-compatible bare path: `--valid /corpora/guava` → `id = "guava"`, uses CLI `--release` / `--preview` default (`latest`).
- Per-source level spec:
  - `--valid jdk-8=/corpora/jdk-8@8` → `id = "jdk-8"`, `LanguageLevel { release: 8, preview: false }`
  - `--valid jdk-21-preview=/corpora/jdk-21-preview@21+preview` → `id = "jdk-21-preview"`, `LanguageLevel { release: 21, preview: true }`

#### Scoped `known-divergences.toml`
Allow an optional `source` field on `[[divergence]]` entries:
```toml
[[divergence]]
source = "jdk-8" # optional; matches all sources if omitted
path = "..."
reason = "..."
```

#### Schema-Compatible `report.json` & `CONFORMANCE.md`
- Each source object in `report.json` gains `"level": "8"` or `"level": "21-preview"` (existing fields `id`, `dir`, `kind`, `files`, `conforming`, `critical`, `gaps`, `knownDivergences`, `skippedFiles` remain unchanged).
- `CONFORMANCE.md` Section 2 includes the `Level` column so readers can see exact per-JDK and per-preview conformance at a glance.

---

### 5. Experimental / Upcoming-Preview Conformance (`conformance-experimental`)

Expose a standalone, opt-in Dagger function and `mise` task separate from `conformance-report`:

```bash
# Run all experimental syntax corpora (upcoming OpenJDK mainline + Project Valhalla)
mise run conformance-experimental

# Run a single experimental target
mise run conformance-experimental valhalla
mise run conformance-experimental jdk-head
```

Dagger signature:
```ts
conformanceExperimental(
  source: Directory,
  targets = "all", // "all" | "jdk-head" | "valhalla" (comma-separated)
): Promise<Directory>
```

| Target ID | Upstream Repo & Branch | Extracted Corpora | Parsed `LanguageLevel` | Purpose |
|---|---|---|---|---|
| `jdk-head` | `openjdk/jdk` (`master` HEAD SHA) | `src` + positive `@enablePreview` jtreg fixtures under `test/langtools/tools/javac` | `Release::LATEST` + `preview: true` | Upcoming JDK preview JEPs before GA tag |
| `valhalla` | `openjdk/valhalla` (`lworld` HEAD SHA) | `src` + positive fixtures under `test/langtools/tools/javac/valhalla` | `Release::LATEST` + `preview: true` | Value classes (`value class`/`record`, JEP 401) & null-restricted types (`T!`/`T?`) |

- **Caching:** Resolves the current branch HEAD SHA via `resolveGithubHeadShas` (daily cache key) and fetches the immutable `<sha>.tar.gz` archive via `dag.http(...)`.
- **Report-only contract:** Exports `target/conformance-experimental/{report.json,report.md,failures/}` and exits `0` regardless of syntax gaps so contributors can inspect failure histograms (`push_message_histogram`) when scoping future preview/Valhalla parser specs.

---

## Resolved Design Decisions

1. **Default `--jdk-spec`:** `mise run conformance-report` (and nightly CI) defaults to `--jdk-spec=all` (`8..=27` + preview variants), while `mise run conformance-jdk` defaults to `latest` unless given an explicit selector (e.g. `mise run conformance-jdk 8,17,21..27`).
2. **`--enable-preview` variant corpus (`12..=27`):** Evaluates positive `@enablePreview` / `--enable-preview` jtreg files extracted from `test/langtools/tools/javac` at `LanguageLevel { release: Release(N), preview: true }` (avoiding redundant re-parsing of `src/`, since `preview: true` is a strict superset of `preview: false` on non-preview `src/` trees).
3. **Initial `conformance-experimental` targets:** Targets `jdk-head` (`openjdk/jdk` `master` HEAD) and `valhalla` (`openjdk/valhalla` `lworld` HEAD) with `--preview`, remaining report-only and non-blocking while Valhalla/upcoming preview grammar support is tracked as separate work.
