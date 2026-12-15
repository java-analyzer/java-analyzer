# Spec 0025: Sharded Multi-Runner Nightly Conformance Pipeline

Status: Accepted

## Motivation

Following Spec 0023 (Dagger migration) and Spec 0024 (20-release OpenJDK `8..=27` + preview matrix), `.github/workflows/nightly.yml` executes `dagger call conformance-report` inside a **single** 4-vCPU `ubuntu-latest` runner:

1. **Single-runner CPU & GHA cache saturation:** One job concurrently runs `cargo clippy`, `cargo test`, 4 pinned library corpora, 20 OpenJDK source archives (`8..=27`, ~4 GB compressed) + 16 preview jtreg suites (296,929 files), `diag-conformance`, and 12 floating `workspace-corpus` repositories, exporting all layers into one monolithic `EXPERIMENTAL_DAGGER_CACHE_CONFIG: type=gha,mode=max` cache tree against GitHub's 10 GB repository cache eviction ceiling.
2. **Duplicate Dagger startup for `--strict`:** Because artifact upload and step summary publishing must run even when `--strict` fails, `nightly.yml` currently invokes `dagger call conformance-report` a second time with `--strict`, paying multi-minute GHA cache import/export overhead.
3. **Coarse failure blast radius & future JDK growth:** A transient upstream tarball failure in one repository forces re-running the entire 40-corpus + 12-repo monolith, and adding JDK 28+ releases will further stretch single-runner disk and cache budgets.

This spec splits the nightly GitHub Actions conformance pipeline into a **`build-bins` setup job**, a **5-shard matrix capped at 3 concurrent runners (`max-parallel: 3`)**, and a lightweight **`assemble-report` fan-in job**, while preserving `mise run conformance-report` (`dagger call conformance-report`) for single-command local execution.

---

## Goals

1. **Compile Release Binaries Once (`build-bins`):** Build Linux `java-analyzer` and `xtask` once per nightly run and distribute them to downstream shards and `assemble-report` so corpus shards skip Rust LTO compilation altogether.
2. **Bounded 3-Runner Parallelism (`max-parallel: 3`):** Partition nightly verification across 5 independent shard jobs scheduled across at most 3 concurrent `ubuntu-latest` runners (`strategy: { max-parallel: 3, fail-fast: false }`).
3. **Balanced 3-Way OpenJDK Sharding (~1.3 GB/shard):** Split the 40 parser corpora evenly across 3 release-range shards (`libs + 8..14`, `15..21`, `22..27` — 14, 14, and 12 corpora respectively) with isolated per-shard GHA cache scopes (`scope=conformance-<shard>`).
4. **Lossless Single-Pass Fan-In (`assemble-report`):** Merge parser shard JSONs via `xtask conformance --merge`, assemble `CONFORMANCE.md`, and record the `--strict` verdict in a single container pass (<10s) before publishing step summaries, uploading artifacts, enforcing `--strict`, and idempotently syncing `origin/main`.
5. **Byte-for-Byte Report Parity:** Produce identical `report.json` source ordering and identical `CONFORMANCE.md` output between the sharded CI pipeline and local `mise run conformance-report`.

## Non-goals

- Running `conformance-experimental` (`jdk-head` / `valhalla`) in the scheduled nightly workflow (remains local/manual-only per Spec 0024).
- Changing `report.json` (schema v1), `diagnostics.json`, `workspace-corpus` JSON schemas, or `CONFORMANCE.md` formatting.
- Removing or breaking the single-command local `mise run conformance-report` / `dagger call conformance-report` workflow.
- Modifying `release.yml` platform build targets.

---

## Relationship to Other Specs

- **Amends Spec 0023 (`0023-dagger-ci-and-release-pipeline.md`):** Replaces the single monolithic `conformance` job in `.github/workflows/nightly.yml` with `build-bins` -> `conformance-shard` (`max-parallel: 3`) -> `assemble-report`, and exposes `releaseBins`, `checksAndDiag`, `assembleReport`, and optional prebuilt binary arguments in `.dagger/`.
- **Amends Spec 0024 (`0024-multi-jdk-and-preview-conformance.md`):** Adds `--include-pinned` control to `dagger call conformance` so OpenJDK range shards (`8..14`, `15..21`, `22..27`) partition `8..=27` without duplicating the 4 pinned library corpora, while keeping `conformance-experimental` manual/local-only.
- **Preserves Spec 0017 (`0017-automated-conformance-reporting.md`):** Keeps all report assembly, normalization, and `--strict` verdict rules inside Rust `xtask report`.

---

## Design

### 1. Pipeline Topology (`Layout B`, `max-parallel: 3`)

