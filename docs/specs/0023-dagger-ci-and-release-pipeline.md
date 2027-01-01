# Spec 0023: Dagger CI, Conformance & Hybrid Release Pipeline

Status: Done

## Motivation

Today `java-analyzer`'s build, verification, and release automation is split across three GitHub Actions workflows (`.github/workflows/{ci,nightly,release}.yml`) and ~450 lines of Bash task scripts embedded in `mise.toml`:

1. **Duplicated & fragile shell orchestration:** Corpus downloading (`xh` + `tar` + `mktemp`), parallel backgrounding (`pids+=($!)` + `wait -n`), and artifact wiring live in multi-hundred-line Bash blocks inside `mise.toml`.
2. **Cargo build-lock contention & redundant compilation:** When `conformance-report` fans out to `conformance-jdk` and `workspace-corpus` on a shared `target/` directory, sub-tasks re-invoke Cargo and block on the build directory lock (~95s wasted per nightly run).
3. **Host vs. CI environment drift:** Subtle runner differences (`CARGO_TERM_COLOR=always`, `.git`-only checkouts without `.jj/`, GitHub runner image upgrades, Node 20 → 24 transitions) only surface after pushing to GitHub.
4. **No hermetic local parity:** A contributor on macOS cannot run the exact Linux `ci`, `nightly`, static `musl` archive build, or universal `.vsix` packaging pipeline locally with shared content-addressed caching.

This spec replaces the Bash/YAML pipeline glue with a **Dagger module (`.dagger/`)** backed by `mise` locally and thin GitHub Actions wrappers in CI, while keeping all domain logic in Rust (`xtask`) and preserving native macOS/Windows release runners and bare-metal benchmarks.

---

## Goals

1. **Single programmable DAG for CI & Nightly:** Express `ci` (release-prep check, Clippy, workspace tests, Zed extension tests, VS Code extension compile/test) and `conformance-report` (OpenJDK + pinned corpora + 12-repo `workspace-corpus` + `CONFORMANCE.md`) as typed Dagger functions executable identically via `dagger call` locally and in GitHub Actions.
2. **Rust (`xtask`) owns logic; Dagger owns container & cache plumbing:** Keep SemVer checks, archive creation, SHA-256 manifests, `BUILD_INFO.json`, conformance runners, and `CONFORMANCE.md` rendering 100% in `xtask` — zero business logic rewritten outside Rust.
3. **Compile once, fan out cleanly:** Build release `java-analyzer` and `xtask` binaries in a single cached Dagger container step and pass the resulting `File` artifacts into parallel corpus evaluation containers with zero Cargo lock contention.
4. **Content-addressed corpus caching:** Fetch pinned Java corpora and OpenJDK tarballs via `dag.http(...)` so unchanged upstream archives are cached by Dagger/BuildKit across runs instead of re-downloaded every time.
5. **Hybrid cross-platform releases:** Build and smoke-test Linux static `musl` archives and the universal VS Code `.vsix` via Dagger while retaining native `macos-latest` and `windows-latest` GitHub Actions jobs (for real Darwin/Windows binary smoke tests) and GitHub-native SLSA provenance attestations (`actions/attest-build-provenance`).
6. **Ergonomic `mise` wrappers:** Keep familiar `mise run ci` / `mise run conformance-report` commands as thin wrappers over `dagger call`, alongside zero-Docker host `cargo` workflows and bare-metal `mise run bench`.

## Non-goals

- Replacing native `macos-latest` or `windows-latest` release jobs with Linux cross-compilers (`cargo-zigbuild` / `cargo-xwin`), which would forfeit native OS binary smoke testing.
- Running performance benchmarks (`mise run bench`, Spec 0018) inside Docker/Dagger containers, where container/VM overhead on macOS and shared runners would skew latency and RSS measurements.
- Rewriting `xtask` subcommands (`conformance`, `diag-conformance`, `report`, `release-prep`, `dist`) in TypeScript.
- Requiring Dagger Cloud (standard GitHub Actions cache `type=gha` is sufficient; Dagger Cloud remains optional).

