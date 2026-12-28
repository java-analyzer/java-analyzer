# Plan: Download Analytics & Transparent Opt-In Feature Telemetry

Status: Planned

Tracked per `AGENTS.md` Rule 5. Captures the phased approach to measuring `java-analyzer` and `java-fmt` adoption, platform breakdown, and real-world LSP feature usage without compromising open-source trust or user privacy.

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **Stage 1.1 GitHub Releases asset counters & helper** | `XS` | Medium | `v0.2.0` *(counters live since `v0.1.0`)* | [Spec 0022](../specs/0022-release-process-and-publishing.md) | Keep `xtask` HTTP-client-free (`gh api` + `jq`) |
| **Stage 1.2 Public registry counters** | `XS–S` | Medium | `v0.2.0` *(`java-fmt` in `v0.5.0`)* | [Spec 0022](../specs/0022-release-process-and-publishing.md) Goal 4 + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | External registry submission cadences |
| **Stage 1.3 Cookieless docs analytics** | `XS` | Medium | `v0.2.0` | [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | Zero cookies / no cross-site tracking |
| **Stage 2 Opt-in Go-style feature telemetry** | `L` | Med–High | `v0.6.0` | Spec 0016 ([ROADMAP.md](../ROADMAP.md)) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | Requires `docs/specs/` gate & user-only opt-in scope |

---

## Stage 1: Passive, Zero-Telemetry Distribution Stats (`v0.1.0` – `v0.2.0`)

Requires **zero network calls from `java-analyzer` itself** and zero user data collection:

### 1.1 GitHub Releases Asset Counters (`v0.1.0+`, Spec 0022)

**Effort:** `XS` | **Est. Scope:** ~2–4 hours | **Value:** Medium | **Target Milestone:** `v0.2.0` *(passive counters already live since `v0.1.0`)* | **Recommended Pairing:** [Spec 0022](../specs/0022-release-process-and-publishing.md)

- **Scope:**
  - Because `mise use -g github:java-analyzer/java-analyzer`, `cargo binstall java-analyzer`, the Zed extension, and the universal auto-upgrading VS Code `.vsix` all download platform archives directly from GitHub Releases, querying `/repos/java-analyzer/java-analyzer/releases` yields exact per-version and per-platform (`darwin-arm64`, `linux-musl-x64`, `windows-x64`, `.vsix`, `nightly`) download counts.
- **Implementation Details & Touchpoints:**
  - Prefer a zero-dependency `mise.toml` task (`gh api repos/java-analyzer/java-analyzer/releases` piped through `jq`) summarizing download counts by tag, channel (`stable` vs. `nightly`), and OS/arch so `xtask` avoids pulling in an HTTP client crate.

### 1.2 Public Registry Counters (`v0.2.0+`)

**Effort:** `XS–S` | **Est. Scope:** ~0.5 day | **Value:** Medium | **Target Milestone:** `v0.2.0` *(`java-fmt` crates.io in `v0.5.0`)* | **Recommended Pairing:** [Spec 0022](../specs/0022-release-process-and-publishing.md) Goal 4 + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)

- **Scope:**
  - Open VSX, VS Code Marketplace, crates.io (`java-analyzer`, `java-fmt`), and Homebrew tap / GitHub traffic APIs provide independent install and upgrade trends once published at `v0.2.0` (`java-fmt` joins in `v0.5.0`).

### 1.3 Cookieless Documentation Analytics (`v0.2.0+`, post-Spec 0019 launch)

**Effort:** `XS` | **Est. Scope:** ~1–2 hours | **Value:** Medium | **Target Milestone:** `v0.2.0` | **Recommended Pairing:** [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)

- **Scope & Touchpoints:**
  - Privacy-first, cookieless pageview analytics (e.g. Cloudflare Web Analytics, GoatCounter, or Plausible — no cookies, no cross-site tracking, no GDPR banner required) added via the Astro/Starlight `astro.config.mjs` `head` snippet in `java-analyzer.github.io` to see which editor guides and tutorials developers actually read.

---

## Stage 2: Go-Style Transparent, Strictly Opt-In Feature Telemetry

