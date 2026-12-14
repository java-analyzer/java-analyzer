#![expect(
    clippy::unwrap_used,
    reason = "integration test helper functions"
)]

use std::{fs, path::Path, time::Duration};

use xtask::{
    cli::{self, Command, ParsedSourceSpec, SourceArg},
    conformance::{self, Config, Kind, KnownDivergence, Outcome, Source, SourceFilter},
    isolate::{Isolated, run_isolated},
    jtreg::{self, Expectation, JtregCase},
};

/// A scratch directory under the target directory, removed first so reruns start clean.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, relative: &str, text: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn config(sources: Vec<Source>) -> Config {
    Config {
        sources,
        level: syntax::LanguageLevel::latest(),
        timeout: Duration::from_secs(5),
        jobs: 2,
        known_divergences: Vec::new(),
    }
}

fn source(id: &str, dir: &Path, kind: Kind) -> Source {
    Source {
        id: id.to_string(),
        dir: dir.to_path_buf(),
        kind,
        level: syntax::LanguageLevel::latest(),
        filter: SourceFilter::All,
    }
}

// ---- isolation ----

#[test]
fn isolation_returns_the_value() {
    let result = run_isolated(Duration::from_secs(5), || 6 * 7);
    assert!(matches!(result, Isolated::Done(42)), "{result:?}");
}

#[test]
fn isolation_contains_a_panic() {
    xtask::isolate::silence_panics();
    let result = run_isolated(Duration::from_secs(5), || -> u32 { panic!("boom {}", 1) });
    match result {
        Isolated::Panicked(message) => assert_eq!(message, "boom 1"),
        other => panic!("expected a contained panic, got {other:?}"),
    }
}

#[test]
fn isolation_gives_up_on_a_hang() {
    let result = run_isolated(Duration::from_millis(100), || {
        std::thread::sleep(Duration::from_secs(3));
    });
    assert!(matches!(result, Isolated::TimedOut), "{result:?}");
}

// ---- running a source ----

#[test]
fn valid_and_invalid_sources_are_judged_by_their_kind() {
    let valid = scratch("judged-valid");
    write(&valid, "A.java", "class A { int x; }");
    write(
        &valid,
        "sub/B.java",
        "class B { void f() { int y = 1 + 2; } }",
    );
    write(&valid, "Broken.java", "class Broken {");
    write(&valid, "notes.txt", "not java, not parsed");

    let invalid = scratch("judged-invalid");
    write(&invalid, "Bad.java", "class Bad {");
    write(&invalid, "Fine.java", "class Fine {}");

    let report = conformance::run(&config(vec![
        source("valid", &valid, Kind::Valid),
        source("invalid", &invalid, Kind::Invalid),
    ]));

    let v = &report.sources[0];
    assert_eq!(
        v.results.len(),
        3,
        "only .java files are parsed: {:?}",
        v.results
    );
    assert_eq!(v.conforming(), 2);
    let gaps: Vec<_> = v.gaps().map(|r| r.path.as_str()).collect();
    assert_eq!(gaps, ["Broken.java"]);

    let i = &report.sources[1];
    assert_eq!(i.conforming(), 1);
    let gaps: Vec<_> = i.gaps().map(|r| r.path.as_str()).collect();
    assert_eq!(
        gaps,
        ["Fine.java"],
        "an invalid file that parses cleanly is a compliance gap"
    );

    assert_eq!(report.critical_count(), 0);
}

#[test]
fn paths_are_relative_with_forward_slashes_and_sorted() {
    let dir = scratch("paths");
    write(&dir, "b/Two.java", "class Two {}");
    write(&dir, "a/One.java", "class One {}");
    write(&dir, "Top.java", "class Top {}");

    let report = conformance::run(&config(vec![source("s", &dir, Kind::Valid)]));
    let paths: Vec<_> = report.sources[0]
        .results
        .iter()
        .map(|r| r.path.as_str())
        .collect();
    assert_eq!(paths, ["Top.java", "a/One.java", "b/Two.java"]);
}