---

## Relationship to Other Specs

- **Spec 0003 (`0003-java-parser-conformance-testing.md`) & Spec 0017 (`0017-automated-conformance-reporting.md`):** `cargo xtask conformance` and `cargo xtask report` remain unchanged CLI contracts; Dagger replaces the surrounding Bash fetch/fan-out scripts in `mise.toml`.
- **Spec 0018 (`0018-lsp-benchmark-suite.md`):** `bench`, `bench-fetch`, and `bench-plot` stay bare-metal host tasks in `mise.toml` so latency/RSS numbers remain uncontaminated by virtualization.
- **Spec 0020 (`0020-diagnostic-conformance-testing.md`):** `cargo xtask diag-conformance` slots into the `conformanceReport` Dagger DAG alongside parser conformance using the same cached OpenJDK/jtreg tree.
- **Spec 0022 (`0022-release-process-and-publishing.md`):** Archive naming, `SHA256SUMS`, `BUILD_INFO.json`, SLSA attestations, Draft `v*.*.*` releases, and rolling `nightly` promotion semantics remain identical; Spec 0023 refactors *how* the Linux, VSIX, CI, and nightly jobs execute.

---

## Resolved Design Decisions

### 1. Dagger SDK Language: First-Party TypeScript Module SDK (`.dagger/`) over Rust `dagger-sdk`

Although `java-analyzer` is a Rust repository, an evaluation of `dagger-sdk` on crates.io ruled out Rust for the Dagger layer:
- **No Dagger Module (`dagger call`) support:** `dagger-sdk` is a legacy client-only GraphQL wrapper (`dagger run cargo run ...`), lacking `dagger.json` module registration, `@func()` CLI introspection, `Directory`/`File` export verbs, and `dagger/dagger-for-github` `call:` integration.
- **Workspace & cold-start bloat:** Pulling `dagger-sdk` into Cargo adds `tokio`, `reqwest`, and GraphQL codegen (~100+ crates) to `Cargo.lock` and forces every cold CI runner to compile a host Rust orchestrator binary *before* the Dagger pipeline even starts.
- **Maintenance lag:** Community `dagger-sdk` releases lag behind upstream Dagger Engine schemas.

**Decision:** Use Dagger's **first-party TypeScript Module SDK (`@dagger.io/dagger`)** isolated in `.dagger/` (`dagger.json` at repo root with `"source": ".dagger"`). Node/TypeScript is already present in the repository (`editors/vscode`), `.dagger/` runs inside Dagger's own cached runtime container (zero host Node/Rust setup needed in CI), `Cargo.lock` stays completely untouched, and all non-trivial logic remains in Rust `xtask`.

### 2. Release Strategy: Hybrid (Dagger for Linux `musl` + VSIX + Release Notes; Native GHA for macOS & Windows)

