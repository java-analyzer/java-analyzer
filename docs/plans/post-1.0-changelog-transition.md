# Post-1.0 Changelog & Commit Grouping Transition

Status: Planned

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Status | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|--------|-------|------------------|--------------------------|----------------------------------|
| ~~**1. Remove pre-`v0.1.0` fallback mappings**~~ | Done | — | Low | Post-`v0.1.0` | [Spec 0022](../specs/0022-release-process-and-publishing.md) | Completed in `cliff.toml` |
| **2. Switch `cliff.toml` to SemVer sections** | Planned | `XS` | Medium | `v1.0.0` | [Spec 0022](../specs/0022-release-process-and-publishing.md) + [release-human-audit-gate.md](release-human-audit-gate.md) | Must skip `conformance`/`bench` scopes cleanly |

---

## Context

During the pre-`1.0.0` era (`v0.2.0` → `v0.6.0` → `v1.0.0`), `cliff.toml` operates in **"Road to 1.0" capability-pillar mode**:
- `feat(<scope>):` commits are grouped into capability-progress sections (`LSP & IDE Capabilities`, `Java Language & Semantic Support`, `Workspace, CLI & Formatter`, `Editor Integrations`, `Conformance & Performance`) so adopters can track progress toward 1.0 feature completeness.
- `Spec: <NNNN>` and `Highlight: <summary>` commit trailers surface completed roadmap specifications and milestone callouts at the top of each Draft GitHub Release, while `Changelog: ignore` suppresses same-cycle unreleased fixups.

## Follow-ups

1. ~~**After `v0.1.0` is tagged:**~~ *(Done)*
   - ~~Remove the `Pre-v0.1.0 imperative-subject fallback mappings` block at the bottom of `cliff.toml` (all commits after `v0.1.0` use Conventional Commits).~~
2. **At `v1.0.0` Stabilization (`Spec 0022` / Phase 6):**

   **Effort:** `XS` | **Est. Scope:** ~1–2 hours | **Value:** Medium | **Target Milestone:** `v1.0.0` | **Recommended Pairing:** [Spec 0022](../specs/0022-release-process-and-publishing.md) (`release.yml` & `mise run release-notes`) + `v1.0.0` Release Gate ([release-human-audit-gate.md](release-human-audit-gate.md), [ROADMAP.md](../ROADMAP.md))

   - **Scope:**
     - Switch `cliff.toml` `commit_parsers` from capability-pillar sections to standard SemVer maintenance sections (`Breaking Changes`, `Added`, `Fixed`, `Performance`), while preserving `**scope**:` bold prefixes, `Highlight:` callouts, and `Changelog: ignore`.
     - Move `conformance` and `bench` scopes (`feat(conformance|bench):`) to `skip = true` so internal harness additions no longer appear in end-user SemVer release notes.
   - **Implementation Details & Touchpoints:**
     - In `cliff.toml`, replace pre-`1.0` capability-pillar groups (`<!-- 1 -->LSP & IDE Capabilities` .. `<!-- 5 -->Conformance & Performance`) with SemVer groups (`Breaking Changes`, `Added`, `Fixed`, `Performance`), inserting `{ message = "^(feat|fix|perf)\\((conformance|bench)\\):", skip = true }` ahead of `^feat` so internal harness commits are filtered before reaching the fallback `Added` / `Bug Fixes` / `Performance` rules.
     - Update the commit-convention section of `AGENTS.md` (with explicit maintainer confirmation per workspace policy).
     - Smoke-test `mise run release-notes` (per `AGENTS.md` Rule 7) against recent commit history before cutting `v1.0.0`.
   - **Constraints & Pairing Rationale:**
     - Execute only alongside the `v1.0.0` tag / full-codebase audit sign-off ([release-human-audit-gate.md](release-human-audit-gate.md)) so pre-`1.0` drafts remain grouped by capability pillar.