#[test]
fn error_details_are_kept_for_triage() {
    let text = "class A {\n    int x\n}\n".to_string();
    match conformance::check_file(text, Duration::from_secs(5)) {
        Outcome::Errors { count, first } => {
            assert_eq!(count, 1);
            assert_eq!(first, ["2:10 ';' expected"]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn files_that_are_not_utf8_are_skipped_not_fatal() {
    let dir = scratch("not-utf8");
    write(&dir, "Good.java", "class Good {}");
    fs::write(dir.join("Latin1.java"), [b'c', b'l', 0xE9, 0xFF]).unwrap();

    let report = conformance::run(&config(vec![source("s", &dir, Kind::Valid)]));
    let s = &report.sources[0];
    assert_eq!(s.results.len(), 1);
    assert_eq!(s.skipped_files.len(), 1);
    assert_eq!(s.skipped_files[0].0, "Latin1.java");
    assert!(s.skipped_files[0].1.contains("UTF-8"));
}

#[test]
fn a_missing_or_empty_source_is_skipped_with_a_reason() {
    let empty = scratch("empty-source");
    let missing = empty.join("does-not-exist");

    let report = conformance::run(&config(vec![
        source("missing", &missing, Kind::Valid),
        source("empty", &empty, Kind::Valid),
    ]));
    assert!(
        report.sources[0]
            .skipped
            .as_deref()
            .unwrap()
            .contains("not a directory")
    );
    assert!(
        report.sources[1]
            .skipped
            .as_deref()
            .unwrap()
            .contains("no .java files")
    );
}

#[cfg(unix)]
#[test]
fn symlink_cycles_do_not_hang_the_walk() {
    let dir = scratch("symlink-cycle");
    write(&dir, "A.java", "class A {}");
    std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();

    let report = conformance::run(&config(vec![source("s", &dir, Kind::Valid)]));
    assert_eq!(report.sources[0].results.len(), 1);
}

// ---- report output ----

#[test]
fn report_files_are_written_with_the_documented_schema() {
    let valid = scratch("report-valid");
    write(&valid, "Good.java", "class Good {}");
    write(&valid, "Bad.java", "class Bad {");
    let out = scratch("report-out");

    let report = conformance::run(&config(vec![source("valid", &valid, Kind::Valid)]));
    conformance::write_report(&report, &out).unwrap();

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(json["schema"], 1);
    let source = &json["sources"][0];
    assert_eq!(source["id"], "valid");
    assert_eq!(source["kind"], "valid");
    assert_eq!(source["level"], "Java 27");
    assert_eq!(source["files"], 2);
    assert_eq!(source["conforming"], 1);
    assert_eq!(source["gaps"][0]["path"], "Bad.java");
    assert_eq!(source["gaps"][0]["outcome"], "errors");
    assert_eq!(source["critical"], serde_json::json!([]));

    let markdown = fs::read_to_string(out.join("report.md")).unwrap();
    assert!(markdown.contains("Critical findings: none"));
    assert!(
        markdown.contains("| valid | Java 27 | valid | 2 | 1 | 50.0% | 0 |"),
        "{markdown}"
    );
    assert!(markdown.contains("`Bad.java`"));
    assert!(
        markdown.contains("'}' expected"),
        "the first-error histogram is shown: {markdown}"
    );

    let failures = fs::read_to_string(out.join("failures/valid/completeness.txt")).unwrap();
    assert_eq!(failures, "Bad.java\n");
}

#[test]
fn clean_run_writes_no_failure_lists() {
    let valid = scratch("clean-valid");
    write(&valid, "Good.java", "class Good {}");
    let out = scratch("clean-out");

    let report = conformance::run(&config(vec![source("valid", &valid, Kind::Valid)]));
    conformance::write_report(&report, &out).unwrap();
    assert!(out.join("report.json").exists());
    assert!(!out.join("failures").exists());
}

// ---- command line ----

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn command_line_parsing() {
    match cli::parse_args(args(&[
        "conformance",
        "--valid",
        "a",
        "--invalid",
        "b",
        "--preview-jtreg",
        "jdk-21-prev=c@21",
        "--jobs",
        "4",
        "--timeout",
        "9",
    ]))
    .unwrap()
    {
        Command::Conformance(parsed) => {
            assert_eq!(parsed.config.timeout_secs, 9);
            assert_eq!(parsed.config.jobs, 4);
            assert_eq!(parsed.config.level, syntax::LanguageLevel::latest());
            assert_eq!(parsed.out, Path::new("target/conformance"));
            assert_eq!(
                parsed.config.sources,
                [
                    SourceArg {
                        id: None,
                        dir: "a".into(),
                        kind: Kind::Valid,
                        level: syntax::LanguageLevel::latest(),
                        filter: SourceFilter::All,
                    },
                    SourceArg {
                        id: Some("jdk-21-prev".to_string()),
                        dir: "c".into(),
                        kind: Kind::Valid,
                        level: syntax::LanguageLevel::new(syntax::Release::JAVA_21, true),
                        filter: SourceFilter::PositivePreviewJtreg,
                    },
                    SourceArg {
                        id: None,
                        dir: "b".into(),
                        kind: Kind::Invalid,
                        level: syntax::LanguageLevel::latest(),
                        filter: SourceFilter::All,
                    },
                ]
            );
        }
        other => panic!("{other:?}"),
    }

    match cli::parse_args(args(&[
        "conformance",
        "--valid",
        "a",
        "--release",
        "14",
        "--preview",
    ]))
    .unwrap()
    {
        Command::Conformance(parsed) => {
            assert_eq!(
                parsed.config.level,
                syntax::LanguageLevel::new(syntax::Release::JAVA_14, true)
            );
            assert_eq!(
                parsed.config.sources[0].level,
                syntax::LanguageLevel::new(syntax::Release::JAVA_14, true)
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(cli::parse_args(args(&[])).unwrap(), Command::Help);
    assert_eq!(
        cli::parse_args(args(&["conformance", "--help"])).unwrap(),
        Command::Help
    );

    for bad in [
        &["frobnicate"][..],
        &["conformance", "--bogus"],
        &["conformance", "--valid"],
        &["conformance", "--valid", "=bad"],
        &["conformance", "--valid", "id="],
        &["conformance", "--valid", "dir@0"],
        &["conformance", "--valid", "dir@99abc"],
        &["conformance", "--jobs", "0"],
        &["conformance", "--timeout", "0"],
        &["conformance", "--timeout", "soon"],
    ] {
        assert!(cli::parse_args(args(bad)).is_err(), "{bad:?}");
        assert_eq!(cli::run(args(bad)), 2, "{bad:?}");
    }
}

#[test]
fn parse_source_spec_handles_ids_levels_and_paths_with_special_chars() {
    let default_level = syntax::LanguageLevel::latest();

    assert_eq!(
        cli::parse_source_spec("jdk-8=/corpora/jdk-8@8", default_level, false).unwrap(),
        ParsedSourceSpec {
            id: Some("jdk-8".to_string()),
            dir: "/corpora/jdk-8".into(),
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_8, false),
        }
    );
    assert_eq!(
        cli::parse_source_spec(
            "jdk-21-preview=/corpora/jdk-21-preview@21+preview",
            default_level,
            false,
        )
        .unwrap(),
        ParsedSourceSpec {
            id: Some("jdk-21-preview".to_string()),
            dir: "/corpora/jdk-21-preview".into(),
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_21, true),
        }
    );
    assert_eq!(
        cli::parse_source_spec("foo=bar@14-preview", default_level, false).unwrap(),
        ParsedSourceSpec {
            id: Some("foo".to_string()),
            dir: "bar".into(),
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_14, true),
        }
    );
    assert_eq!(
        cli::parse_source_spec("/tmp/a=b/src", default_level, false).unwrap(),
        ParsedSourceSpec {
            id: None,
            dir: "/tmp/a=b/src".into(),
            level: default_level,
        }
    );
    assert_eq!(
        cli::parse_source_spec("/tmp/foo@bar/src", default_level, false).unwrap(),
        ParsedSourceSpec {
            id: None,
            dir: "/tmp/foo@bar/src".into(),
            level: default_level,
        }
    );
    assert_eq!(
        cli::parse_source_spec("/tmp/foo@bar", default_level, true).unwrap(),
        ParsedSourceSpec {
            id: None,
            dir: "/tmp/foo@bar".into(),
            level: syntax::LanguageLevel::new(default_level.release, true),
        }
    );
    assert_eq!(
        cli::parse_source_spec("jtreg@21", default_level, true).unwrap(),
        ParsedSourceSpec {
            id: None,
            dir: "jtreg".into(),
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_21, true),
        }
    );

    for bad in ["", "=foo", "foo=", "dir@0", "dir@99abc", "dir@+preview", "dir@14+prev"] {
        assert!(
            cli::parse_source_spec(bad, default_level, false).is_err(),
            "expected error for {bad:?}"
        );
    }
}

#[test]
fn source_ids_are_unique() {
    let parsed = match cli::parse_args(args(&[
        "conformance",
        "--valid",
        "x/src",
        "--valid",
        "y/src",
        "--invalid",
        "z/other",
    ]))
    .unwrap()
    {
        Command::Conformance(parsed) => parsed,
        other => panic!("{other:?}"),
    };
    let ids: Vec<_> = cli::to_config(&parsed.config)
        .sources
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, ["src", "src-2", "other"]);
}

#[test]
fn a_run_with_nothing_to_do_succeeds_and_a_usage_error_does_not() {
    let out = scratch("cli-nothing");
    let code = cli::run(args(&["conformance", "--out", out.to_str().unwrap()]));
    assert_eq!(code, 0, "no sources is not a failure");
    assert!(out.join("report.json").exists());

    assert_eq!(cli::run(args(&["conformance", "--bogus"])), 2);
}

#[test]
fn conformance_results_never_change_the_exit_code() {
    let valid = scratch("exit-valid");
    write(&valid, "Broken.java", "class Broken {");
    let out = scratch("exit-out");
    let code = cli::run(args(&[
        "conformance",
        "--valid",
        valid.to_str().unwrap(),
        "--invalid",
        scratch("exit-missing-parent")
            .join("nope")
            .to_str()
            .unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]));
    assert_eq!(code, 0, "gaps and skipped sources are report-only");
}

#[test]
fn an_unwritable_output_directory_is_a_tool_failure() {
    let dir = scratch("unwritable");
    write(&dir, "file", "a file where a directory is needed");
    let code = cli::run(args(&[
        "conformance",
        "--out",
        dir.join("file/sub").to_str().unwrap(),
    ]));
    assert_eq!(code, 1);
}

// ---- jtreg header parser and allowlist classification ----

#[test]
fn jtreg_header_parsing_and_allowlist_classification() {
    let allowlist = jtreg::parse_allowlist(include_str!("../conformance/parser_errors.txt"));
    assert!(allowlist.contains("compiler.err.expected"));

    // Plain `@compile`: valid at latest release.
    let valid_src = "/*\n * @test\n * @compile Foo.java\n */\nclass Foo {}\n";
    assert_eq!(
        jtreg::classify(valid_src, |_| None, &allowlist),
        JtregCase {
            expectation: Expectation::Valid,
            level: syntax::LanguageLevel::latest(),
        }
    );

    // `@compile --release 14 --enable-preview`: valid at Java 14 preview.
    let preview_src =
        "/*\n * @test\n * @compile --release 14 --enable-preview R.java\n */\nrecord R() {}\n";
    assert_eq!(
        jtreg::classify(preview_src, |_| None, &allowlist),
        JtregCase {
            expectation: Expectation::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_14, true),
        }
    );

    // `@compile -source 1.8`: valid at Java 8.
    let source8 = "/* @test\n * @compile -source 1.8 Old.java\n */\nclass Old { int _ = 1; }\n";
    assert_eq!(
        jtreg::classify(source8, |_| None, &allowlist),
        JtregCase {
            expectation: Expectation::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_8, false),
        }
    );

    // `@compile/fail/ref=Bad.out` with only parser-phase error codes: invalid.
    let fail_syntax =
        "/*\n * @test\n * @compile/fail/ref=Bad.out -XDrawDiagnostics Bad.java\n */\nclass Bad {\n";
    let bad_out = "Bad.java:5:12: compiler.err.premature.eof\n1 error\n";
    assert_eq!(
        jtreg::classify(
            fail_syntax,
            |name| (name == "Bad.out").then(|| bad_out.to_string()),
            &allowlist
        ),
        JtregCase {
            expectation: Expectation::Invalid,
            level: syntax::LanguageLevel::latest(),
        }
    );

    // `@compile/fail/ref=Sem.out` containing a semantic error code: skipped.
    let fail_sem = "/*\n * @test\n * @compile/fail/ref=Sem.out -XDrawDiagnostics Sem.java\n */\nclass Sem {}\n";
    let sem_out = "Sem.java:2:5: compiler.err.expected: ';'\nSem.java:3:5: compiler.err.cant.resolve.location: ...\n2 errors\n";
    assert!(matches!(
        jtreg::classify(
            fail_sem,
            |name| (name == "Sem.out").then(|| sem_out.to_string()),
            &allowlist
        )
        .expectation,
        Expectation::Skipped(_)
    ));

    // `@compile/fail` without a `ref=*.out` file: skipped.
    let no_ref = "/* @test\n * @compile/fail NoRef.java\n */\nclass NoRef {}\n";
    assert!(matches!(
        jtreg::classify(no_ref, |_| None, &allowlist).expectation,
        Expectation::Skipped(_)
    ));

    // Helper file with no `@compile` directive: skipped.
    let helper = "/* helper class */\nclass Helper {}\n";
    assert!(matches!(
        jtreg::classify(helper, |_| None, &allowlist).expectation,
        Expectation::Skipped(_)
    ));
}