Dagger Engine executes Linux containers only.
- **In Dagger:** `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (on `ubuntu-24.04-arm`), Linux unpacked archive smoke tests (`--version`, completion scripts, `sha256sum -c`), universal `.vsix` compilation/packaging, and `git-cliff` release-notes generation.
- **In Native GitHub Actions:** `aarch64-apple-darwin` & `x86_64-apple-darwin` (`macos-latest`), `x86_64-pc-windows-msvc` (`windows-latest`), native Darwin/Windows smoke tests, GitHub OIDC SLSA provenance (`actions/attest-build-provenance`), and `softprops/action-gh-release`.

### 3. Local `mise.toml` Relationship: Thin Wrappers Over `dagger call`

- Add `dagger = "latest"` to `[tools]` in `mise.toml`.
- `mise run ci`, `mise run conformance`, `mise run conformance-jdk`, `mise run workspace-corpus`, and `mise run conformance-report` become thin 1–3 line wrappers around `dagger call ...`, eliminating ~380 lines of Bash fetch/process management from `mise.toml`.
- Day-to-day inner-loop Rust commands (`cargo check`, `cargo test`, `cargo clippy`, `cargo xtask ...`), `mise run release-prep`, `mise run dist`, and bare-metal `mise run bench*` continue to run directly on the host with zero Docker/OrbStack requirement.

### 4. Base Images, Linux ARM64 & Caching Policy

- **Base container images:** Use floating major slim Bookworm tags (`rust:1-bookworm` matching `dtolnay/rust-toolchain@stable`, and `node:22-bookworm-slim` for VS Code extension builds) so CI tracks the latest stable Rust toolchain and Clippy lints.
- **Linux ARM64 (`aarch64-unknown-linux-musl`):** Run `dagger call dist-linux` natively on GitHub's `ubuntu-24.04-arm` runner rather than cross-compiling from `x86_64`, enabling a real native ARM64 archive smoke test inside a clean container prior to SLSA attestation.
- **Floating `workspace-corpus` caching:** Resolve each of the 12 `workspace-corpus` repositories' current default-branch commit SHA before calling `dag.http("https://github.com/<owner>/<repo>/archive/<sha>.tar.gz")` so unchanged upstream repositories hit BuildKit cache while upstream pushes invalidate automatically.
- **Optional Dagger Cloud passthrough:** Pass `cloud-token: ${{ secrets.DAGGER_CLOUD_TOKEN }}` in GitHub Actions alongside `EXPERIMENTAL_DAGGER_CACHE_CONFIG: type=gha,mode=max`, giving rich trace waterfalls and shared distributed cache when configured while falling back seamlessly to GitHub Actions cache on external fork PRs or when unset.

---

## Architecture & Pipeline Design

### 1. Repository Layout

```text
java-analyzer/
├── dagger.json                  # { "name": "java-analyzer", "engineVersion": "...", "sdk": { "source": "typescript" }, "source": ".dagger" }
├── .dagger/
│   ├── package.json             # TypeScript compiler dependency
│   ├── tsconfig.json
│   └── src/
│       ├── index.ts             # Thin @object / @func entrypoint facade
│       ├── pipelines/           # High-level multi-step workflows
│       │   ├── ci.ts            # Parallel Rust, Zed, and VS Code checks
│       │   ├── conformance.ts   # Parser/experimental/corpus fan-outs & report assembly
│       │   └── release.ts       # Static musl dist & git-cliff release notes
│       ├── jobs/                # Individual pipeline nodes (actions/jobs)
│       │   ├── build.ts         # Release binary compilation & resolution
│       │   ├── checks.ts        # Workspace/Zed/VS Code verification jobs
│       │   ├── conformance.ts   # Corpus evaluation, shard merge, diag & report jobs
│       │   └── release.ts       # Musl compile/package/smoke, VSIX & changelog jobs
│       └── utils/               # Shared config, containers, archives & selectors
│           ├── archive.ts       # Content-addressed tarball fetching & GitHub ref SHAs
│           ├── async.ts         # Bounded concurrency fan-out helper
│           ├── config.ts        # Image constants, ignore filters, corpus manifests
│           ├── containers.ts    # Reusable container builders & CacheVolumes
│           └── selectors.ts     # JDK/corpus selectors & target/tag resolution
├── mise.toml                    # Thin wrappers calling `dagger call ...` + host-native bench/release-prep/dist
└── .github/workflows/
    ├── ci.yml                   # Single `dagger call ci` job
    ├── nightly.yml              # `check-changes` gate -> `dagger call conformance-report` -> `release.yml`
    ├── post-release.yml         # `release: [published]` -> `publish-registries` & `update-doc-links`
    └── release.yml              # Dagger for prepare/linux-musl/vscode + native macOS/Windows + attest + publish
