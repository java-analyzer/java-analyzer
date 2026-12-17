#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test assertions"
)]

mod common;

use std::{collections::HashMap, fs, thread};

use common::{TempWorkspace, shutdown, start_server_with_root};
use java_analyzer::convert::{path_to_uri, position_to_offset};
use lsp_server::{Connection, Message, Notification, Request, RequestId};
use lsp_types::{TextEdit, WorkspaceEdit};
use serde_json::{Value, json};

const PUBLISH: &str = "textDocument/publishDiagnostics";

fn apply_lsp_edits(mut text: String, edits: &[TextEdit]) -> String {
    let mut indexed: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|edit| {
            let start = position_to_offset(&text, edit.range.start).unwrap_or(text.len() as u32)
                as usize;
            let end =
                position_to_offset(&text, edit.range.end).unwrap_or(text.len() as u32) as usize;
            (start, end, edit.new_text.as_str())
        })
        .collect();
    indexed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (start, end, replacement) in indexed {
        text.replace_range(start..end, replacement);
    }
    text
}

fn parse_workspace_edit_changes(action: &Value) -> HashMap<String, Vec<TextEdit>> {
    let edit: WorkspaceEdit = serde_json::from_value(action["edit"].clone()).unwrap();
    edit.changes
        .expect("WorkspaceEdit must populate `changes` map")
        .into_iter()
        .map(|(uri, edits)| (uri.to_string(), edits))
        .collect()
}

