# Plan: Spec 0022 Follow-ups (Release Pipeline & Post-Release Doc Link Automation)

Status: Planned

Tracked per `AGENTS.md` Rule 5 and paired with [Spec 0022](../specs/0022-release-process-and-publishing.md), [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md), and [Spec 0019](../specs/0019-github-pages-site-and-documentation.md). Captures post-release automation to keep Markdown documentation version links aligned with `AGENTS.md` Rule 10 after every published release.

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| ~~**1. Post-release doc-link promotion commit (`post-release.yml` + `xtask`)**~~ *(Done)* | `S` | High | `v0.2.0` *(pre-release)* | [Spec 0022](../specs/0022-release-process-and-publishing.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) | Must fire on `release: [published]` (not tag push, while Draft is 404) & ignore `nightly` / `-rc.N` |

---

## ~~1. Automated Post-Release Documentation Link Promotion~~ *(Done)*

**Effort:** `S` | **Est. Scope:** ~0.5–1 day | **Value:** High | **Target Milestone:** `v0.2.0` *(pre-release)* | **Recommended Pairing:** [Spec 0022](../specs/0022-release-process-and-publishing.md) + [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md) + [Spec 0019](../specs/0019-github-pages-site-and-documentation.md)

- **Scope:**
  - Whenever a stable, numbered `vX.Y.Z` GitHub Release is published, automatically commit and push documentation version-link updates directly to `main` per `AGENTS.md` Rule 10:
    - Flip `[vX.Y.Z]:` EOF reference-link definitions in Markdown docs from `.../releases/tag/nightly` to the published `.../releases/tag/vX.Y.Z` release (optionally preserving the published release title/name where referenced).
    - Drop `nightly` qualifiers on shipped `vX.Y` rows in [comparison.md](../comparison.md).
    - Update the `vX.Y.Z` milestone row in [ROADMAP.md](../ROADMAP.md) to `[Released][vX.Y.Z]`.
    - Promote the next planned milestone (`v0.(Y+1).0`) to `[v0.(Y+1).0]: https://github.com/java-analyzer/java-analyzer/releases/tag/nightly` and mark its status `In Progress ([nightly])` (leaving later planned milestones unlinked).
- **Implementation Details & Touchpoints:**
  - **`xtask` (`xtask/src/release_prep.rs` & `xtask/src/cli.rs`):** Keep Markdown link rewriting in pure Rust (per [Spec 0023](../specs/0023-dagger-ci-and-release-pipeline.md) Goal 2, avoiding fragile YAML `sed` scripts) via a subcommand/flag such as `cargo xtask release-doc-links --tag <vX.Y.Z> [--release-name <TITLE>]` (handling `EOF` reference-style definitions while strictly skipping fenced code and `mermaid` blocks).
  - **Verification invariant (`cargo xtask release-prep --check`):** Optionally add a read-only check verifying that no already-tagged stable release still points at `nightly` and no fenced/`mermaid` block was mutated.
  - **GitHub Actions (`.github/workflows/post-release.yml`):** Run `update-doc-links` alongside `publish-registries` in a dedicated `release: [published]` workflow (separate from reusable `release.yml`):
    - Trigger guard: `if: !github.event.release.prerelease && startsWith(github.event.release.tag_name, 'v')`
    - Permissions: `contents: write`
    - Steps: check out `main`, verify `$RELEASE_TAG` is not superseded by a newer published stable `v*` release (by semantic version, rechecked after each `git fetch` in the 3-attempt retry loop on `origin/$DEFAULT_BRANCH`), build `xtask`, run `target/debug/xtask release-doc-links --tag "$RELEASE_TAG" --release-name "$RELEASE_NAME"` and `--check`, run `dagger call ci` to verify the updated tree before pushing, commit `docs/` with message `docs: point ${tag} version links to published release` (including a `Changelog: ignore` trailer), and push directly to `main` (skipping cleanly if no diff is produced).
- **Constraints & Pairing Rationale:**
  - **Avoid 404 window during Draft review:** Pushing tag `vX.Y.Z` creates a **Draft** GitHub Release (`draft: true` in `.github/workflows/release.yml`), so `/releases/tag/vX.Y.Z` returns HTTP 404 until the maintainer clicks **Publish release**. Running on `release: [published]` guarantees the release page is live before `main` (and the auto-synced [Spec 0019](../specs/0019-github-pages-site-and-documentation.md) docs site) links to it, and automatically skips `nightly` and `-rc.N` prereleases.
  - **Least-privilege org policy & Spec 0019 handoff:** Pushing directly to `main` with `contents: write` (like `nightly.yml` does for `CONFORMANCE.md`) avoids `pull-requests: write` and does not require enabling GitHub's combined *"Allow GitHub Actions to create and approve pull requests"* org setting. Because `GITHUB_TOKEN` pushes do not trigger downstream workflows, `update-doc-links` runs `dagger call ci` itself before pushing and logs an explicit step-summary handoff note (when Spec 0019's Pages workflow is implemented, it should also trigger on `workflow_run` for `Post-Release Publishing` or be dispatched explicitly).
  - **Smoke test requirement:** Per `AGENTS.md` Rule 7, smoke-test the `cargo xtask release-doc-links` CLI invocation against a fixture/temp copy and validate `.github/workflows/post-release.yml` with `yq '.' .github/workflows/post-release.yml > /dev/null` when implemented.