```

### 2. DAG Topology & Cache Isolation

```mermaid
flowchart LR
    Src["Filtered Workspace Directory"]
    CargoCache[("CacheVolume: cargo registry/git/target")]
    NpmCache[("CacheVolume: npm vscode")]

    subgraph CI["dagger call ci"]
        Prep["cargo xtask release-prep --check"]
        Clippy["cargo clippy --workspace --all-targets -- -D warnings"]
        Test["cargo test --workspace --all-targets"]
        Zed["editors/zed: cargo test"]
        VsCode["editors/vscode: npm ci && npm test"]
    end

    subgraph Nightly["dagger call conformance-report"]
        BuildBins["cargo build --release -p java-analyzer -p xtask"]
        HttpLibs["dag.http(...) pinned corpora"]
        HttpJdk["dag.http(...) OpenJDK src/"]
        HttpRepos["dag.http(...) 12 workspace repos"]
        ConfJdk["xtask conformance -> report.json"]
        WsCorpus["java-analyzer inspect -> <repo>.json + timings.tsv"]
        Report["xtask report --strict -> CONFORMANCE.md"]
    end

    Src --> Prep & Clippy & Test & Zed & VsCode & BuildBins
    CargoCache -.-> Prep & Clippy & Test & Zed & BuildBins
    NpmCache -.-> VsCode

    BuildBins --> ConfJdk & WsCorpus
    HttpLibs & HttpJdk --> ConfJdk
    HttpRepos --> WsCorpus
    Clippy & Test & ConfJdk & WsCorpus --> Report