#[test]
fn initialize_advertises_quickfix_code_action_provider() {
    let (server_conn, client_conn) = Connection::memory();
    let handle = thread::spawn(move || {
        java_analyzer::server::run(server_conn).expect("server failed");
    });

    let init_id = RequestId::from(1);
    client_conn
        .sender
        .send(Message::Request(Request::new(
            init_id.clone(),
            "initialize".to_string(),
            json!({ "capabilities": {} }),
        )))
        .unwrap();

    let init_result = loop {
        match client_conn.receiver.recv().unwrap() {
            Message::Response(resp) if resp.id == init_id => {
                break resp.response_result.unwrap();
            }
            _ => continue,
        }
    };

    let cap = &init_result["capabilities"]["codeActionProvider"];
    assert_eq!(cap["codeActionKinds"], json!(["quickfix"]), "{cap:?}");

    client_conn
        .sender
        .send(Message::Notification(Notification::new(
            "initialized".to_string(),
            json!({}),
        )))
        .unwrap();
    let shutdown_id = RequestId::from(2);
    client_conn
        .sender
        .send(Message::Request(Request::new(
            shutdown_id,
            "shutdown".to_string(),
            Value::Null,
        )))
        .unwrap();
    let _ = client_conn.receiver.recv().unwrap();
    client_conn
        .sender
        .send(Message::Notification(Notification::new(
            "exit".to_string(),
            Value::Null,
        )))
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn code_action_fixes_package_mismatch_update_and_insert() {
    let ws = TempWorkspace::new();
    ws.write(
        "src/com/example/package-info.java",
        "package com.example;\n",
    );
    let wrong_text = "package wrong.pkg;\npublic class Broken {}\n";
    let wrong_uri = ws.write_uri("src/com/example/Broken.java", wrong_text);
    let missing_text = "public class Missing {}\n";
    let missing_uri = ws.write_uri("src/com/example/Missing.java", missing_text);
    let root_text = "package stray.pkg;\n\npublic class Root {}\n";
    let root_uri = ws.write_uri("src/Root.java", root_text);

    let (mut client, handle) = start_server_with_root(&ws.root_uri());

    // 1. Wrong package declaration -> replace path
    client.open_uri(&wrong_uri, wrong_text);
    let pub_wrong = client.next_notification(PUBLISH);
    let wrong_diags = pub_wrong["diagnostics"].as_array().unwrap();
    let pkg_diag = wrong_diags
        .iter()
        .find(|d| d["code"] == json!("workspace/package-mismatch"))
        .unwrap_or_else(|| panic!("expected package-mismatch diagnostic in {wrong_diags:?}"))
        .clone();

    let actions = client
        .code_action_uri(
            &wrong_uri,
            pkg_diag["range"].clone(),
            vec![pkg_diag.clone()],
            None,
        )
        .as_array()
        .unwrap()
        .clone();
    assert!(!actions.is_empty(), "expected quickfix for PackageMismatch");
    let fix = actions
        .iter()
        .find(|a| a["kind"] == json!("quickfix"))
        .expect("expected quickfix kind");
    let changes = parse_workspace_edit_changes(fix);
    let updated = apply_lsp_edits(wrong_text.to_string(), &changes[&wrong_uri]);
    assert_eq!(updated, "package com.example;\npublic class Broken {}\n");

    // Applying the edit clears diagnostics
    client.change_uri(&wrong_uri, 2, &updated);
    let after_wrong = client.next_notification(PUBLISH);
    assert_eq!(after_wrong["diagnostics"], json!([]));

    // 2. Missing package declaration with authoritative package-info.java -> insert package
    client.open_uri(&missing_uri, missing_text);
    let pub_missing = client.next_notification(PUBLISH);
    let missing_diags = pub_missing["diagnostics"].as_array().unwrap();
    let missing_diag = missing_diags
        .iter()
        .find(|d| d["code"] == json!("workspace/package-mismatch"))
        .unwrap_or_else(|| panic!("expected package-mismatch diagnostic in {missing_diags:?}"))
        .clone();

    let actions2 = client
        .code_action_uri(
            &missing_uri,
            missing_diag["range"].clone(),
            vec![missing_diag],
            None,
        )
        .as_array()
        .unwrap()
        .clone();
    let fix2 = actions2
        .iter()
        .find(|a| a["kind"] == json!("quickfix"))
        .expect("expected quickfix kind");
    let changes2 = parse_workspace_edit_changes(fix2);
    let updated2 = apply_lsp_edits(missing_text.to_string(), &changes2[&missing_uri]);
    assert_eq!(updated2, "package com.example;\n\npublic class Missing {}\n");

    client.change_uri(&missing_uri, 2, &updated2);
    let after_missing = client.next_notification(PUBLISH);
    assert_eq!(after_missing["diagnostics"], json!([]));

    // 3. Stray package declaration directly in source root -> remove declaration (also works with empty context.diagnostics)
    client.open_uri(&root_uri, root_text);
    let pub_root = client.next_notification(PUBLISH);
    let root_diags = pub_root["diagnostics"].as_array().unwrap();
    let root_diag = root_diags
        .iter()
        .find(|d| d["code"] == json!("workspace/package-mismatch"))
        .unwrap_or_else(|| panic!("expected package-mismatch diagnostic in {root_diags:?}"))
        .clone();

    let actions3 = client
        .code_action_uri(&root_uri, root_diag["range"].clone(), vec![], None)
        .as_array()
        .unwrap()
        .clone();
    let fix3 = actions3
        .iter()
        .find(|a| a["kind"] == json!("quickfix"))
        .expect("expected quickfix kind");
    let changes3 = parse_workspace_edit_changes(fix3);
    let updated3 = apply_lsp_edits(root_text.to_string(), &changes3[&root_uri]);
    assert_eq!(updated3, "public class Root {}\n");

    client.change_uri(&root_uri, 2, &updated3);
    let after_root = client.next_notification(PUBLISH);
    assert_eq!(after_root["diagnostics"], json!([]));

    shutdown(client, handle);
}

#[test]
fn code_action_reconciles_release_conflict_preferred_and_offers_toml_fallback() {
    let ws = TempWorkspace::new();
    let java_ver_path = ws.write(".java-version", "17\n");
    let sdkman_path = ws.write(".sdkmanrc", "java=21.0.2-tem\n");
    let tool_ver_path = ws.write(".tool-versions", "java 11\n");
    let main_text = "package com.example;\npublic class Main {}\n";
    let main_uri = ws.write_uri("src/com/example/Main.java", main_text);

    let java_ver_uri = path_to_uri(&java_ver_path).unwrap().to_string();
    let sdkman_uri = path_to_uri(&sdkman_path).unwrap().to_string();
    let tool_ver_uri = path_to_uri(&tool_ver_path).unwrap().to_string();
    let toml_uri = path_to_uri(&ws.path().join(".java-analyzer.toml"))
        .unwrap()
        .to_string();

    let (mut client, handle) = start_server_with_root(&ws.root_uri());
    client.open_uri(&main_uri, main_text);
    let pub_diags = client.next_notification(PUBLISH);
    let diags = pub_diags["diagnostics"].as_array().unwrap();
    let rel_diag = diags
        .iter()
        .find(|d| {
            d["code"] == json!("workspace/release-conflict")
                || d["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("Conflicting Java release specifications"))
        })
        .unwrap_or_else(|| panic!("expected release-conflict diagnostic in {diags:?}"))
        .clone();

    let actions = client
        .code_action_uri(
            &main_uri,
            rel_diag["range"].clone(),
            vec![rel_diag],
            None,
        )
        .as_array()
        .unwrap()
        .clone();

    // 1. Preferred action reconciles external version files to Java 21
    let preferred = actions
        .iter()
        .find(|a| a["isPreferred"] == json!(true))
        .unwrap_or_else(|| panic!("expected preferred quickfix in {actions:?}"));
    assert_eq!(preferred["kind"], json!("quickfix"));
    let pref_changes = parse_workspace_edit_changes(preferred);
    assert!(
        pref_changes.contains_key(&java_ver_uri),
        "expected .java-version edit in {pref_changes:?}"
    );
    assert!(
        pref_changes.contains_key(&tool_ver_uri),
        "expected .tool-versions edit in {pref_changes:?}"
    );
    let new_java_ver = apply_lsp_edits(
        fs::read_to_string(&java_ver_path).unwrap(),
        &pref_changes[&java_ver_uri],
    );
    let new_tool_ver = apply_lsp_edits(
        fs::read_to_string(&tool_ver_path).unwrap(),
        &pref_changes[&tool_ver_uri],
    );
    assert_eq!(new_java_ver.trim(), "21");
    assert_eq!(new_tool_ver.trim(), "java 21");
    assert!(!pref_changes.contains_key(&toml_uri));
    if let Some(sdk_edits) = pref_changes.get(&sdkman_uri) {
        let new_sdk = apply_lsp_edits(fs::read_to_string(&sdkman_path).unwrap(), sdk_edits);
        assert!(new_sdk.contains("21"));
    }

    // 2. Fallback action writes `release = 21` to .java-analyzer.toml
    let fallback = actions
        .iter()
        .find(|a| {
            a["isPreferred"] != json!(true)
                && parse_workspace_edit_changes(a).contains_key(&toml_uri)
        })
        .unwrap_or_else(|| panic!("expected .java-analyzer.toml fallback in {actions:?}"));
    assert_eq!(fallback["kind"], json!("quickfix"));
    let fallback_changes = parse_workspace_edit_changes(fallback);
    let toml_text = apply_lsp_edits(String::new(), &fallback_changes[&toml_uri]);
    assert!(
        toml_text.contains("release = 21"),
        "expected `release = 21` in {toml_text:?}"
    );

    shutdown(client, handle);
}

#[test]
fn code_action_disambiguates_build_tool_conflict_in_toml() {
    let ws = TempWorkspace::new();
    ws.write("pom.xml", "<project/>\n");
    ws.write("build.gradle", "");
    ws.write(".java-analyzer.toml", "release = 21\n");
    let main_text = "package com.example;\npublic class Main {}\n";
    let main_uri = ws.write_uri("src/main/java/com/example/Main.java", main_text);
    let toml_path = ws.path().join(".java-analyzer.toml");
    let toml_uri = path_to_uri(&toml_path).unwrap().to_string();

    let (mut client, handle) = start_server_with_root(&ws.root_uri());
    client.open_uri(&main_uri, main_text);
    let pub_diags = client.next_notification(PUBLISH);
    let diags = pub_diags["diagnostics"].as_array().unwrap();
    let build_diag = diags
        .iter()
        .find(|d| {
            d["code"] == json!("workspace/build-tool-conflict")
                || d["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("Conflicting build tool manifests"))
        })
        .unwrap_or_else(|| panic!("expected build-tool-conflict diagnostic in {diags:?}"))
        .clone();

    let actions = client
        .code_action_uri(
            &main_uri,
            build_diag["range"].clone(),
            vec![build_diag.clone()],
            None,
        )
        .as_array()
        .unwrap()
        .clone();

    let maven_action = actions
        .iter()
        .find(|a| {
            let changes = parse_workspace_edit_changes(a);
            changes.get(&toml_uri).is_some_and(|edits| {
                let text = apply_lsp_edits(fs::read_to_string(&toml_path).unwrap(), edits);
                text.contains("build = \"maven\"") && text.contains("release = 21")
            })
        })
        .unwrap_or_else(|| panic!("expected maven disambiguation action in {actions:?}"));
    assert_eq!(maven_action["kind"], json!("quickfix"));

    let gradle_action = actions
        .iter()
        .find(|a| {
            let changes = parse_workspace_edit_changes(a);
            changes.get(&toml_uri).is_some_and(|edits| {
                let text = apply_lsp_edits(fs::read_to_string(&toml_path).unwrap(), edits);
                text.contains("build = \"gradle\"") && text.contains("release = 21")
            })
        })
        .unwrap_or_else(|| panic!("expected gradle disambiguation action in {actions:?}"));
    assert_eq!(gradle_action["kind"], json!("quickfix"));

    // Filtering by `only: ["refactor"]` yields no quickfixes.
    let filtered = client
        .code_action_uri(
            &main_uri,
            build_diag["range"].clone(),
            vec![build_diag],
            Some(vec!["refactor"]),
        )
        .as_array()
        .unwrap()
        .clone();
    assert!(filtered.is_empty(), "expected empty when filtering out quickfix: {filtered:?}");

    shutdown(client, handle);
}
