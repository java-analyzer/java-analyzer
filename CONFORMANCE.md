# Java Analyzer Conformance & Verification Report

**Date:** 2026-11-27  
**Workspace Revision:** `puxlyvpt (e174893a, docs(spec): add Dagger CI and release spec 0023)`  
**Overall Verdict:** **PASS** — 0 test failures, 0 Clippy warnings, 0 critical findings, and **0 unexpected findings** across **35,089 Java files**.

---

## 1. Static Analysis & Workspace Test Suite

Verified with `cargo clippy --workspace --all-targets -- -D warnings` (pass — 0 warnings) and `cargo test --workspace --all-targets`.

| Crate | Test Suite | Passed | Failed | Ignored |
|---|---|---:|---:|---:|
| `hir` | Unit tests (src/lib.rs) | 80 | 0 | 0 |
| `ide` | Unit tests (src/lib.rs) | 37 | 0 | 0 |
| `java-analyzer` | Unit tests (src/lib.rs) | 69 | 0 | 0 |
| `java-analyzer` | `cli` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_classpath` | 1 | 0 | 0 |
| `java-analyzer` | `lsp_diagnostics` | 5 | 0 | 0 |
| `java-analyzer` | `lsp_document_symbols` | 3 | 0 | 0 |
| `java-analyzer` | `lsp_generics_inference` | 2 | 0 | 0 |
| `java-analyzer` | `lsp_goto_definition` | 5 | 0 | 0 |
| `java-analyzer` | `lsp_hierarchy` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_hover` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_module_scoping` | 2 | 0 | 0 |
| `java-analyzer` | `lsp_nullability` | 1 | 0 | 0 |
| `java-analyzer` | `workspace_fixtures` | 7 | 0 | 0 |
| `syntax` | Unit tests (src/lib.rs) | 14 | 0 | 0 |
| `syntax` | `lexer_fixtures` | 1 | 0 | 0 |
| `syntax` | `parser_fixtures` | 3 | 0 | 0 |
| `syntax` | `parser_robustness` | 7 | 0 | 0 |
| `xtask` | `bench` | 11 | 0 | 0 |
| `xtask` | `cli` | 7 | 0 | 0 |
| `xtask` | `conformance` | 19 | 0 | 0 |
| `xtask` | `diag_conformance` | 6 | 0 | 0 |
| `xtask` | `release` | 5 | 0 | 0 |
| `xtask` | `report` | 12 | 0 | 0 |
| **Total** | | **309** | **0** | **0** |

---

## 2. Parser Conformance Corpus (`mise run conformance-jdk`)

Executed across 5 corpora (**15,035 Java files**, **15,030 conforming**).

| Corpus | Kind | Files | Conforming | Rate | Critical | Notes |
|---|---|---:|---:|---:|---:|---|
| `commons-lang` | valid | 249 | 249 | 100.0% | 0 | Clean |
| `google-java-format` | valid | 48 | 48 | 100.0% | 0 | Clean |
| `guava` | valid | 630 | 630 | 100.0% | 0 | Clean |
| `jackson-core` | valid | 135 | 135 | 100.0% | 0 | Clean |
| `jdk-27-ga` | valid | 13,973 | 13,968 | 100.0%* | 0 | 5 expected exclusion(s) |
| **Total** | | **15,035** | **15,030** | **100.0%*** | **0** | **0 unexpected gaps** |

\* Excluding documented entries in `xtask/conformance/known-divergences.toml`:
- `jdk-27-ga` / `jdk.charsets/share/classes/sun/nio/cs/ext/IBM33722.java`: Generated string concatenation chain exceeds the 1024-link MAX_CHAIN robustness limit (Spec 0002).
- `jdk-27-ga` / `jdk.localedata/share/classes/sun/text/resources/ext/CollationData_ja.java`: Generated string concatenation chain exceeds the 1024-link MAX_CHAIN robustness limit (Spec 0002).
- `jdk-27-ga` / `jdk.localedata/share/classes/sun/text/resources/ext/CollationData_ko.java`: Generated string concatenation chain exceeds the 1024-link MAX_CHAIN robustness limit (Spec 0002).
- `jdk-27-ga` / `jdk.localedata/share/classes/sun/text/resources/ext/CollationData_zh.java`: Generated string concatenation chain exceeds the 1024-link MAX_CHAIN robustness limit (Spec 0002).
- `jdk-27-ga` / `jdk.localedata/share/classes/sun/text/resources/ext/CollationData_zh_TW.java`: Generated string concatenation chain exceeds the 1024-link MAX_CHAIN robustness limit (Spec 0002).

---

## 3. Workspace Structure & Indexing Corpus (`mise run workspace-corpus`)

Executed `java-analyzer inspect --json --show-errors` across 12 repositories (**20,054 Java files**, **31,971 indexed types**, **0 conflicts**, **6,730 ms** total).

| Repository | Build | Release | Modules | Files | Types | Parse Errors | Pkg Mismatches | Conflicts | Time (ms) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| `commons-lang` | maven | Java 8 | 1 | 646 | 1,215 | 0 | 0 | 0 | 417 |
| `gson` | maven | Java 8 | 7 | 268 | 736 | 2 | 0 | 0 | 129 |
| `junit-framework` | gradle | Java 27 | 37 | 1,814 | 3,910 | 0 | 1 | 0 | 409 |
| `ant-ivy` | ant | Java 8 | 17 | 667 | 865 | 0 | 0 | 0 | 285 |
| `ant` | ant | Java 8 | 12 | 1,338 | 1,820 | 1 | 0 | 0 | 498 |
| `tomcat` | ant | Java 25 | 8 | 3,299 | 5,868 | 0 | 0 | 0 | 1,213 |
| `bach` | none | Java 27 | 4 | 27 | 32 | 0 | 0 | 0 | 4 |
| `jbang-catalog` | none | Java 27 | 3 | 14 | 24 | 0 | 0 | 0 | 7 |
| `checkstyle` | maven | Java 21 | 1 | 3,705 | 5,728 | 0 | 5 | 0 | 731 |
| `jackson-core` | maven | Java 27 | 2 | 472 | 636 | 0 | 0 | 0 | 196 |
| `error-prone` | maven | Java 27 | 8 | 2,111 | 2,895 | 0 | 120 | 0 | 532 |
| `jfx` | gradle | Java 27 | 59 | 5,693 | 8,242 | 0 | 1 | 0 | 2,309 |
| **Total** | | | **159** | **20,054** | **31,971** | **3** | **127** | **0** | **6,730** |

### Unexpected Findings

None.

### Known / Expected Findings

- **gson** (`parse_error`, `gson/src/test/java/com/google/gson/functional/Java17RecordTest.java`): Gson defaults to Java 8 and elevates testRelease to 17 via a JDK-activated Maven profile (deferred in docs/plans/0004-workspace-model-followups.md).
- **gson** (`parse_error`, `test-graal-native-image/src/test/java/com/google/gson/native_test/Java17RecordReflectionTest.java`): Gson defaults to Java 8 and elevates testRelease to 17 via a JDK-activated Maven profile (deferred in docs/plans/0004-workspace-model-followups.md).
- **ant** (`parse_error`, `src/tests/antunit/taskdefs/javac-dir/bad-src/Bad.java`): Intentional negative test fixture for Ant's javac task failure tests.
- **error-prone** (`package_mismatch`, 120 matches under `core/src/test/java/com/google/errorprone/refaster/testdata/`): Refaster input/output test fixtures intentionally declare parent package `com.google.errorprone.refaster.testdata`.
- **checkstyle** (`package_mismatch`, 3 matches under `src/it/resources/com/openjdk/checkstyle/test/chapternaming/rulepackagenames/`): Intentional bad-package-name test fixtures.
- **checkstyle** (`package_mismatch`, 2 matches under `src/xdocs-examples/resources/com/puppycrawl/tools/checkstyle/checks/coding/packagedeclaration/`): Intentional documentation example fixtures with non-matching package declarations.
- **junit-framework** (`package_mismatch`, `platform-tooling-support-tests/projects/reflection-tests/src/test/java/ReflectionTestCase.java`): Standalone reflection test fixture placed at the root of src/test/java/.
- **jfx** (`package_mismatch`, `modules/javafx.base/src/main/version-info/VersionInfo.java`): Generated version-info template stored outside the standard package directory hierarchy.

---

## 4. Diagnostic Conformance (`cargo xtask diag-conformance`)

Evaluated phase `syntax` across **56 negative case(s)** (**108 expected**, **171 emitted** diagnostics).

| Phase | Cases | Line Match Exact / ±1 | Category Parity | UX Lint Pass | Cascade Noise Ratio |
|---|---:|---:|---:|---:|---:|
| `syntax` | 56 | 72.2% / 77.8% | 75.0% | 100.0% | 1.79 |
