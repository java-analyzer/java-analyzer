# Plan: Project Valhalla & Upcoming Preview Syntax Follow-ups

Status: Planned

Deferred parser and semantic language-feature scope paired with [Spec 0024](../specs/0024-multi-jdk-and-preview-conformance.md) (`conformance-experimental`) and [Spec 0021](../specs/0021-nullability-and-null-restricted-types.md).

## 1. Project Valhalla Syntax (`openjdk/valhalla` `lworld`)
Once `mise run conformance-experimental valhalla` establishes the baseline gap histogram against `openjdk/valhalla`:
- **Value classes and records (JEP 401):** contextual `value` modifier on `class`, `record`, and `interface` declarations (`value class Point`, `value record Pair(...)`), gated by a new `Feature` entry in `crates/syntax/src/language_level.rs`.
- **Null-restricted and nullable type syntax (`T!`, `T?`):** parse `!` and `?` nullability suffixes on reference type uses (`PATH_TYPE`, `ARRAY_TYPE`, generic type arguments, casts) and lower directly into `Ty` with `NullabilitySource::LanguageSyntax` (already supported in `crates/hir` per Spec 0021).

## 2. Upcoming OpenJDK Mainline Preview JEPs (`jdk-head`)
Track and add `Feature` entries + CST grammar updates in `crates/syntax` as upcoming JDK preview JEPs stabilize or enter preview on `openjdk/jdk` (`master`), using `mise run conformance-experimental jdk-head` to surface syntax regressions or newly added preview constructs automatically.
