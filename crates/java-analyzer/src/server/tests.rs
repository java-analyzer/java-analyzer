use std::{fs, sync::Arc};

use line_index::LineIndex;
use lsp_types::{DiagnosticSeverity, DocumentSymbolParams, GotoDefinitionParams, HoverParams};

use crate::{convert::path_to_uri, test_util::TestDir};

use super::GlobalState;

#[test]
fn surfaces_package_mismatch_and_conflict_diagnostics_in_lsp() {
    let dir = TestDir::new();
    dir.write(".java-version", "17\n");
    dir.write(".sdkmanrc", "java=21.0.2-tem\n");
    dir.write(
        "src/com/example/package-info.java",
        "package com.example;\n",
    );
    let bad_text = "package wrong.pkg;\npublic class Broken {}\n";
    let bad_file = dir.write("src/com/example/Broken.java", bad_text);

    let mut state = GlobalState::with_workspace(dir.path());
    let uri = path_to_uri(&bad_file).unwrap();
    state.set_text(&uri, bad_text.to_string());

    let pub_diags = state.diagnostics(&uri, Some(1));
    assert!(
        pub_diags
            .diagnostics
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
                && d.message
                    .contains("Conflicting Java release specifications")),
        "Expected release conflict warning diagnostic, got: {:?}",
        pub_diags.diagnostics
    );
    assert!(
        pub_diags
            .diagnostics
            .iter()
            .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)
                && d.code
                    == Some(lsp_types::NumberOrString::String(
                        "workspace/package-mismatch".to_string()
                    ))
                && d.message.contains("declared package 'wrong.pkg' does not match package-info.java package 'com.example'")
                && d.message.contains("\nhelp: ")),
        "Expected package mismatch error diagnostic, got: {:?}",
        pub_diags.diagnostics
    );
}

#[test]
fn package_mismatch_updates_live_without_disk_writes_or_reprobing() {
    let dir = TestDir::new();
    let pkg_info = dir.write(
        "src/com/example/package-info.java",
        "package com.example;\n",
    );
    let bad_text = "package wrong.pkg;\npublic class Live {}\n";
    let file_path = dir.write("src/com/example/Live.java", bad_text);

    let mut state = GlobalState::with_workspace(dir.path());
    let uri = path_to_uri(&file_path).unwrap();

    // Remove package-info.java on disk after initial probe: if `set_text` re-probed disk,
    // it would lose the authoritative package-info knowledge.
    fs::remove_file(&pkg_info).unwrap();

    // 1. Open with mismatched package -> error diagnostic reported.
    state.set_text(&uri, bad_text.to_string());
    let diags = state.diagnostics(&uri, Some(1));
    assert!(
        diags.diagnostics.iter().any(|d| {
            d.severity == Some(DiagnosticSeverity::ERROR)
                && d.message.contains("declared package 'wrong.pkg' does not match package-info.java package 'com.example'")
        }),
        "Expected package-info mismatch without re-probing disk, got: {:?}",
        diags.diagnostics
    );

    // 2. Fix package in memory (disk still has `wrong.pkg`) -> diagnostic clears immediately.
    state.set_text(
        &uri,
        "package com.example;\npublic class Live {}\n".to_string(),
    );
    let diags = state.diagnostics(&uri, Some(2));
    assert!(
        diags.diagnostics.is_empty(),
        "Expected diagnostics to clear on in-memory fix, got: {:?}",
        diags.diagnostics
    );

    // 3. Introduce a new mismatch in memory -> diagnostic reflects the live buffer.
    state.set_text(
        &uri,
        "package other.bad;\npublic class Live {}\n".to_string(),
    );
    let diags = state.diagnostics(&uri, Some(3));
    assert!(
        diags.diagnostics.iter().any(|d| {
            d.severity == Some(DiagnosticSeverity::ERROR)
                && d.message.contains("declared package 'other.bad' does not match package-info.java package 'com.example'")
        }),
        "Expected live mismatch for 'other.bad', got: {:?}",
        diags.diagnostics
    );
}

