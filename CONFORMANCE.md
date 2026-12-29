# Java Analyzer Conformance & Verification Report

**Date:** 2026-12-29  
**Workspace Revision:** `14317dba4838014933c10e9ae2f79c4b11b3cbf7`  
**Overall Verdict:** **PASS** — 0 test failures, 0 Clippy warnings, 0 critical findings, and **0 unexpected findings** across **317,095 Java files**.

---

## 1. Static Analysis & Workspace Test Suite

Verified with `cargo clippy --workspace --all-targets -- -D warnings` (pass — 0 warnings) and `cargo test --workspace --all-targets`.

| Crate | Test Suite | Passed | Failed | Ignored |
|---|---|---:|---:|---:|
| `hir` | Unit tests (src/lib.rs) | 115 | 0 | 0 |
| `ide` | Unit tests (src/lib.rs) | 62 | 0 | 0 |
| `java-analyzer` | Unit tests (src/lib.rs) | 95 | 0 | 0 |
| `java-analyzer` | `cli` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_classpath` | 1 | 0 | 0 |
| `java-analyzer` | `lsp_code_actions` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_completion` | 5 | 0 | 0 |
| `java-analyzer` | `lsp_diagnostics` | 5 | 0 | 0 |
| `java-analyzer` | `lsp_document_symbols` | 3 | 0 | 0 |
| `java-analyzer` | `lsp_generics_inference` | 2 | 0 | 0 |
| `java-analyzer` | `lsp_goto_definition` | 5 | 0 | 0 |
| `java-analyzer` | `lsp_hierarchy` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_hover` | 4 | 0 | 0 |
| `java-analyzer` | `lsp_module_scoping` | 2 | 0 | 0 |
| `java-analyzer` | `lsp_nullability` | 1 | 0 | 0 |
| `java-analyzer` | `lsp_references_rename` | 7 | 0 | 0 |
| `java-analyzer` | `workspace_fixtures` | 7 | 0 | 0 |
| `syntax` | Unit tests (src/lib.rs) | 14 | 0 | 0 |
| `syntax` | `lexer_fixtures` | 1 | 0 | 0 |
| `syntax` | `parser_fixtures` | 3 | 0 | 0 |
| `syntax` | `parser_robustness` | 7 | 0 | 0 |
| `xtask` | `bench` | 11 | 0 | 0 |
| `xtask` | `cli` | 7 | 0 | 0 |
| `xtask` | `conformance` | 24 | 0 | 0 |
| `xtask` | `diag_conformance` | 6 | 0 | 0 |
| `xtask` | `release` | 5 | 0 | 0 |
| `xtask` | `report` | 14 | 0 | 0 |
| **Total** | | **418** | **0** | **0** |

---

## 2. Parser Conformance Corpus (`mise run conformance-jdk`)

Executed across 40 corpora (**296,929 Java files**, **296,891 conforming**).

| Corpus | Level | Kind | Files | Conforming | Rate | Critical | Notes |
|---|---|---|---:|---:|---:|---:|---|
| `commons-lang` | Java 27 | valid | 249 | 249 | 100.0% | 0 | Clean |
| `google-java-format` | Java 27 | valid | 48 | 48 | 100.0% | 0 | Clean |
| `guava` | Java 27 | valid | 630 | 630 | 100.0% | 0 | Clean |
| `jackson-core` | Java 27 | valid | 135 | 135 | 100.0% | 0 | Clean |
| `jdk-8` | Java 8 | valid | 8,808 | 8,808 | 100.0% | 0 | Clean |
| `jdk-9` | Java 9 | valid | 10,062 | 10,062 | 100.0% | 0 | Clean |
| `jdk-10` | Java 10 | valid | 20,649 | 20,649 | 100.0% | 0 | Clean |
| `jdk-11` | Java 11 | valid | 16,940 | 16,939 | 100.0%* | 0 | 1 expected exclusion(s) |
| `jdk-12` | Java 12 | valid | 17,127 | 17,127 | 100.0% | 0 | Clean |
| `jdk-12-preview` | Java 12 (preview) | valid | 15 | 6 | 100.0%* | 0 | 9 expected exclusion(s) |
| `jdk-13` | Java 13 | valid | 17,153 | 17,153 | 100.0% | 0 | Clean |
| `jdk-13-preview` | Java 13 (preview) | valid | 20 | 20 | 100.0% | 0 | Clean |
| `jdk-14` | Java 14 | valid | 17,324 | 17,324 | 100.0% | 0 | Clean |
| `jdk-14-preview` | Java 14 (preview) | valid | 27 | 27 | 100.0% | 0 | Clean |
| `jdk-15` | Java 15 | valid | 16,445 | 16,445 | 100.0% | 0 | Clean |
| `jdk-15-preview` | Java 15 (preview) | valid | 36 | 36 | 100.0% | 0 | Clean |
| `jdk-16` | Java 16 | valid | 16,576 | 16,576 | 100.0% | 0 | Clean |
| `jdk-16-preview` | Java 16 (preview) | valid | 18 | 18 | 100.0% | 0 | Clean |
| `jdk-17` | Java 17 | valid | 13,754 | 13,754 | 100.0% | 0 | Clean |
| `jdk-17-preview` | Java 17 (preview) | valid | 13 | 7 | 100.0%* | 0 | 6 expected exclusion(s) |
| `jdk-18` | Java 18 | valid | 13,778 | 13,778 | 100.0% | 0 | Clean |
| `jdk-18-preview` | Java 18 (preview) | valid | 13 | 7 | 100.0%* | 0 | 6 expected exclusion(s) |
| `jdk-19` | Java 19 | valid | 13,891 | 13,891 | 100.0% | 0 | Clean |
| `jdk-19-preview` | Java 19 (preview) | valid | 21 | 17 | 100.0%* | 0 | 4 expected exclusion(s) |
| `jdk-20` | Java 20 | valid | 13,840 | 13,840 | 100.0% | 0 | Clean |
| `jdk-20-preview` | Java 20 (preview) | valid | 30 | 22 | 100.0%* | 0 | 8 expected exclusion(s) |
| `jdk-21` | Java 21 | valid | 14,207 | 14,207 | 100.0% | 0 | Clean |
| `jdk-21-preview` | Java 21 (preview) | valid | 10 | 9 | 100.0%* | 0 | 1 expected exclusion(s) |
| `jdk-22` | Java 22 | valid | 14,195 | 14,195 | 100.0% | 0 | Clean |
| `jdk-22-preview` | Java 22 (preview) | valid | 241 | 239 | 100.0%* | 0 | 2 expected exclusion(s) |
| `jdk-23` | Java 23 | valid | 14,089 | 14,089 | 100.0% | 0 | Clean |
| `jdk-23-preview` | Java 23 (preview) | valid | 258 | 257 | 100.0%* | 0 | 1 expected exclusion(s) |
| `jdk-24` | Java 24 | valid | 14,094 | 14,094 | 100.0% | 0 | Clean |
| `jdk-24-preview` | Java 24 (preview) | valid | 39 | 39 | 100.0% | 0 | Clean |
| `jdk-25` | Java 25 | valid | 13,957 | 13,957 | 100.0% | 0 | Clean |
| `jdk-25-preview` | Java 25 (preview) | valid | 21 | 21 | 100.0% | 0 | Clean |
| `jdk-26` | Java 26 | valid | 14,201 | 14,201 | 100.0% | 0 | Clean |
| `jdk-26-preview` | Java 26 (preview) | valid | 20 | 20 | 100.0% | 0 | Clean |
| `jdk-27` | Java 27 | valid | 13,973 | 13,973 | 100.0% | 0 | Clean |
| `jdk-27-preview` | Java 27 (preview) | valid | 22 | 22 | 100.0% | 0 | Clean |
| **Total** | | | **296,929** | **296,891** | **100.0%*** | **0** | **0 unexpected gaps** |

\* Excluding documented entries in `xtask/conformance/known-divergences.toml`:
- `jdk-11` / `java.base/share/classes/module-info.java`: OpenJDK 11 build-time GenModuleInfoSource template omits trailing ';' on two qualified exports (lines 307 and 309) prior to build preprocessing; fixed upstream in JDK 12.
- `jdk-12-preview` / `switchexpr/DefiniteAssignment1.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchBreaks1.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchBugs.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchDA.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchEmbedding.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchFallThrough1.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/ExpressionSwitchInExpressionSwitch.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/SwitchExpressionIsNotAConstant.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-12-preview` / `switchexpr/TryCatch.java`: Uses JEP 325 1st-preview value-break ('break <expr>;') in switch expressions, superseded and removed in Java 13 (JEP 354 'yield').
- `jdk-17-preview` / `patterns/EnumTypeChanges.java`: Uses JEP 406 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-17-preview` / `patterns/Guards.java`: Uses JEP 406 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-17-preview` / `patterns/Parenthesized.java`: Uses JEP 406 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-17-preview` / `patterns/RawTypeBindingWarning.java`: Uses JEP 406 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-17-preview` / `patterns/SimpleAndGuardPattern.java`: Uses JEP 406 '&&' pattern guards, superseded by 'when' in Java 19 (JEP 427).
- `jdk-17-preview` / `patterns/Switches.java`: Uses JEP 406 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-18-preview` / `patterns/EnumTypeChanges.java`: Uses JEP 420 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-18-preview` / `patterns/Guards.java`: Uses JEP 420 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-18-preview` / `patterns/Parenthesized.java`: Uses JEP 420 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-18-preview` / `patterns/RawTypeBindingWarning.java`: Uses JEP 420 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-18-preview` / `patterns/SimpleAndGuardPattern.java`: Uses JEP 420 '&&' pattern guards, superseded by 'when' in Java 19 (JEP 427).
- `jdk-18-preview` / `patterns/Switches.java`: Uses JEP 420 '&&' pattern guards (superseded by 'when' in Java 19 JEP 427) and parenthesized patterns '(Pattern)' (removed in Java 21 JEP 441).
- `jdk-19-preview` / `patterns/Guards.java`: Uses JEP 427 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-19-preview` / `patterns/Parenthesized.java`: Uses JEP 427 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-19-preview` / `patterns/RawTypeBindingWarning.java`: Uses JEP 427 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-19-preview` / `patterns/Switches.java`: Uses JEP 427 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-20-preview` / `T8290379.java`: Uses JEP 433 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-20-preview` / `patterns/DeconstructionDesugaring.java`: Uses JEP 432 enhanced-for record deconstruction patterns, removed in Java 21 (JEP 440).
- `jdk-20-preview` / `patterns/ForEachPatterns.java`: Uses JEP 432 enhanced-for record deconstruction patterns, removed in Java 21 (JEP 440).
- `jdk-20-preview` / `patterns/ForEachTestAllAnalyzers.java`: Uses JEP 432 enhanced-for record deconstruction patterns, removed in Java 21 (JEP 440).
- `jdk-20-preview` / `patterns/GenericRecordDeconstructionPattern.java`: Uses JEP 432 enhanced-for record deconstruction patterns, removed in Java 21 (JEP 440).
- `jdk-20-preview` / `patterns/Guards.java`: Uses JEP 433 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-20-preview` / `patterns/Parenthesized.java`: Uses JEP 433 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-20-preview` / `patterns/RawTypeBindingWarning.java`: Uses JEP 433 parenthesized patterns '(Pattern)', removed in Java 21 (JEP 441).
- `jdk-21-preview` / `template/T8312814.java`: Uses JEP 430 String Templates (STR processor template literals), withdrawn in Java 23.
- `jdk-22-preview` / `MethodParameters/UncommonParamNames.java`: Uses \\uXXXX Unicode escapes inside parameter identifiers (deferred in Spec 0002 Decision 1).
- `jdk-22-preview` / `template/T8312814.java`: Uses JEP 459 String Templates (STR processor template literals), withdrawn in Java 23.
- `jdk-23-preview` / `MethodParameters/UncommonParamNames.java`: Uses \\uXXXX Unicode escapes inside parameter identifiers (deferred in Spec 0002 Decision 1).

---

## 3. Workspace Structure & Indexing Corpus (`mise run workspace-corpus`)

Executed `java-analyzer inspect --json --show-errors` across 12 repositories (**20,166 Java files**, **32,666 indexed types**, **0 conflicts**, **16,595 ms** total).

| Repository | Build | Release | Modules | Files | Types | Parse Errors | Pkg Mismatches | Conflicts | Time (ms) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| `commons-lang` | maven | Java 8 | 1 | 664 | 1,472 | 0 | 0 | 0 | 1,153 |
| `gson` | maven | Java 8 | 7 | 271 | 748 | 2 | 0 | 0 | 435 |
| `junit-framework` | gradle | Java 27 | 37 | 1,816 | 3,971 | 0 | 1 | 0 | 1,112 |
| `ant-ivy` | ant | Java 8 | 16 | 667 | 865 | 0 | 0 | 0 | 659 |
| `ant` | ant | Java 8 | 11 | 1,338 | 1,820 | 1 | 0 | 0 | 1,169 |
| `tomcat` | ant | Java 25 | 6 | 3,384 | 6,180 | 0 | 0 | 0 | 3,571 |
| `bach` | none | Java 27 | 4 | 27 | 32 | 0 | 0 | 0 | 16 |
| `jbang-catalog` | none | Java 11 | 3 | 14 | 24 | 0 | 0 | 0 | 22 |
| `checkstyle` | maven | Java 21 | 1 | 3,723 | 5,753 | 0 | 5 | 0 | 2,015 |
| `jackson-core` | maven | Java 27 | 2 | 418 | 575 | 0 | 0 | 0 | 556 |
| `error-prone` | maven | Java 27 | 8 | 2,115 | 2,928 | 0 | 120 | 0 | 1,232 |
| `jfx` | gradle | Java 27 | 59 | 5,729 | 8,298 | 0 | 1 | 0 | 4,655 |
| **Total** | | | **155** | **20,166** | **32,666** | **3** | **127** | **0** | **16,595** |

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
