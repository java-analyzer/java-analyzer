# Deferred Follow-Ups: Benchmark Suite & Historical Comparisons

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0018](../specs/0018-lsp-benchmark-suite.md).

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **1. Historical comparisons & regression diffing** | `M` | High | `v0.6.0` → `v1.0.0` | [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + Spec 0016 + `v1.0.0` 9-Repo Sign-Off ([ROADMAP.md](../ROADMAP.md)) | Newly added capabilities must not look like regressions |
| **2. OS disk / page-cache clearing (`--clear-disk-cache`)** | `S` | Medium | `v0.6.0` | [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + Spec 0016 ([ROADMAP.md](../ROADMAP.md)) | Requires elevation; must fail loudly if unavailable |
| **3. Apples-to-apples fairness invariants** | `M–L` | High | `v0.2.0` – `v0.6.0` | [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) + `v1.0.0` Sign-Off ([ROADMAP.md](../ROADMAP.md)) | Cross-server isolation & hit-rate intersection parity |

---

## 1. Multi-Run Historical Benchmark Comparisons & Regression Diffing

**Effort:** `M` | **Est. Scope:** ~2–3 days | **Value:** High | **Target Milestone:** `v0.6.0` → `v1.0.0` | **Recommended Pairing:** [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + Spec 0016 (`v0.6.0` scale tuning) + `v1.0.0` 9-Repo Benchmark Sign-Off ([ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - Deferred until Phase 1–2 features stabilize (around Spec 0016 — Scale, Responsiveness & Editor Polish), since feature additions during Specs 0008–0015 intentionally change the work performed by `java-analyzer`.
  - When implemented, any historical comparison between saved `results.json` snapshots MUST explicitly surface what changed between runs so deltas remain scientifically meaningful:
    - Exact version changes for every benchmarked server (`java-analyzer` commit/rev, `jdtls` milestone/build, `jls` version, `nbls` version)
    - JDK / JVM version and launch flag / configuration changes
    - Host hardware / OS differences
    - Newly added or changed LSP capabilities in the Capability Coverage Matrix (e.g., `completion`, `references`, `rename`, `diagnostics`)
- **Implementation Details & Touchpoints:**
  - Add `cargo xtask bench-diff <baseline.json> <candidate.json>` (or `--baseline <path>` on `bench-plot`) in `xtask/src/cli.rs` and `xtask/src/bench/{report,charts,html}.rs`.
  - Diff `EnvironmentInfo` (`xtask/src/bench/env.rs`), server binary versions/revisions, JVM flags, OS/CPU hardware, and advertised LSP capability sets (`xtask/src/bench/ops.rs`) prominently before rendering cold-ready, peak-RSS, and p50/p95 latency deltas.
- **Constraints & Pairing Rationale:**
  - Explicitly annotate capability deltas so work added by new milestones (`diagnostics` in `v0.3.0`, `formatting` in `v0.5.0`) is never misread as a performance regression ahead of the `v1.0.0` 9-repo sign-off.

## 2. OS Disk / Page-Cache Clearing Before Cold Starts (`--clear-disk-cache`)

**Effort:** `S` | **Est. Scope:** ~0.5–1 day | **Value:** Medium | **Target Milestone:** `v0.6.0` | **Recommended Pairing:** [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + Spec 0016 (`v0.6.0` in [ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - Before each Phase 1 cold start, flush the OS filesystem page cache so every server reads source files, JDK modules, and JARs from a genuinely cold disk state rather than inheriting warm OS buffers from the preceding server:
    - **macOS:** `sync` + `purge` (via user-authorized elevation; fail loudly with an actionable hint if unavailable rather than silently running with warm OS cache).
    - **Linux:** `sync` + writing `3` to `/proc/sys/vm/drop_caches`.
  - Record `disk_cache_cleared: bool` in `results.json` (`EnvironmentInfo`) and the report header so cold-OS-cache runs are explicitly labeled.
- **Implementation Details & Touchpoints:**
  - Add `--clear-disk-cache` to `BenchCliArgs` (`xtask/src/cli.rs`) and run the platform cache-flush step before each Phase 1 cold-start spawn in `xtask/src/bench/runner.rs`, failing loudly with an actionable error if unprivileged.
  - Add `#[serde(default)] pub disk_cache_cleared: bool` to `EnvironmentInfo` (`xtask/src/bench/env.rs` / `report.rs`) to preserve backwards compatibility with existing `results.json` snapshots.
- **Constraints & Pairing Rationale:**
  - Keep `--clear-disk-cache` opt-in so standard unprivileged CI/developer runs continue working without sudo while local release-benchmarking sessions get true cold-disk measurements.

## 3. Apples-to-Apples Fairness Invariants

**Effort:** `M–L` | **Est. Scope:** ~3–5 days *(incremental: intersection parity `S`, `--trials <N>` `S–M`, `--isolate-workspace` + `--prefetch-deps` `M`)* | **Value:** High | **Target Milestone:** `v0.2.0` – `v0.6.0` | **Recommended Pairing:** [Spec 0018](../specs/0018-lsp-benchmark-suite.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) (`/benchmarks/report/` portal) + `v1.0.0` Benchmark Sign-Off ([ROADMAP.md](../ROADMAP.md))

- **Scope:**
  - **Clean Workspace Isolation (`--isolate-workspace`):** Run each server against a pristine copy of each repository (copy-on-write clone or cleanup of server-generated artifacts like `.project`, `.classpath`, `.settings/`, `.gradle/`, `.nb-gradle/`, `build/`, `target/`) so one server's side effects never accelerate or break the next server.
  - **Offline Dependency Prefetch (`--prefetch-deps`):** Pre-populate Maven/Gradle local caches (`~/.m2`, `~/.gradle`) before timed runs so cold starts measure LSP project import & indexing rather than Maven Central download variance, while keeping each server's own index/workspace cache 100% cold.
  - **Identical Runtime Environment:** Pin identical `JAVA_HOME`, `LC_ALL=C`, and CPU/power conditions across all servers, and record active `JAVA_HOME` and server JVM flags (`-Xmx`, etc.) in `results.json`.
  - **Strict Capability & Hit-Rate Parity:** Highlight apples-to-apples comparisons over the **intersection** of repos, tiers, shapes, and operations where all compared servers both advertise the capability and achieve valid semantic hits (`hit_rate > 0%`), preventing fast-but-empty or unimplemented responses from skewing comparisons.
  - **Multi-Trial Interleaved Runs (`--trials <N>`):** Rotate/interleave server execution order across trials and report medians to cancel thermal throttling and OS scheduling jitter.
- **Implementation Details & Touchpoints:**
  - Implement copy-on-write workspace isolation (`cp -c` on macOS APFS / `cp --reflink=auto` on Linux, or artifact scrubbing of `.project`, `.classpath`, `.settings/`, `.nb-gradle/`, `build/`, `target/`) in `xtask/src/bench/runner.rs`.
  - Run build-tool offline cache warmups (`--prefetch-deps`) in `xtask/src/bench/env.rs` / `runner.rs` while wiping per-server index directories.
  - Rotate server execution order across `--trials <N>` and aggregate trial medians + MAD/IQR dispersion in `xtask/src/bench/{report,charts,html}.rs`; restrict headline speedup summaries to `(repo, op)` cells where all compared servers advertise the capability and achieve `hit_rate > 0%`.
  - Smoke-test any new `cargo xtask bench*` CLI flags end-to-end per `AGENTS.md` Rule 7.
- **Constraints & Pairing Rationale:**
  - Landing intersection parity early hardens public charts published on `/benchmarks/report/` via [Spec 0019](../specs/0019-github-pages-site-and-documentation.md), while full isolation and multi-trial medians lock in defensible methodology for `v1.0.0`.
