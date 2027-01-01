# Plan: Spec 0022 Follow-ups (Release Pipeline & Post-Release Doc Link Automation)

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0022](../specs/0022-release-process-and-publishing.md), [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md), and [Spec 0019](../specs/0019-github-pages-site-and-documentation.md). Captures post-release automation to keep Markdown documentation version links aligned with `AGENTS.md` Rule 10 after every published release.

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| ~~**1. Post-release doc-link promotion PR (`post-release.yml` + `xtask`)**~~ *(Done)* | `S` | High | `v0.2.0` *(pre-release)* | [Spec 0022](../specs/0022-release-process-and-publishing.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | Must fire on `release: [published]` (not tag push, while Draft is 404) & ignore `nightly` / `-rc.N` |

---

## ~~1. Automated Post-Release Documentation Link Promotion~~ *(Done)*

**Effort:** `S` | **Est. Scope:** ~0.5–1 day | **Value:** High | **Target Milestone:** `v0.2.0` *(pre-release)* | **Recommended Pairing:** [Spec 0022](../specs/0022-release-process-and-publishing.md) + [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)

- **Scope:**
  - Whenever a stable, numbered `vX.Y.Z` GitHub Release is published, automatically open a pull request updating documentation version links per `AGENTS.md` Rule 10:
    - Flip `[vX.Y.Z]:` EOF reference-link definitions in Markdown docs from `.../releases/tag/nightly` to the published `.../releases/tag/vX.Y.Z` release (optionally preserving the published release title/name where referenced).
    - Drop `nightly` qualifiers on shipped `vX.Y` rows in [comparison.md](../comparison.md).
    - Update the `vX.Y.Z` milestone row in [ROADMAP.md](../ROADMAP.md) to `[Released][vX.Y.Z]`.
    - Promote the next planned milestone (`v0.(Y+1).0`) to `[v0.(Y+1).0]: https://github.com/java-analyzer/java-analyzer/releases/tag/nightly` and mark its status `In Progress ([nightly])` (leaving later planned milestones unlinked).
- **Implementation Details & Touchpoints:**
  - **`xtask` (`xtask/src/release_prep.rs` & `xtask/src/cli.rs`):** Keep Markdown link rewriting in pure Rust (per [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md) Goal 2, avoiding fragile YAML `sed` scripts) via a subcommand/flag such as `cargo xtask release-doc-links --tag <vX.Y.Z> [--release-name <TITLE>]` (handling `EOF` reference-style definitions while strictly skipping fenced code and `mermaid` blocks).
  - **Verification invariant (`cargo xtask release-prep --check`):** Optionally add a read-only check verifying that no already-tagged stable release still points at `nightly` and no fenced/`mermaid` block was mutated.
  - **GitHub Actions (`.github/workflows/post-release.yml`):** Run `update-doc-links` alongside `publish-registries` in a dedicated `release: [published]` workflow (separate from reusable `release.yml` so `nightly.yml` does not require `pull-requests: write`):
    - Trigger guard: `if: !github.event.release.prerelease && startsWith(github.event.release.tag_name, 'v')`
    - Permissions: `contents: write`, `pull-requests: write`
    - Steps: check out `main`, run `cargo xtask release-doc-links --tag "${{ github.event.release.tag_name }}" --release-name "${{ github.event.release.name }}"`, commit changes on branch `release/doc-links-${tag}` with message `docs: point ${tag} version links to published release` (including a `Changelog: ignore` trailer), push the branch, and open or update a PR against `main` via `gh pr create` (skipping cleanly if no diff is produced).
- **Constraints & Pairing Rationale:**
  - **Avoid 404 window during Draft review:** Pushing tag `vX.Y.Z` creates a **Draft** GitHub Release (`draft: true` in `.github/workflows/release.yml`), so `/releases/tag/vX.Y.Z` returns HTTP 404 until the maintainer clicks **Publish release**. Running on `release: [published]` guarantees the release page is live before `main` (and the auto-synced [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) docs site) links to it, and automatically skips `nightly` and `-rc.N` prereleases.
  - **Branch-protection friendly:** Opening a PR instead of pushing directly to `main` passes standard `ci.yml` checks and triggers the [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) docs-portal sync cleanly on merge.
  - **Smoke test requirement:** Per `AGENTS.md` Rule 7, smoke-test the `cargo xtask release-doc-links` CLI invocation against a fixture/temp copy and validate `.github/workflows/post-release.yml` with `yq '.' .github/workflows/post-release.yml > /dev/null` when implemented.