#[test]
fn positive_preview_jtreg_classifier_covers_all_cases() {
    use syntax::Release;

    // 1. Modern `@test` + `@enablePreview` with `@run main` and `/** ... */` Javadoc-style header
    // (like Valhalla's CanonicalCtorTest.java).
    let modern_javadoc = "\
/**
 * @test
 * @summary Check preview feature
 * @enablePreview
 * @run main/othervm CanonicalCtorTest
 */
class CanonicalCtorTest {}
";
    assert!(jtreg::is_positive_preview_test(modern_javadoc, Release::JAVA_21));
    assert!(jtreg::is_positive_preview_test(modern_javadoc, Release::JAVA_27));

    // 2. JDK 12-17 `@test` + `@compile --enable-preview -source ${jdk.version} Foo.java`.
    let jdk12_17 = "\
/*
 * @test
 * @compile --enable-preview
 *          -source ${jdk.version} Foo.java
 * @run main/othervm --enable-preview Foo
 */
class Foo {}
";
    assert!(jtreg::is_positive_preview_test(jdk12_17, Release::JAVA_14));

    // Also `--run compile/junit/testng --enable-preview` without `@enablePreview`.
    let run_junit = "\
/* @test
 * @run junit/othervm --enable-preview JunitPreviewTest
 */
class JunitPreviewTest {}
";
    assert!(jtreg::is_positive_preview_test(run_junit, Release::JAVA_21));

    // 3. Rejection of `@test` + `@enablePreview` + `@compile/fail/ref=Foo.out Foo.java`.
    let compile_fail = "\
/*
 * @test
 * @enablePreview
 * @compile/fail/ref=Foo.out -XDrawDiagnostics Foo.java
 */
class Foo {
";
    assert!(!jtreg::is_positive_preview_test(compile_fail, Release::JAVA_21));

    // 4. Rejection of `@run compile/fail`.
    let run_compile_fail = "\
/*
 * @test
 * @enablePreview
 * @run compile/fail/ref=Bad.out Bad.java
 */
class Bad {}
";
    assert!(!jtreg::is_positive_preview_test(run_compile_fail, Release::JAVA_21));

    // 5. Rejection of helper files without `@test`.
    let helper = "\
/*
 * Helper class for another @enablePreview test.
 * @compile --enable-preview Helper.java
 */
class Helper {}
";
    assert!(!jtreg::is_positive_preview_test(helper, Release::JAVA_21));

    // 6. Rejection of non-preview `@test` files.
    let non_preview = "\
/*
 * @test
 * @compile Plain.java
 * @run main Plain
 */
class Plain {}
";
    assert!(!jtreg::is_positive_preview_test(non_preview, Release::JAVA_21));

    // 7. Rejection of explicit mismatched `-source 12` / `--release 12` / `--release=12` when target is 21.
    for flag in ["-source 12", "--source 12", "--release 12", "--release=12"] {
        let mismatched = format!(
            "/* @test\n * @compile --enable-preview {flag} OldPreview.java\n */\nclass OldPreview {{}}\n"
        );
        assert!(
            !jtreg::is_positive_preview_test(&mismatched, Release::JAVA_21),
            "should reject {flag} when target is 21"
        );
        assert!(
            jtreg::is_positive_preview_test(&mismatched, Release::JAVA_12),
            "should accept {flag} when target is 12"
        );
    }

    // 8. Ignore `"/* @test @enablePreview @compile/fail */"` inside a string literal when outer
    // header is positive.
    let string_with_fake_fail = r#"
/*
 * @test
 * @enablePreview
 * @run main OuterPositive
 */
class OuterPositive {
    String trap = "/* @test @enablePreview @compile/fail */";
    String blockTrap = """
        /* @test @enablePreview @compile/fail */
        """;
}
"#;
    assert!(jtreg::is_positive_preview_test(
        string_with_fake_fail,
        Release::JAVA_21
    ));

    // And vice versa: negative outer header with positive fake header inside a string literal.
    let string_with_fake_positive = r#"
/* @test @enablePreview @compile/fail */
class OuterNegative {
    String trap = "/* @test @enablePreview @run main FakePositive */";
}
"#;
    assert!(!jtreg::is_positive_preview_test(
        string_with_fake_positive,
        Release::JAVA_21
    ));
}

// ---- known divergences ----

#[test]
fn known_divergences_are_excluded_from_unexpected_gaps() {
    let toml_text = r#"
[[divergence]]
path = "sub/KnownLongChain.java"
reason = "Exceeds MAX_CHAIN limit"

[[divergence]]
source = "jdk-8"
path = "Scoped.java"
reason = "JDK 8 only exclusion"
"#;
    let divergences = conformance::parse_known_divergences(toml_text).unwrap();
    assert_eq!(
        divergences,
        vec![
            KnownDivergence {
                source: None,
                path: "sub/KnownLongChain.java".to_string(),
                reason: "Exceeds MAX_CHAIN limit".to_string(),
            },
            KnownDivergence {
                source: Some("jdk-8".to_string()),
                path: "Scoped.java".to_string(),
                reason: "JDK 8 only exclusion".to_string(),
            },
        ]
    );

    let valid_jdk8 = scratch("known-div-jdk8");
    write(&valid_jdk8, "Good.java", "class Good {}");
    write(&valid_jdk8, "sub/KnownLongChain.java", "class KnownLongChain {");
    write(&valid_jdk8, "Scoped.java", "class Scoped {");
    write(&valid_jdk8, "Unexpected.java", "class Unexpected {");

    let valid_jdk27 = scratch("known-div-jdk27");
    write(&valid_jdk27, "Scoped.java", "class Scoped {");

    let out = scratch("known-div-out");

    let mut cfg = config(vec![
        source("jdk-8", &valid_jdk8, Kind::Valid),
        source("jdk-27", &valid_jdk27, Kind::Valid),
    ]);
    cfg.known_divergences = divergences;
    let report = conformance::run(&cfg);
    conformance::write_report(&report, &out).unwrap();

    let s8 = &report.sources[0];
    let unexpected8: Vec<_> = s8.gaps().map(|r| r.path.as_str()).collect();
    assert_eq!(
        unexpected8,
        ["Unexpected.java"],
        "known divergences (unscoped and matching source) must be excluded from unexpected gaps"
    );
    let known8: Vec<_> = s8
        .known_divergences()
        .map(|(r, _)| r.path.as_str())
        .collect();
    assert_eq!(known8, ["Scoped.java", "sub/KnownLongChain.java"]);

    let s27 = &report.sources[1];
    let unexpected27: Vec<_> = s27.gaps().map(|r| r.path.as_str()).collect();
    assert_eq!(
        unexpected27,
        ["Scoped.java"],
        "source-scoped divergence for jdk-8 must NOT exclude jdk-27"
    );

    let failures = fs::read_to_string(out.join("failures/jdk-8/completeness.txt")).unwrap();
    assert_eq!(failures, "Unexpected.java\n");
}

#[test]
fn per_source_levels_preview_jtreg_filtering_and_parallel_determinism() {
    let java8_dir = scratch("multi-jdk-8");
    write(&java8_dir, "UnderscoreIdent.java", "class UnderscoreIdent { int _ = 1; }");

    let java21_dir = scratch("multi-jdk-21");
    write(&java21_dir, "UnnamedVar.java", "class UnnamedVar { void f() { int _ = 1; } }");

    let jtreg_dir = scratch("multi-jtreg-21-prev");
    write(
        &jtreg_dir,
        "Positive.java",
        "/* @test\n * @enablePreview\n * @run main Positive\n */\nclass Positive { void f() { int _ = 1; } }\n",
    );
    write(
        &jtreg_dir,
        "Negative.java",
        "/* @test\n * @enablePreview\n * @compile/fail/ref=Negative.out Negative.java\n */\nclass Negative {\n",
    );
    write(
        &jtreg_dir,
        "Helper.java",
        "/* Helper without test tag */\nclass Helper {\n",
    );

    let empty_jtreg_dir = scratch("multi-jtreg-empty");
    write(
        &empty_jtreg_dir,
        "NotPreview.java",
        "/* @test\n * @compile Plain.java\n */\nclass Plain {}\n",
    );

    let mut cfg = config(vec![
        Source {
            id: "jdk-8".to_string(),
            dir: java8_dir,
            kind: Kind::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_8, false),
            filter: SourceFilter::All,
        },
        Source {
            id: "jdk-21".to_string(),
            dir: java21_dir,
            kind: Kind::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_21, false),
            filter: SourceFilter::All,
        },
        Source {
            id: "jdk-21-preview".to_string(),
            dir: jtreg_dir,
            kind: Kind::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_21, true),
            filter: SourceFilter::PositivePreviewJtreg,
        },
        Source {
            id: "jdk-12-preview".to_string(),
            dir: empty_jtreg_dir,
            kind: Kind::Valid,
            level: syntax::LanguageLevel::new(syntax::Release::JAVA_12, true),
            filter: SourceFilter::PositivePreviewJtreg,
        },
    ]);
    cfg.jobs = 4;

    let report = conformance::run(&cfg);
    assert_eq!(report.sources[0].conforming(), 1);
    // Java 21 without preview rejects unnamed `_` variable (preview in 21, stable in 22).
    assert_eq!(report.sources[1].conforming(), 0);
    // PositivePreviewJtreg selects only Positive.java and parses it with preview=true.
    assert_eq!(report.sources[2].results.len(), 1);
    assert_eq!(report.sources[2].results[0].path, "Positive.java");
    assert_eq!(report.sources[2].conforming(), 1);
    assert!(report.sources[2].skipped_files.is_empty());
    // Empty after PositivePreviewJtreg filtering records a clean skip reason.
    assert!(
        report.sources[3]
            .skipped
            .as_deref()
            .unwrap()
            .contains("no positive preview jtreg .java files")
    );
}