```mermaid
flowchart TD
    Check["check-changes (~4s)"]
    Bins["build-bins (~1.5m)<br/>dagger call release-bins -> java-analyzer + xtask"]
    subgraph Matrix["conformance-shard (max-parallel: 3, fail-fast: false)"]
        S1["parser-jdk-8-14 (~1.5m, ~1.25 GB)<br/>4 pinned libs + JDK 8..14 + preview 12..14 (14 corpora)"]
        S2["parser-jdk-15-21 (~1.5m, ~1.35 GB)<br/>JDK 15..21 + preview 15..21 (14 corpora)"]
        S3["parser-jdk-22-27 (~1.5m, ~1.40 GB)<br/>JDK 22..27 + preview 22..27 (12 corpora)"]
        S4["workspace-corpus (~45s, ~0.6 GB)<br/>12 Maven/Gradle/Ant repositories"]
        S5["checks-and-diag (~2m, ~1.2 GB)<br/>cargo clippy + cargo test + diag-conformance"]
    end
    Assemble["assemble-report (~10s)<br/>xtask conformance --merge + xtask report + verdict.txt + idempotent origin/main sync"]
    Release["release-nightly (release.yml)<br/>Promote rolling nightly prerelease"]

    Check --> Bins
    Bins --> S1 & S2 & S3 & S4 & S5
    S1 & S2 & S3 & S4 & S5 --> Assemble
    Assemble --> Release
```

#### Jobs & Shard Matrix Definition

1. **`build-bins` (`needs: check-changes`):**
   - Runs `dagger call release-bins export --path=target/release-bins` with `EXPERIMENTAL_DAGGER_CACHE_CONFIG: type=gha,mode=max,scope=conformance-bins`.
   - Uploads `target/release-bins/{java-analyzer,xtask}` as workflow artifact `nightly-release-bins` (`retention-days: 1`).

2. **`conformance-shard` (`needs: [check-changes, build-bins]`, `strategy: { max-parallel: 3, fail-fast: false }`):**

| Shard ID | Dagger Invocation (using prebuilt binaries) | Exported Artifact (`shard-<id>`) | Corpora / Scope Size |
|---|---|---|---|
| `parser-jdk-8-14` | `conformance --jdk-spec=8..14 --include-pinned=true --xtask-bin=...` | `01-parser-jdk-8-14.json` | 14 corpora / ~1.25 GB |
| `parser-jdk-15-21` | `conformance --jdk-spec=15..21 --include-pinned=false --xtask-bin=...` | `02-parser-jdk-15-21.json` | 14 corpora / ~1.35 GB |
| `parser-jdk-22-27` | `conformance --jdk-spec=22..27 --include-pinned=false --xtask-bin=...` | `03-parser-jdk-22-27.json` | 12 corpora / ~1.40 GB |
| `workspace-corpus` | `workspace-corpus --java-analyzer-bin=...` | `workspace-corpus/{<repo>.json,timings.tsv}` | 12 repos / ~0.60 GB |
| `checks-and-diag` | `checks-and-diag --phase=syntax --jdk-spec=latest --xtask-bin=...` | `clippy.txt`, `test-output.txt`, `diagnostics.json` | Clippy + tests + jtreg / ~1.20 GB |

- Each shard sets `EXPERIMENTAL_DAGGER_CACHE_CONFIG: type=gha,mode=max,scope=conformance-${{ matrix.shard }}` so shards only import/export their own cached archives (and Cargo test cache on `checks-and-diag`).
- Because `parser-*` and `workspace-corpus` receive prebuilt `xtask` / `java-analyzer` binaries, they execute purely inside `debian:bookworm-slim` + `alpine` containers with zero Rust toolchain pull or Cargo compilation.

---

### 2. Dagger Module Additions (`.dagger/src/`)

All binary-Mounting helpers in `.dagger/src/` MUST pass `{ permissions: 0o755 }` to `.withFile("/usr/local/bin/...", binFile, { permissions: 0o755 })` so binaries remain executable even after `actions/upload-artifact@v4` / `actions/download-artifact@v4` round-trips strip POSIX mode bits on the host.

1. **`releaseBins(source): Promise<Directory>`:**
   - Compiles `java-analyzer` and `xtask` via `buildReleaseBins(source)` and returns a `Directory` containing `java-analyzer` and `xtask`.

2. **Optional Prebuilt Binary Fallback on Existing & New Entrypoints:**
   - `conformance(source, jdkSpec = "latest", previewVariants = "auto", includePinned = true, xtaskBin?: File)`
   - `workspaceCorpus(source, repos = "", javaAnalyzerBin?: File)`
   - `diagConformance(source, phase = "syntax", jdkSpec = "latest", xtaskBin?: File)`
   - `syncConformanceReport(source, candidate, existing?: File, xtaskBin?: File)`
   - Whenever `xtaskBin` / `javaAnalyzerBin` is provided, `buildReleaseBins(source)` is bypassed; when omitted (e.g. local `mise run conformance-jdk` or `mise run workspace-corpus`), it builds from `source` as before.

3. **`checksAndDiag(source, phase = "syntax", jdkSpec = "latest", xtaskBin?: File): Promise<Directory>`:**
   - Resolves `xtask = xtaskBin ?? (await buildReleaseBins(rustSource)).xtask`.
   - Runs `captureClippyAndTests(rustSource)` and `runDiagConformance(xtask, phase, jdkSpec)` in parallel and returns `{ clippy.txt, test-output.txt, diagnostics.json }`.
   - Never aborts the Dagger export when Clippy or a unit test fails so `assemble-report` can always render Section 1 failure tables in `CONFORMANCE.md` before failing the strict gate.