**Effort:** `L` | **Est. Scope:** ~4–6 days *(`M` ~2–3d local counters + CLI + config; `M` ~2–3d stateless ingestion worker + `/telemetry/` charts)* | **Value:** Medium–High | **Target Milestone:** `v0.6.0` *(aligned with [ROADMAP.md](../ROADMAP.md); requires a dedicated `docs/specs/` approval gate per `AGENTS.md` Rule 3)* | **Recommended Pairing:** Spec 0016 (`v0.6.0` in [ROADMAP.md](../ROADMAP.md)) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) (`/telemetry/` public Vega-Lite dashboard)

Inspired by [Go Transparent Telemetry](https://go.dev/doc/telemetry) — designed so privacy-conscious developers trust it completely while contributors get actionable signal on feature usage, real-world latencies, and crashes.

### Core Design Invariants
1. **Strictly Opt-In (`off` by default):**
   - Never transmits anything unless explicitly enabled by the user (`java-analyzer telemetry on` or `telemetry.enabled = true` in user-level config / editor settings).
   - Zero nagging modal popups.
2. **Zero Code, Paths, Symbols, or Identifiers:**
   - Never records file paths, package/class/method names, repository names, usernames, IP addresses, or error message strings containing user identifiers.
   - Records **only** coarse, bounded schema counters and latency histograms aggregated over a weekly window:
     - **Environment bucket:** `java-analyzer` version, OS, CPU arch, editor client name (`clientInfo.name`), active Java `Release` (`8`..`27`), detected `BuildToolKind`, and coarse workspace file-count tier (`<100`, `100-1k`, `1k-5k`, `5k+`).
     - **Feature usage counters:** count of LSP requests handled per method (`hover`, `gotoDefinition`, `gotoTypeDefinition`, `gotoImplementation`, `completion`, `references`, `rename`, `formatting`, `codeAction`, `inlayHint`) and `java-fmt` style preset (`oracle`, `google`, `palantir`).
     - **Performance & stability buckets:** coarse p50/p95 latency buckets (e.g. `<5ms`, `5-25ms`, `25-100ms`, `>100ms`), cold-ready time bucket, and caught Salsa cancellation / panic / parse-error counts.
3. **100% Local-First & Inspectable Before Upload:**
   - Counters accumulate locally in a plain JSON file under the user's state/cache directory.
   - Subcommands (`java-analyzer telemetry status | preview | on | off | clear`) let any user inspect the **exact JSON payload** (`preview`) before a single byte is ever uploaded.
4. **Lightweight Collection & Public Aggregates:**
   - A tiny, stateless ingestion endpoint (e.g. Cloudflare Worker + D1/R2 or GitHub-hosted public aggregate JSON) stores weekly counter summaries and can publish anonymized aggregate charts openly on the project website (`/telemetry/`).

### Implementation Details & Touchpoints
- Keep `crates/syntax`, `crates/hir`, and `crates/ide` 100% telemetry- and IO-free (`AGENTS.md` Rule 1).
- Record request counts and coarse latency histograms strictly in `crates/java-analyzer/src/server/mod.rs` using allocation-free `AtomicU64` buckets flushed to `<state_dir>/java-analyzer/telemetry/<YYYY-WW>.json`.
- Enforce `telemetry.enabled = false` strictly in **user-scope** config (`FileScope::User` in `crates/java-analyzer/src/workspace_config/toml_config.rs`) — **never** workspace `.java-analyzer.toml`, so cloning an untrusted repository can never enable telemetry without explicit user consent.
- Expose `Command::Telemetry` (`status | preview | on | off | clear`) in `crates/java-analyzer/src/cli.rs` (regenerating `java-analyzer.usage.kdl`), and keep release binary bloat minimal by avoiding `reqwest`/`tokio` in `java-analyzer` (using a lightweight weekly uploader only when explicitly enabled).
- **Constraints & Pairing Rationale:** Defer implementation until after a dedicated `docs/specs/` spec is drafted and approved (`AGENTS.md` Rule 3); pairs cleanly with Spec 0016 (`v0.6.0`) and publishes anonymous aggregates via [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)'s Vega-Lite chart stack.