#[test]
fn plaintext_summary_table_is_aligned_with_totals_and_notes() {
    let clean = scratch("table-clean");
    write(&clean, "Clean.java", "class Clean {}");
    let valid = scratch("table-valid");
    write(&valid, "A.java", "class A {}");
    write(&valid, "Known.java", "class Known {");
    let empty = scratch("table-empty");

    let mut cfg = config(vec![
        source("commons-lang", &clean, Kind::Valid),
        source("jdk-27-ga", &valid, Kind::Valid),
        source("empty-src", &empty, Kind::Valid),
    ]);
    cfg.known_divergences = vec![KnownDivergence {
        source: None,
        path: "Known.java".to_string(),
        reason: "known limit".to_string(),
    }];

    let report = conformance::run(&cfg);
    let table = conformance::format_summary_table(&report);

    let skip_note = format!("skipped (no .java files under {})", empty.display());
    let note_sep = "-".repeat(skip_note.len());
    let expected = format!(
        "\
Source        Level    Files  Conforming     Rate  Critical  Notes
------------  -------  -----  ----------  -------  --------  {note_sep}
commons-lang  Java 27      1           1  100.0%          0  clean
jdk-27-ga     Java 27      2           1  100.0%*         0  1 known divergence(s)
empty-src     Java 27      -           -       -          -  {skip_note}
------------  -------  -----  ----------  -------  --------  {note_sep}
Total                      3           2  100.0%*         0  1 known divergence(s)
"
    );
    assert_eq!(table, expected);
}

