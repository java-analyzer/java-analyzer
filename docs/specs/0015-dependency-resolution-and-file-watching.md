# Spec 0015: Dependency Resolution, Binary Sources & Live File Watching

Status: Accepted

## Motivation

`java-analyzer` already introspects compile-time `ModuleDependency::Maven` coordinates from Maven, Gradle, Ant+Ivy, Bazel, Mill, sbt, Elide, and JBang manifests (`crates/java-analyzer/src/workspace_config/`), and `materialize_binary_location` (`crates/java-analyzer/src/classpath_loader/`) already prefers real `.java` sources from JDK `src.zip` or companion `*-sources.jar` archives over synthesized stubs. However:

1. **`ModuleDependency::Maven` coordinates are currently skipped:** `load_classpath` (`crates/java-analyzer/src/classpath_loader/mod.rs`) only loads `ModuleDependency::Path` entries and the JDK. As a result, third-party dependencies in Maven, Gradle, sbt, Mill, and JBang projects are absent from `ClasspathIndex`, causing unresolved types in hover/completion/goto-definition today and blocking live semantic typechecking in **Spec 0012**.
2. **Gradle/Coursier companion layouts & missing sources:** `discover_jar_companions` only checks the same directory as the `.jar` (which works for `~/.m2/repository`, not Gradle's `~/.gradle/caches/modules-2/files-2.1/<g>/<a>/<v>/<hash>/`), and when no `-sources.jar` is present, users only see bare signature stubs rather than rich bytecode disassembly or an optional source download.
3. **No live manifest watching:** Editing `pom.xml`, `build.gradle*`, `.java-analyzer.toml`, or `package-info.java` requires restarting the server because `workspace/didChangeWatchedFiles` is not yet wired.

*(Note: Tier 2 manifest introspectors and `usage-config` unification from the `v0.6.0` roadmap are already complete on `main`.)*

---

## Goals

1. **Phase 1 — Local Cache Resolution & Source-First Go to Definition:**
   - Resolve `ModuleDependency::Maven` coordinates against local caches (`~/.m2`, `~/.gradle`, Coursier, `~/.ivy2`) with zero network calls.
   - Discover companion `*-sources.jar` and `*-javadoc.jar` across both flat (`~/.m2`) and hashed (`~/.gradle`) cache layouts so Go to Definition opens real `.java` sources whenever cached locally.
   - Walk local `.pom` transitive compile dependencies (cycle- and depth-guarded) and execute configured `classpath_command` overrides.
2. **Phase 2 — Rich Bytecode Fallback & Opt-In Source Fetching:**
   - Enrich binary fallbacks when no `-sources.jar` exists using `ristretto_classfile` (already in the workspace) and `*-javadoc.jar`, plus an optional `java-analyzer/viewBytecode` inspection view.
   - Support opt-in on-demand `*-sources.jar` downloading for cached Maven coordinates when local sources are missing.
3. **Phase 3 — Live File Watching (`workspace/didChangeWatchedFiles`):**
   - Re-probe workspace layout and classpath incrementally when build manifests, `.java-analyzer.toml`, `package-info.java`, or `module-info.java` change on disk.

## Non-goals (for this spec)

- Full Maven/Gradle build execution or dependency downloading of binary `.jar`s themselves (users still run `mvn`/`gradle`/`sbt`/`mill` to populate caches, or configure `classpath_command`).
- Decompiling `.class` bytecode back into high-level Java source (we use real `-sources.jar` when available and `javap`-style disassembled bytecode / stubs otherwise).

---

## Detailed Design

### Phase 1: Local Cache Resolution & `classpath_command` (`crates/java-analyzer/src/classpath_loader/`)

1. **Local Cache Lookup Order for `ModuleDependency::Maven { group, artifact, version, classifier, scope }`:**
   - **Maven local repository (`$M2_REPO` or `~/.m2/repository`):**
     - `<group_path>/<artifact>/<version>/<artifact>-<version>[-<classifier>].jar`
     - Sibling `<artifact>-<version>-sources.jar` and `<artifact>-<version>-javadoc.jar`.
   - **Gradle module cache (`$GRADLE_USER_HOME/caches/modules-2/files-2.1` or `~/.gradle/caches/modules-2/files-2.1`):**
     - `<group>/<artifact>/<version>/<hash>/<artifact>-<version>[-<classifier>].jar`
     - **Sibling-hash companion lookup:** scan `<group>/<artifact>/<version>/*/` for `<artifact>-<version>-sources.jar` and `<artifact>-<version>-javadoc.jar`.
   - **Coursier cache (`$COURSIER_CACHE`, macOS `~/Library/Caches/Coursier/v1`, Linux `~/.cache/coursier/v1`, Windows `%LOCALAPPDATA%/Coursier/Cache/v1`):**
     - Match `https/<host>/.../<group_path>/<artifact>/<version>/<artifact>-<version>.jar` and sibling `-sources.jar` / `-javadoc.jar`.
   - **Ivy local cache (`~/.ivy2/cache`):**
     - `<group>/<artifact>/jars/<artifact>-<version>.jar` and `sources/<artifact>-<version>-sources.jar`.
   - **Versionless (`"*"`) coordinates:** When a BOM-managed coordinate still has `version == "*"`, select the highest cached semver directory under `<group>/<artifact>/` if present.

2. **Local Transitive POM Closure:**
   - When a resolved `.jar` has a sibling/cached `.pom`, parse `<dependencies>` (via `roxmltree`, already in workspace):
     - Include `compile` and `runtime` (or `default`) scopes; skip `<optional>true</optional>`, `test`, and `provided` transitively.
     - Honor `<exclusions>` and `<dependencyManagement>` versions from the POM/parent chain.
     - Guard against cycles and cap depth (e.g. `max_depth = 16`) with deterministic `BTreeSet` deduplication.

3. **`classpath_command` Execution:**
   - When `.java-analyzer.toml` specifies `classpath_command = [...]`, execute it in `workspace_dir` with a bounded timeout (e.g. `30s`), parse classpath entries split on platform path separator (`:` / `;`) or newlines, index each `.jar` / class directory, and run `discover_jar_companions` (including Gradle sibling-hash lookup) on every returned JAR.

### Phase 2: Rich Bytecode Fallback & Opt-In Source Fetch (`crates/ide/src/binary/` + `crates/java-analyzer/`)

1. **Enriched Stub / Bytecode Fallback:**
   - `ristretto_classfile 0.35` already decodes method `Code` attributes, constant pools, `LineNumberTable`, and `LocalVariableTable`.
   - When no `-sources.jar` / `src.zip` is available, `materialize_binary_location` can render either clean `.java` stubs (with `*-javadoc.jar` doc comments) or `.java` stubs with `javap -c`-style disassembled bytecode comments inside method bodies, keeping valid `.java` syntax so every editor highlights and navigates it cleanly.
   - Optionally expose a `java-analyzer/viewBytecode` LSP request (and `Show Bytecode` code action) for full `javap -v`-style classfile inspection (constant pool, access flags, attributes, instructions).

2. **Opt-In On-Demand `-sources.jar` Fetch:**
   - Add `fetch_sources: bool` (default `false`) and `maven_repositories: Vec<String>` (default `["https://repo1.maven.org/maven2"]`) to `WorkspaceSettings` in `toml_config.rs`.
   - When enabled and Go to Definition targets a Maven artifact whose local `-sources.jar` is missing, download `<group_path>/<artifact>/<version>/<artifact>-<version>-sources.jar` into `~/.cache/java-analyzer/sources/` and materialize the `.java` file from it.

### Phase 3: Live File Watching (`workspace/didChangeWatchedFiles`)

- Advertise/register watchers (via `client/registerCapability` when supported, plus handling static `workspace/didChangeWatchedFiles` notifications) for:
  - Build manifests (`pom.xml`, `build.gradle*`, `settings.gradle*`, `build.xml`, `ivy.xml`, `MODULE.bazel`, `BUILD.bazel`, `build.mill*`, `build.sbt`, `elide.*`, `jbang.properties`, `.java-analyzer.toml`, `java-analyzer.toml`)
  - `package-info.java`, `module-info.java`, and `.java` create/delete events.
- Debounce manifest changes and run `probe_workspace` + `load_classpath` on a background thread, swapping `GlobalState` atomically via `apply_workspace_probe` without blocking in-flight requests.

---

## Verification Strategy

1. **Unit tests (`crates/java-analyzer/src/classpath_loader/tests.rs`):**
   - Synthetic `~/.m2`, `~/.gradle` (sibling-hash `-sources.jar`), Coursier, and `~/.ivy2` caches verifying JAR loading, transitive `.pom` closure, exclusion/optional filtering, and `materialize_binary_location` preferring `-sources.jar`.
   - `classpath_command` execution and timeout/failure resilience.
   - Bytecode disassembly rendering on parsed `.class` bytes.
2. **LSP integration tests (`crates/java-analyzer/tests/`):**
   - End-to-end `textDocument/definition` into a cached dependency `-sources.jar` vs. bytecode/stub fallback.
   - `workspace/didChangeWatchedFiles` updating workspace layout/diagnostics when a manifest or `package-info.java` changes.

---

## Resolved Design Decisions

1. **Phasing & Pull-Forward (`v0.2.0`):** **Phase 1** (local `~/.m2` / `~/.gradle` / Coursier / `~/.ivy2` resolution, sibling-hash `*-sources.jar` & `*-javadoc.jar` discovery, local transitive `.pom` closure, and `classpath_command`) is pulled forward into **`v0.2.0`** scope.
2. **Binary Fallback (`binary_view`):** Defaults to `"stub"` (clean `.java` declaration stubs enriched with Javadoc from cached `*-javadoc.jar` artifacts when present), configurable to `"bytecode"` for inline `javap -c` disassembled bytecode comments (plus optional on-demand `Show Bytecode` in Phase 2).
3. **On-Demand `-sources.jar` Network Fetch:** Opt-in (`fetch_sources = false` by default), keeping `java-analyzer` strictly offline unless explicitly enabled.
