# Plan: Project Valhalla & Upcoming Preview Syntax Follow-ups

Status: Planned

Deferred parser and semantic language-feature scope paired with [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) (`conformance-experimental`) and [Spec 0021](../specs/0021-nullability-and-null-restricted-types.md).

## Effort Scale & Summary Matrix

**Effort legend:** `XS` (< 0.5 day) · `S` (~0.5–1 day) · `M` (~2–3 days) · `L` (~4–6 days) · `XL` (~1–2 weeks)

| Track | Effort | Value | Target Milestone | Recommended Spec Pairing | Primary Architectural Constraint |
|-------|--------|-------|------------------|--------------------------|----------------------------------|
| **1. Project Valhalla syntax (`lworld`)** | `M–L` | High | `v0.3.0` – `v0.6.0` (experimental flag) | [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) + [Spec 0021](../specs/0021-nullability-and-null-restricted-types.md) Phase 2 + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) Phase B | Disambiguating `Foo<?>` wildcard vs. `Foo<Bar?>` & contextual `value` |
| **2. Upcoming OpenJDK mainline preview JEPs (`jdk-head`)** | `S–M` / JEP | High | Rolling (`v0.3.0` → `v1.0.0+`) | [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) + [Spec 0014](../specs/0014-java-formatting.md) | Keeping `ristretto_classfile` major-version clamp & `Release::LATEST` in sync |

---

## 1. Project Valhalla Syntax (`openjdk/valhalla` `lworld`)

**Effort:** `M–L` | **Est. Scope:** ~3–5 days | **Value:** High | **Target Milestone:** `v0.3.0` – `v0.6.0` *(experimental feature flag; promoted on mainline JEP preview)* | **Recommended Pairing:** [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) (`conformance-experimental valhalla`) + [Spec 0021](../specs/0021-nullability-and-null-restricted-types.md) Phase 2 (`v0.3.0` null-safety inspections) + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) Phase B

- **Scope:**
  - Once `mise run conformance-experimental valhalla` establishes the baseline gap histogram against `openjdk/valhalla`:
    - **Value classes and records (JEP 401):** contextual `value` modifier on `class`, `record`, and `interface` declarations (`value class Point`, `value record Pair(...)`), gated by a new `Feature` entry in `crates/syntax/src/language_level.rs`.
    - **Null-restricted and nullable type syntax (`T!`, `T?`):** parse `!` and `?` nullability suffixes on reference type uses (`PATH_TYPE`, `ARRAY_TYPE`, generic type arguments, casts) and lower directly into `Ty` with `NullabilitySource::LanguageSyntax` (already supported in `crates/hir` per Spec 0021).
- **Implementation Details & Touchpoints:**
  - Add `Feature::VALUE_CLASSES` and `Feature::NULL_RESTRICTED_TYPES` in `crates/syntax/src/language_level.rs`.
  - Update `crates/syntax/src/parser/grammar.rs` and `crates/syntax/src/parser/expressions.rs` to parse contextual `value` modifiers on `class`/`record`/`interface` (without breaking `value` identifiers or `@Anno(value = ...)`) and `!` / `?` nullness suffixes on `PATH_TYPE`, `ARRAY_TYPE`, generic type arguments (disambiguating `Foo<?>` wildcard vs. `Foo<Bar?>` nullable type argument), casts, and patterns.
  - Lower directly into existing Spec 0021 hooks in `crates/hir/src/item_tree.rs`, `crates/hir/src/symbols.rs`, and `crates/hir/src/ty/parse.rs` (`TypeIdentity::Value` and `NullabilitySource::LanguageSyntax` are already modeled in `hir`).
- **Constraints & Pairing Rationale:**
  - Verify zero regressions across historical releases `8..=27` via `mise run conformance-jdk all` and measure pass-rate lift via `mise run conformance-experimental valhalla`.
  - Pairing with Spec 0021 Phase 2 (`v0.3.0`) reuses null-safety inspections immediately once syntax-level `T!` / `T?` annotations flow into `Ty`.

## 2. Upcoming OpenJDK Mainline Preview JEPs (`jdk-head`)

**Effort:** `S–M` per JEP | **Est. Scope:** ~1–2 days per JEP (ongoing) | **Value:** High | **Target Milestone:** Rolling (`v0.3.0` → `v1.0.0+`, aligned with 6-month JDK cadence) | **Recommended Pairing:** [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) (`conformance-experimental jdk-head`) + [Spec 0020](../specs/0020-diagnostic-conformance-testing.md) + [Spec 0014](../specs/0014-java-formatting.md) (post-`v0.5.0` CST formatting coverage)

- **Scope:**
  - Track and add `Feature` entries + CST grammar updates in `crates/syntax` as upcoming JDK preview JEPs stabilize or enter preview on `openjdk/jdk` (`master`), using `mise run conformance-experimental jdk-head` to surface syntax regressions or newly added preview constructs automatically.
- **Implementation Details & Touchpoints:**
  - As each JDK `N` branches, bump `Release::LATEST` in `crates/syntax/src/language_level.rs`, update the `ristretto_classfile` major-version clamp check in `crates/hir/src/classfile/mod.rs` and release manifest in `xtask/src/conformance.rs` / `.dagger/`.
  - Add `Feature` table entries, resilient CST productions in `crates/syntax/src/parser/`, `hir` lowering, and (from `v0.5.0` onward) corresponding `crates/java-fmt` node rules driven by `mise run conformance-experimental jdk-head` gap histograms.
- **Constraints & Pairing Rationale:**
  - Keep experimental/unreleased preview JEPs strictly behind `--enable-preview` and non-blocking `conformance-experimental` runs until promoted on `openjdk/jdk`, so baseline CI stays deterministic while formatter and diagnostic specs stay current.