4. **`assembleReport(...) : Promise<Directory>`:**
   - Signature:
     ```ts
     @func()
     async assembleReport(
       @argument({ defaultPath: "/", ignore: REPORT_WORKSPACE_IGNORE })
       source: Directory,
       parserShardsDir: Directory,
       workspaceCorpusDir: Directory,
       checksAndDiagDir: Directory,
       revision = "unknown",
       xtaskBin?: File,
     ): Promise<Directory>
     ```
   - Reads `parserShardsDir.entries()`, filters `*.json` sorted lexicographically (`01-parser-jdk-8-14.json`, `02-parser-jdk-15-21.json`, `03-parser-jdk-22-27.json`), and merges them via `xtask conformance --merge ... --out /out/conformance` into a single `report.json` whose `sources` array order matches a monolithic `--jdk-spec=all` run byte-for-byte.
   - Reads `clippy.txt` (`pass` | `fail`), `test-output.txt`, and `diagnostics.json` from `checksAndDiagDir`.
   - Invokes `xtask report` to produce `CONFORMANCE.md` and `repo-root/CONFORMANCE.md`, evaluates `xtask report --strict` in the same container to write `verdict.txt` (`pass` or `fail`), and returns `{ CONFORMANCE.md, repo-root/CONFORMANCE.md, report.json, diagnostics.json, workspace-corpus/, verdict.txt }`.

---

### 3. Single-Pass Verdict & Idempotent `main` Sync in `assemble-report`

In `.github/workflows/nightly.yml`, the `assemble-report` job (`needs: [check-changes, build-bins, conformance-shard]`):
1. Downloads `nightly-release-bins` and all `shard-*` artifacts into `target/shards/`.
2. Runs `dagger --progress plain call assemble-report ... --xtask-bin=target/release-bins/xtask export --path=target/conformance` (omitting `EXPERIMENTAL_DAGGER_CACHE_CONFIG` since `assemble-report` only runs `debian:bookworm-slim` + prebuilt `xtask` over local JSON files in <10s).
3. Publishes `target/conformance/CONFORMANCE.md` to `$GITHUB_STEP_SUMMARY` (`if: always()`).
4. Uploads the unified `nightly-conformance` artifact (`CONFORMANCE.md`, `report.json`, `diagnostics.json`, `workspace-corpus/*`) (`if: always()`, preserving 100% compatibility with `release.yml`, which depends on `needs: [check-changes, assemble-report]`).
5. Enforces the strict verdict directly from `target/conformance/verdict.txt` (`test "$(cat target/conformance/verdict.txt)" = "pass"`).
6. Executes the idempotent `origin/main` refresh loop (`git fetch origin main` + `sync-conformance-report --xtask-bin=target/release-bins/xtask` against `origin/main:CONFORMANCE.md` + fast-forward `git push origin HEAD:main`).

---

## Resolved Design Decisions

1. **Shared `build-bins` setup job over per-shard Rust LTO builds:** A dedicated `build-bins` job builds Linux `java-analyzer` and `xtask` once via `dagger call release-bins`, avoiding 4x redundant LTO release compilations on new commits and keeping `assemble-report` under 10 seconds, while all Dagger entrypoints fall back to `buildReleaseBins(source)` when called locally without `--xtask-bin` / `--java-analyzer-bin`.
2. **3 balanced OpenJDK parser shards (`8..14`, `15..21`, `22..27`):** Splits the 40 parser corpora into 14, 14, and 12 corpora (~1.25–1.40 GB compressed tarballs per shard), giving 5 total matrix jobs scheduled across `max-parallel: 3` with `--include-pinned=true` only on the first shard (`8..14`).
3. **`conformance-experimental` stays local/manual-only:** `jdk-head` and `valhalla` remain opt-in via `mise run conformance-experimental` (Spec 0024) rather than running in the scheduled nightly workflow.

---

## Verification & Acceptance Criteria

1. Unit/integration tests verify `conformance --include-pinned=false` omits pinned libraries and that merging `01-parser-jdk-8-14.json` (`includePinned=true`) + `02-parser-jdk-15-21.json` (`includePinned=false`) + `03-parser-jdk-22-27.json` (`includePinned=false`) produces the exact same `report.json` source list order as `--jdk-spec=all`.
2. Local Dagger smoke test of `release-bins`, sharded `conformance` (`--include-pinned=true` / `false` with `--xtask-bin`), and `assemble-report` against real/synthetic shard outputs verifies executable permissions (`0o755`), `verdict.txt` (`pass` vs `fail` while still exporting `CONFORMANCE.md` failure tables), and `sync-conformance-report --xtask-bin=...`.
3. `.github/workflows/nightly.yml` passes `yq` validation, enforces `max-parallel: 3`, wires `release-nightly` to `needs: [check-changes, assemble-report]`, preserves the `nightly-conformance` artifact layout expected by `.github/workflows/release.yml`, and retains `mise run conformance-report` local compatibility.