```

#### Source Directory Filtering (Cache-Key Discipline)
All workspace inputs use `@argument({ defaultPath: "/", ignore: [...] })` excluding `target/`, `.jj/`, `.git/`, `editors/vscode/node_modules/`, `editors/vscode/out/`, `editors/vscode/*.vsix`, and `.dagger/` so irrelevant local artifacts never invalidate Rust or Node container layers:
- `zedCheck` mounts only `editors/zed` (`Cargo.toml`, `Cargo.lock`, `extension.toml`, `src/`).
- `vscodeCheck` / `packageVscode` mounts only `editors/vscode` (+ root `README.md` / `LICENSE-*` if needed by `vsce`).
- Only `releaseNotes` receives `.git` so `git-cliff` can walk tags and commit history.

#### Persistent Cache Volumes
| Cache Volume Key | Mount Path | Purpose |
|---|---|---|
| `ja-cargo-registry` | `/usr/local/cargo/registry` | Crates.io index & `.crate` archives |
| `ja-cargo-git` | `/usr/local/cargo/git` | Git dependencies |
| `ja-target-ci` | `/work/target` | Incremental dev/test/clippy artifacts |
| `ja-target-release-<triple>` | `/work/target` | Per-triple LTO release build cache |
| `ja-target-zed` | `/work/editors/zed/target` | Zed extension crate build cache |
| `ja-npm-vscode` | `/root/.npm` | npm package cache for `editors/vscode` |

---

### 3. Exposed Dagger Functions (`.dagger/src/index.ts`)

| Command | Returns | Description |
|---|---|---|
| `dagger call ci` | `Promise<void>` | Runs `rustCheck`, `zedCheck`, and `vscodeCheck` concurrently in one DAG; fails fast if any check fails. |
| `dagger call rust-check` | `Promise<void>` | Runs `cargo xtask release-prep --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace --all-targets`. |
| `dagger call zed-check` | `Promise<void>` | Runs `cargo test` inside `editors/zed`. |
| `dagger call vscode-check` | `Promise<void>` | Runs `npm ci && npm test` inside `editors/vscode`. |
| `dagger call conformance --jdk-spec=latest` | `Directory` | Compiles `xtask` once, unpacks pinned corpora (+ optional OpenJDK `src/`), runs `xtask conformance`, and returns the directory containing `report.json`. |
| `dagger call diag-conformance --phase=syntax --jdk-spec=latest` | `File` | Extracts `test/langtools/tools/javac` from the cached OpenJDK archive, runs `xtask diag-conformance`, and returns `diagnostics.json`. |
| `dagger call workspace-corpus --repos=""` | `Directory` | Compiles `java-analyzer` once, unpacks the 12 real-world repos, runs `java-analyzer inspect --json --show-errors`, and returns `*.json` + `timings.tsv`. |
| `dagger call conformance-report --strict --revision=...` | `Directory` | Runs Clippy, workspace tests, `conformance`, `diag-conformance`, and `workspace-corpus` in parallel without Cargo lock contention, then invokes `xtask report` and returns `CONFORMANCE.md` + JSON artifacts (`export --path=target/conformance`). |
| `dagger call dist-linux --target=<musl-triple> --tag=<tag>` | `Directory` | Builds static `musl` `java-analyzer`, packages via `xtask dist`, runs the Unix unpack + `--version` + completions + `sha256sum -c` smoke test inside a clean minimal container, and returns `target/dist` (`*.tar.gz`, `SHA256SUMS`, `BUILD_INFO.json`). |
| `dagger call package-vscode` | `File` | Runs `npm ci && npm run compile && npx vsce package` and returns the `.vsix` file. |
| `dagger call release-notes --tag=<tag>` | `File` | Runs `cargo xtask release-prep <ver> --check` (on `v*` tags) and `git-cliff` to produce `release-notes.md`. |

#### Corpus Caching Strategy
- **Pinned corpora (`commons-lang`, `jackson-core`, `guava`, `google-java-format`) & tagged OpenJDK (`jdk-<N>-ga`):** Fetched via shallow, secret-free `git fetch --depth 1 --no-tags` over Git smart HTTP and extracted with `git archive --format=tar` piped into GNU `tar` (removing `.git` inside the same step so only the requested subdirectories are cached). Avoiding `codeload.github.com` tarballs eliminates per-IP HTTP `429` throttling, and omitting ephemeral `GITHUB_TOKEN` secrets preserves BuildKit `type=gha` cache keys deterministically across runs.
- **Floating `workspace-corpus` & experimental repositories (`HEAD` / branch tips):** Resolved once per UTC day via `git ls-remote` (retried over Git smart HTTP protocol v2) into immutable 40-char commit SHAs before calling `fetchGithubTree(slug, sha)`. Repositories that haven't moved since the previous run hit BuildKit cache across days; repositories with new upstream commits automatically fetch the fresh tree.

---

### 4. GitHub Actions Workflows After Migration

1. **`.github/workflows/ci.yml`:**
   - Collapses the 3 separate `rust`, `zed`, and `vscode` jobs into a single `ci` job running `dagger/dagger-for-github@v8.4.1` with `call: ci` and `EXPERIMENTAL_DAGGER_CACHE_CONFIG: type=gha,mode=max`.
   - Eliminates host Node/Rust/Swatinem setup boilerplate and Node 20 action deprecation churn where possible.
2. **`.github/workflows/nightly.yml`:**
   - Retains the fast (<3s) `check-changes` job comparing `$GITHUB_SHA` against `BUILD_INFO.json` on the `nightly` release (ignoring `CONFORMANCE.md`-only refresh commits so automated report updates never re-trigger the next night's build, while honoring a `workflow_dispatch` `force` override).
   - `conformance` runs `dagger call conformance-report --revision="$GITHUB_SHA" export --path=target/conformance`, publishes `CONFORMANCE.md` to `$GITHUB_STEP_SUMMARY`, uploads the `nightly-conformance` artifact (`CONFORMANCE.md`, `report.json`, `diagnostics.json`, `workspace-corpus/*`), enforces `--strict`, and commits an updated root `CONFORMANCE.md` to `main` **only** when `xtask report --update-if-changed` detects substantive conformance metric changes (ignoring date, revision, and millisecond timing jitter).
   - `release-nightly` promotes `nightly` via `release.yml` when green, attaching `CONFORMANCE.md`, `conformance-report.json`, `diagnostics.json`, and `workspace-corpus-json.tar.gz` directly to the rolling `nightly` GitHub Release for permanent, non-expiring public access.
3. **`.github/workflows/release.yml`:**
   - `prepare` calls `dagger call release-notes --tag=... export --path=target/release-notes/release-notes.md`.
   - Linux `x86_64-unknown-linux-musl` (`ubuntu-latest`) and `aarch64-unknown-linux-musl` (`ubuntu-24.04-arm`) call `dagger call dist-linux --target=... --tag=... export --path=target/dist`, followed by `actions/attest-build-provenance@v2`.
   - `package-vscode` calls `dagger call package-vscode export --path=editors/vscode/java-analyzer.vsix`, followed by `actions/attest-build-provenance@v2`.
   - `build-macos` builds both `aarch64-apple-darwin` and `x86_64-apple-darwin` inside a single `macos-latest` job (reusing the native `aarch64` binary for `x86_64` completions to avoid acquiring a second scarce macOS arm64 runner), while `build-windows` builds `x86_64-pc-windows-msvc` on `windows-latest`; `publish` remains a native GitHub Actions step, while `publish-registries` and `update-doc-links` run in `.github/workflows/post-release.yml` on `release: [published]`.

---

### 5. Updated `mise.toml` Surface

```toml
[tools]
ast-grep = "latest"
dagger = "latest"
fd = "latest"
git-cliff = "latest"
jq = "latest"
jujutsu = "latest"
node = "lts"
ripgrep = "latest"
xh = "latest"
yq = "latest"

[tasks.ci]
description = "Run full CI suite (Rust, Zed, VS Code) hermetically via Dagger"
run = "dagger call ci"

[tasks.conformance]
description = "Run parser conformance against pinned library corpora via Dagger"
run = "dagger call conformance --jdk-spec=none export --path=target/conformance"

[tasks.conformance-jdk]
description = "Run parser conformance against pinned corpora + OpenJDK via Dagger"
run = 'dagger call conformance --jdk-spec="${1:-latest}" export --path=target/conformance'

[tasks.workspace-corpus]
description = "Inspect 12 real-world Java repositories in parallel via Dagger"
run = "dagger call workspace-corpus export --path=target/workspace-corpus"

[tasks.conformance-report]
description = "Run all verification tiers via Dagger and export CONFORMANCE.md"
# Forwards --strict and resolved jj/git revision into `dagger call conformance-report`
```

*(Host-native `[tasks.bench-fetch]`, `[tasks.bench]`, `[tasks.bench-plot]`, `[tasks.release-prep]`, `[tasks.release-notes]`, and `[tasks.dist]` remain unchanged.)*

---

## Verification & Acceptance Criteria (When Implemented)

1. `dagger functions` lists all documented entrypoints cleanly from a fresh clone.
2. `dagger call ci` (and `mise run ci`) passes locally and executes `release-prep --check`, workspace Clippy, workspace tests, Zed extension tests, and VS Code extension compile/tests.
3. `dagger call conformance-report --strict export --path=target/conformance-out` produces a deterministic `CONFORMANCE.md` with **PASS**, compiling `java-analyzer` and `xtask` once without Cargo lock contention.
4. `dagger call dist-linux --target=<host-linux-musl-triple> --tag=nightly export --path=target/dist` produces a static `musl` tarball that passes the embedded clean-container smoke test (`--version`, non-empty `bash`/`zsh`/`fish` completions, `SHA256SUMS`, and `BUILD_INFO.json`).
5. `dagger call package-vscode` exports a valid universal `.vsix`.
6. `.github/workflows/{ci,nightly,release}.yml` and `mise.toml` pass `yq` syntax validation (`yq '.' .github/workflows/*.yml > /dev/null` and `yq -p toml '.' mise.toml > /dev/null`).