#[test]
fn line_index_cache_tracks_workspace_edits_closes_and_fallback() {
    let dir = TestDir::new();
    let disk_path = dir.write("src/Disk.java", "class Disk {\n    int x;\n}\n");
    let temp_path = dir.write("src/Temp.java", "class Temp {}\n");
    let disk_uri = path_to_uri(&disk_path).unwrap();
    let temp_uri = path_to_uri(&temp_path).unwrap();

    let mut state = GlobalState::with_workspace(dir.path());
    let disk_id = state.files[&disk_uri];
    let temp_id = state.files[&temp_uri];
    assert!(state.line_indexes.contains_key(&disk_id));
    assert!(state.line_indexes.contains_key(&temp_id));

    // Editing updates cached LineIndex.
    state.set_text(
        &disk_uri,
        "class Disk {\n    int x;\n    int y;\n}\n".to_string(),
    );
    assert_eq!(
        *state.line_indexes[&disk_id],
        LineIndex::new("class Disk {\n    int x;\n    int y;\n}\n")
    );

    // Closing an on-disk file reloads disk text and updates cached LineIndex.
    state.close(&disk_uri);
    assert_eq!(
        *state.line_indexes[&disk_id],
        LineIndex::new("class Disk {\n    int x;\n}\n")
    );

    // Closing a deleted file removes its cached LineIndex.
    fs::remove_file(&temp_path).unwrap();
    state.close(&temp_uri);
    assert!(!state.line_indexes.contains_key(&temp_id));

    // Even if a LineIndex entry is absent, queries fall back cleanly without panicking.
    state.set_text(&disk_uri, "class Disk { int x = ; }\n".to_string());
    Arc::make_mut(&mut state.line_indexes).remove(&disk_id);
    let diags = state.diagnostics(&disk_uri, Some(1));
    assert!(!diags.diagnostics.is_empty());
    let syms = state.document_symbols(DocumentSymbolParams {
        text_document: lsp_types::TextDocumentIdentifier {
            uri: disk_uri.clone(),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    assert!(syms.is_some());
    let _ = state.hover(HoverParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier {
                uri: disk_uri.clone(),
            },
            position: lsp_types::Position::new(0, 6),
        },
        work_done_progress_params: Default::default(),
    });
    let _ = state.goto_definition(GotoDefinitionParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: disk_uri },
            position: lsp_types::Position::new(0, 6),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
}

#[test]
fn diagnostics_deduplicates_non_adjacent_duplicates() {
    let dir = TestDir::new();
    dir.write(".java-version", "17\n");
    dir.write(".sdkmanrc", "java=21.0.2-tem\n");
    dir.write("pom.xml", "<project/>\n");
    dir.write("build.gradle", "");
    let java_path = dir.write("src/Main.java", "class Main {}\n");

    let mut state = GlobalState::with_workspace(dir.path());
    let uri = path_to_uri(&java_path).unwrap();
    state.set_text(&uri, "class Main {}\n".to_string());

    let probe = Arc::make_mut(state.workspace_probe.as_mut().unwrap());
    assert!(probe.conflicts.len() >= 2);
    let first_conflict = probe.conflicts[0].clone();
    let dup_msg = first_conflict.diagnostic_message();
    // Push a duplicate after a different conflict so duplicates are non-adjacent.
    probe.conflicts.push(first_conflict);

    let pub_diags = state.diagnostics(&uri, Some(1));
    assert_eq!(
        pub_diags
            .diagnostics
            .iter()
            .filter(|d| d.message == dup_msg)
            .count(),
        1,
        "Expected non-adjacent duplicate diagnostic to be deduplicated, got: {:?}",
        pub_diags.diagnostics
    );
    assert_eq!(pub_diags.diagnostics.len(), 2);
}

#[test]
fn apply_workspace_probe_clears_file_contents_and_snapshots_share_maps() {
    let dir = TestDir::new();
    dir.write("src/Main.java", "class Main {}\n");

    let state = GlobalState::with_workspace(dir.path());
    assert!(
        state
            .workspace_probe()
            .expect("probe stored")
            .file_contents
            .is_empty(),
        "probe.file_contents should be cleared after loading into AnalysisHost"
    );

    let snap = state.snapshot();
    assert!(Arc::ptr_eq(&state.files, &snap.files));
    assert!(Arc::ptr_eq(&state.file_urls, &snap.file_urls));
    assert!(Arc::ptr_eq(&state.line_indexes, &snap.line_indexes));
    assert!(Arc::ptr_eq(&state.classpath_index, &snap.classpath_index));
    assert!(Arc::ptr_eq(&state.jar_companions, &snap.jar_companions));
}

#[test]
fn to_lsp_diagnostic_maps_code_severities_related_info_and_help() {
    let dir = TestDir::new();
    let main_path = dir.write("src/Main.java", "class Main { int x = 1; }\n");
    let helper_path = dir.write("src/Helper.java", "class Helper { /*😀*/ String s; }\n");

    let state = GlobalState::with_workspace(dir.path());
    let main_uri = path_to_uri(&main_path).unwrap();
    let helper_uri = path_to_uri(&helper_path).unwrap();
    let main_id = state.files[&main_uri];
    let helper_id = state.files[&helper_uri];
    let analysis = state.host.analysis();
    let main_text = analysis.file_text(main_id).unwrap();
    let main_index = state.line_index(main_id, &main_text);

    let lsp_warn = state.to_lsp_diagnostic(
        main_id,
        &main_uri,
        &main_text,
        &main_index,
        &analysis,
        ide::Diagnostic {
            code: "type/incompatible-types",
            range: ide::TextRange::new(13.into(), 22.into()),
            severity: ide::Severity::Warning,
            message: "incompatible types".to_string(),
            related: vec![ide::RelatedInformation {
                file_id: helper_id,
                range: ide::TextRange::new(23.into(), 29.into()),
                message: "declared here".to_string(),
            }],
            help: Some("cast the value".to_string()),
        },
    );
    assert_eq!(lsp_warn.severity, Some(DiagnosticSeverity::WARNING));
    assert_eq!(
        lsp_warn.code,
        Some(lsp_types::NumberOrString::String(
            "type/incompatible-types".to_string()
        ))
    );
    assert_eq!(lsp_warn.message, "incompatible types\nhelp: cast the value");
    let rel = lsp_warn.related_information.unwrap();
    assert_eq!(rel.len(), 1);
    assert_eq!(rel[0].location.uri, helper_uri);
    assert_eq!(rel[0].message, "declared here");

    let lsp_info = state.to_lsp_diagnostic(
        main_id,
        &main_uri,
        &main_text,
        &main_index,
        &analysis,
        ide::Diagnostic {
            code: "inspect/unused-local",
            range: ide::TextRange::new(17.into(), 18.into()),
            severity: ide::Severity::Info,
            message: "unused local `x`".to_string(),
            related: vec![],
            help: None,
        },
    );
    assert_eq!(lsp_info.severity, Some(DiagnosticSeverity::INFORMATION));
    assert!(lsp_info.related_information.is_none());
}