#[test]
fn merging_report_shards_is_lossless_and_matches_combined_run() {
    let valid_dir = scratch("merge-valid");
    write(&valid_dir, "Good.java", "class Good {}");
    write(&valid_dir, "Broken.java", "class Broken {");
    // Matches the unscoped entry in `xtask/conformance/known-divergences.toml`.
    write(
        &valid_dir,
        "MethodParameters/UncommonParamNames.java",
        "class \\u0041 {",
    );
    fs::write(valid_dir.join("BadUtf8.java"), [0xff, 0xfe]).unwrap();

    let invalid_dir = scratch("merge-invalid");
    write(&invalid_dir, "Bad.java", "class Bad {");
    write(&invalid_dir, "UnexpectedClean.java", "class UnexpectedClean {}");

    let empty_dir = scratch("merge-empty");

    let valid_spec = format!("v={valid_dir}@21", valid_dir = valid_dir.display());
    let invalid_spec = format!(
        "inv={invalid_dir}@21+preview",
        invalid_dir = invalid_dir.display()
    );
    let empty_spec = format!("skip={empty_dir}@8", empty_dir = empty_dir.display());

    let combined_out = scratch("merge-combined-out");
    assert_eq!(
        cli::run(args(&[
            "conformance",
            "--valid",
            &valid_spec,
            "--invalid",
            &invalid_spec,
            "--invalid",
            &empty_spec,
            "--out",
            combined_out.to_str().unwrap(),
        ])),
        0
    );

    let shard1_out = scratch("merge-shard1-out");
    assert_eq!(
        cli::run(args(&[
            "conformance",
            "--valid",
            &valid_spec,
            "--out",
            shard1_out.to_str().unwrap(),
        ])),
        0
    );

    let shard2_out = scratch("merge-shard2-out");
    assert_eq!(
        cli::run(args(&[
            "conformance",
            "--invalid",
            &invalid_spec,
            "--invalid",
            &empty_spec,
            "--out",
            shard2_out.to_str().unwrap(),
        ])),
        0
    );

    let merged_out = scratch("merge-merged-out");
    let shard1_json = shard1_out.join("report.json");
    let shard2_json = shard2_out.join("report.json");
    assert_eq!(
        cli::run(args(&[
            "conformance",
            "--merge",
            shard1_json.to_str().unwrap(),
            "--merge",
            shard2_json.to_str().unwrap(),
            "--out",
            merged_out.to_str().unwrap(),
        ])),
        0
    );

    assert_eq!(
        fs::read_to_string(merged_out.join("report.json")).unwrap(),
        fs::read_to_string(combined_out.join("report.json")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(merged_out.join("report.md")).unwrap(),
        fs::read_to_string(combined_out.join("report.md")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(merged_out.join("failures/v/completeness.txt")).unwrap(),
        fs::read_to_string(combined_out.join("failures/v/completeness.txt")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(merged_out.join("failures/inv/compliance.txt")).unwrap(),
        fs::read_to_string(combined_out.join("failures/inv/compliance.txt")).unwrap()
    );

    let combined_loaded = conformance::load_report_json(&combined_out.join("report.json")).unwrap();
    let merged_loaded = conformance::load_report_json(&merged_out.join("report.json")).unwrap();
    assert_eq!(
        conformance::format_summary_table(&merged_loaded),
        conformance::format_summary_table(&combined_loaded)
    );
}

#[test]
fn parse_report_json_preserves_critical_findings_and_rejects_invalid_inputs() {
    let report = conformance::Report {
        sources: vec![
            conformance::SourceReport {
                id: "s1".to_string(),
                dir: "/tmp/s1".into(),
                kind: Kind::Valid,
                level: syntax::LanguageLevel::new(syntax::Release::JAVA_17, true),
                skipped: None,
                results: vec![
                    conformance::FileResult {
                        path: "Clean.java".to_string(),
                        outcome: Outcome::Clean,
                    },
                    conformance::FileResult {
                        path: "Panic.java".to_string(),
                        outcome: Outcome::Panicked("boom".to_string()),
                    },
                    conformance::FileResult {
                        path: "Hang.java".to_string(),
                        outcome: Outcome::TimedOut,
                    },
                    conformance::FileResult {
                        path: "Lossy.java".to_string(),
                        outcome: Outcome::RoundtripFailed,
                    },
                    conformance::FileResult {
                        path: "Gap.java".to_string(),
                        outcome: Outcome::Errors {
                            count: 2,
                            first: vec!["1:1 err".to_string()],
                        },
                    },
                    conformance::FileResult {
                        path: "Known.java".to_string(),
                        outcome: Outcome::Errors {
                            count: 1,
                            first: vec!["1:1 known".to_string()],
                        },
                    },
                ],
                extra_conforming: 0,
                skipped_files: vec![("Bin.java".to_string(), "not valid UTF-8".to_string())],
                known: vec![KnownDivergence {
                    source: Some("s1".to_string()),
                    path: "Known.java".to_string(),
                    reason: "known issue".to_string(),
                }],
            },
            conformance::SourceReport {
                id: "s2".to_string(),
                dir: "/tmp/s2".into(),
                kind: Kind::Invalid,
                level: syntax::LanguageLevel::new(syntax::Release::JAVA_8, false),
                skipped: None,
                results: vec![
                    conformance::FileResult {
                        path: "Rejected.java".to_string(),
                        outcome: Outcome::Errors {
                            count: 1,
                            first: vec!["1:1 err".to_string()],
                        },
                    },
                    conformance::FileResult {
                        path: "KnownInv.java".to_string(),
                        outcome: Outcome::Clean,
                    },
                ],
                extra_conforming: 0,
                skipped_files: Vec::new(),
                known: vec![KnownDivergence {
                    source: Some("s2".to_string()),
                    path: "KnownInv.java".to_string(),
                    reason: "known invalid".to_string(),
                }],
            },
        ],
    };

    let orig_out = scratch("roundtrip-orig");
    conformance::write_report(&report, &orig_out).unwrap();

    let loaded = conformance::load_report_json(&orig_out.join("report.json")).unwrap();
    let loaded_out = scratch("roundtrip-loaded");
    conformance::write_report(&loaded, &loaded_out).unwrap();

    assert_eq!(
        fs::read_to_string(loaded_out.join("report.json")).unwrap(),
        fs::read_to_string(orig_out.join("report.json")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(loaded_out.join("report.md")).unwrap(),
        fs::read_to_string(orig_out.join("report.md")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(loaded_out.join("failures/s1/critical.txt")).unwrap(),
        fs::read_to_string(orig_out.join("failures/s1/critical.txt")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(loaded_out.join("failures/s1/completeness.txt")).unwrap(),
        fs::read_to_string(orig_out.join("failures/s1/completeness.txt")).unwrap()
    );
    assert_eq!(
        conformance::format_summary_table(&loaded),
        conformance::format_summary_table(&report)
    );

    assert!(conformance::parse_report_json(r#"{"schema": 99, "sources": []}"#).is_err());
    assert!(
        conformance::parse_report_json(
            r#"{"schema": 1, "sources": [{"id":"x","kind":"valid","files":5,"conforming":1}]}"#
        )
        .is_err()
    );

    let bad_merge_out = scratch("bad-merge-out");
    assert_eq!(
        cli::run(args(&[
            "conformance",
            "--merge",
            orig_out.join("does-not-exist.json").to_str().unwrap(),
            "--out",
            bad_merge_out.to_str().unwrap(),
        ])),
        1
    );
}
