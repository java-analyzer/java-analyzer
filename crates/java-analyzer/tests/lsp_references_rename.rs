mod common;

use std::{collections::HashMap, fs, thread};

use common::{TempWorkspace, URI, shutdown, start_server, start_server_with_init, start_server_with_root};
use java_analyzer::convert::{path_to_uri, position_to_offset};
use lsp_server::{Connection, Message, Notification, Request, RequestId};
use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, ResourceOp, TextEdit, WorkspaceEdit,
};
use serde_json::{Value, json};

fn lsp_range(start_line: u32, start_char: u32, end_line: u32, end_char: u32) -> Value {
    json!({
        "start": { "line": start_line, "character": start_char },
        "end": { "line": end_line, "character": end_char }
    })
}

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

#[test]
fn initialize_advertises_references_highlights_symbols_and_rename_capabilities() {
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

    let caps = &init_result["capabilities"];
    assert_eq!(caps["referencesProvider"], json!(true), "{caps:?}");
    assert_eq!(caps["documentHighlightProvider"], json!(true), "{caps:?}");
    assert_eq!(caps["workspaceSymbolProvider"], json!(true), "{caps:?}");
    assert_eq!(
        caps["renameProvider"]["prepareProvider"],
        json!(true),
        "{caps:?}"
    );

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
fn references_cross_file_include_declaration_and_override_chain() {
    let ws = TempWorkspace::new();
    let greeter_text = "\
package com.example;
public interface Greeter {
    String greet(String name);
}
";
    let greeter_uri = ws.write_uri("src/com/example/Greeter.java", greeter_text);
    let fancy_text = "\
package com.example;
public class FancyGreeter implements Greeter {
    @Override
    public String greet(String name) {
        return \"Hi \" + name;
    }
}
";
    let fancy_uri = ws.write_uri("src/com/example/FancyGreeter.java", fancy_text);
    let app_text = "\
package com.app;
import com.example.Greeter;
import com.example.FancyGreeter;
class App {
    void run(Greeter g, FancyGreeter fg) {
        g.greet(\"a\");
        fg.greet(\"b\");
    }
}
";
    let app_uri = ws.write_uri("src/com/app/App.java", app_text);

    let (mut client, handle) = start_server_with_root(&ws.root_uri());
    client.open_uri(&app_uri, app_text);

    // Cursor on `greet` in `Greeter.java` (line 2, col 11) with includeDeclaration = true
    let with_decl = client.references_uri(&greeter_uri, 2, 11, true);
    let with_decl_arr = with_decl.as_array().expect("references array");
    assert_eq!(with_decl_arr.len(), 4, "{with_decl_arr:?}");
    let uris_with: Vec<&str> = with_decl_arr
        .iter()
        .map(|l| l["uri"].as_str().unwrap())
        .collect();
    assert!(uris_with.contains(&greeter_uri.as_str()));
    assert!(uris_with.contains(&fancy_uri.as_str()));
    assert_eq!(
        uris_with.iter().filter(|&&u| u == app_uri.as_str()).count(),
        2
    );

    // With includeDeclaration = false -> only the two call sites in App.java
    let without_decl = client.references_uri(&greeter_uri, 2, 11, false);
    let without_decl_arr = without_decl.as_array().expect("references array");
    assert_eq!(without_decl_arr.len(), 2, "{without_decl_arr:?}");
    assert!(
        without_decl_arr
            .iter()
            .all(|l| l["uri"].as_str() == Some(app_uri.as_str()))
    );

    // Whitespace / unknown file returns null
    assert_eq!(client.references_uri(&app_uri, 0, 0, true), Value::Null);
    assert_eq!(
        client.references_uri("file:///tmp/NoSuchFile.java", 0, 0, true),
        Value::Null
    );

    shutdown(client, handle);
}

#[test]
fn document_highlight_classifies_read_and_write() {
    let (mut client, handle) = start_server();
    client.open(
        "\
class Counter {
    private int count;
    void step(int delta) {
        count = 1;
        this.count += delta;
        count++;
        int cur = count;
    }
}
",
    );

    // Cursor on `count` at line 1, col 16
    let result = client.document_highlight_uri(URI, 1, 16);
    let items = result.as_array().expect("highlight array");
    assert_eq!(items.len(), 5, "{items:?}");

    // DocumentHighlightKind: TEXT = 1, READ = 2, WRITE = 3
    let kinds: Vec<u64> = items
        .iter()
        .map(|h| h["kind"].as_u64().unwrap())
        .collect();
    assert_eq!(kinds, vec![3, 3, 3, 3, 2], "{items:?}");
    assert_eq!(items[0]["range"], lsp_range(1, 16, 1, 21));
    assert_eq!(items[4]["range"], lsp_range(6, 18, 6, 23));

    // Whitespace returns null
    assert_eq!(client.document_highlight_uri(URI, 0, 5), Value::Null);

    shutdown(client, handle);
}

#[test]
fn workspace_symbol_supports_camel_case_prefix_and_empty_query() {
    let ws = TempWorkspace::new();
    let hm_uri = ws.write_uri(
        "src/com/example/HashMap.java",
        "\
package com.example;
public class HashMap {
    int size;
    public HashMap() {}
    public void putAll() {}
}
",
    );
    let helper_uri = ws.write_uri(
        "src/com/example/Helper.java",
        "\
package com.example;
public class Helper {}
",
    );

    let (mut client, handle) = start_server_with_root(&ws.root_uri());

    // CamelCase query
    let camel = client.workspace_symbol("HM");
    let camel_arr = camel.as_array().expect("workspace symbols array");
    assert_eq!(camel_arr.len(), 2, "{camel_arr:?}");
    assert_eq!(camel_arr[0]["name"], json!("HashMap"));
    assert_eq!(camel_arr[0]["containerName"], json!("com.example"));
    assert_eq!(camel_arr[0]["location"]["uri"], json!(hm_uri));

    // Prefix query
    let prefix = client.workspace_symbol("Help");
    let prefix_arr = prefix.as_array().expect("workspace symbols array");
    assert_eq!(prefix_arr.len(), 1, "{prefix_arr:?}");
    assert_eq!(prefix_arr[0]["name"], json!("Helper"));
    assert_eq!(prefix_arr[0]["location"]["uri"], json!(helper_uri));

    // Empty query returns workspace types
    let empty = client.workspace_symbol("");
    let empty_arr = empty.as_array().expect("workspace symbols array");
    assert!(empty_arr.len() >= 2, "{empty_arr:?}");

    // Non-matching query returns empty array
    let none = client.workspace_symbol("ZzzNoSuchSymbol999");
    assert_eq!(none, json!([]));

    shutdown(client, handle);
}

#[test]
fn prepare_rename_and_rename_cross_file_changes_fallback() {
    let ws = TempWorkspace::new();
    let widget_text = "\
package com.example;
public class Widget {
    public Widget() {}
    public Widget(int x) {}
}
";
    let widget_uri = ws.write_uri("src/com/example/Widget.java", widget_text);
    let app_text = "\
package com.app;
import com.example.Widget;
class App {
    Widget make() {
        return new Widget(1);
    }
}
";
    let app_uri = ws.write_uri("src/com/app/App.java", app_text);

    // Default capabilities (no resourceOperations: ["rename"]) -> changes fallback
    let (mut client, handle) = start_server_with_root(&ws.root_uri());
    client.open_uri(&widget_uri, widget_text);

    let prep = client.prepare_rename_uri(&widget_uri, 1, 13);
    assert_eq!(
        prep,
        json!({
            "range": lsp_range(1, 13, 1, 19),
            "placeholder": "Widget"
        })
    );

    let edit_val = client.rename_uri(&widget_uri, 1, 13, "Gadget");
    let edit: WorkspaceEdit = serde_json::from_value(edit_val.clone()).unwrap();
    assert!(edit.document_changes.is_none(), "{edit_val}");
    let changes: HashMap<String, Vec<TextEdit>> = edit
        .changes
        .expect("changes fallback expected")
        .into_iter()
        .map(|(u, e)| (u.to_string(), e))
        .collect();

    assert_eq!(
        apply_lsp_edits(widget_text.to_string(), &changes[&widget_uri]),
        "\
package com.example;
public class Gadget {
    public Gadget() {}
    public Gadget(int x) {}
}
"
    );
    assert_eq!(
        apply_lsp_edits(app_text.to_string(), &changes[&app_uri]),
        "\
package com.app;
import com.example.Gadget;
class App {
    Gadget make() {
        return new Gadget(1);
    }
}
"
    );

    shutdown(client, handle);
}

#[test]
fn rename_top_level_public_type_emits_document_changes_with_rename_file_and_tracks_did_rename() {
    let ws = TempWorkspace::new();
    let widget_text = "\
package com.example;
public class Widget {
    public Widget() {}
}
";
    let widget_path = ws.write("src/com/example/Widget.java", widget_text);
    let widget_uri = path_to_uri(&widget_path).unwrap().to_string();
    let gadget_path = widget_path.with_file_name("Gadget.java");
    let gadget_uri = path_to_uri(&gadget_path).unwrap().to_string();

    let app_text = "\
package com.app;
import com.example.Widget;
class App {
    Widget make() {
        return new Widget();
    }
}
";
    let app_uri = ws.write_uri("src/com/app/App.java", app_text);

    let (mut client, handle) = start_server_with_init(json!({
        "rootUri": ws.root_uri(),
        "workspaceFolders": [{ "uri": ws.root_uri(), "name": "workspace" }],
        "capabilities": {
            "workspace": {
                "workspaceEdit": {
                    "documentChanges": true,
                    "resourceOperations": ["rename"]
                }
            }
        }
    }));

    // Open Widget.java and bump its version to 2; keep App.java closed.
    client.open_uri(&widget_uri, widget_text);
    client.change_uri(&widget_uri, 2, widget_text);

    let edit_val = client.rename_uri(&widget_uri, 1, 13, "Gadget");
    let edit: WorkspaceEdit = serde_json::from_value(edit_val.clone()).unwrap();
    assert!(edit.changes.is_none(), "{edit_val}");

    let DocumentChanges::Operations(ops) = edit
        .document_changes
        .expect("documentChanges expected when rename resourceOp is supported")
    else {
        panic!("expected DocumentChanges::Operations");
    };

    let mut seen_widget_edit = false;
    let mut seen_app_edit = false;
    let mut seen_rename_file = false;
    let mut updated_widget = widget_text.to_string();
    let mut updated_app = app_text.to_string();

    for op in ops {
        match op {
            DocumentChangeOperation::Edit(tde) => {
                let uri = tde.text_document.uri.to_string();
                let plain_edits: Vec<TextEdit> = tde
                    .edits
                    .into_iter()
                    .map(|e| match e {
                        OneOf::Left(te) => te,
                        OneOf::Right(ate) => ate.text_edit,
                    })
                    .collect();
                if uri == widget_uri {
                    assert_eq!(tde.text_document.version, Some(2));
                    updated_widget = apply_lsp_edits(updated_widget, &plain_edits);
                    seen_widget_edit = true;
                } else if uri == app_uri {
                    assert_eq!(tde.text_document.version, None);
                    updated_app = apply_lsp_edits(updated_app, &plain_edits);
                    seen_app_edit = true;
                } else {
                    panic!("unexpected uri in edit: {uri}");
                }
            }
            DocumentChangeOperation::Op(ResourceOp::Rename(rf)) => {
                assert_eq!(rf.old_uri.to_string(), widget_uri);
                assert_eq!(rf.new_uri.to_string(), gadget_uri);
                seen_rename_file = true;
            }
            other => panic!("unexpected document change op: {other:?}"),
        }
    }

    assert!(seen_widget_edit && seen_app_edit && seen_rename_file);
    assert_eq!(
        updated_widget,
        "\
package com.example;
public class Gadget {
    public Gadget() {}
}
"
    );
    assert_eq!(
        updated_app,
        "\
package com.app;
import com.example.Gadget;
class App {
    Gadget make() {
        return new Gadget();
    }
}
"
    );

    // Simulate client applying the edits + file rename and sending workspace/didRenameFiles.
    fs::rename(&widget_path, &gadget_path).unwrap();
    fs::write(&gadget_path, &updated_widget).unwrap();
    fs::write(ws.path().join("src/com/app/App.java"), &updated_app).unwrap();
    client.did_rename_files(&[(&widget_uri, &gadget_uri)]);
    client.change_uri(&gadget_uri, 3, &updated_widget);

    // Verify renamed file is tracked under Gadget.java and old URI is gone.
    let hover = client.hover_uri(&gadget_uri, 1, 13);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Gadget"),
        "{hover:?}"
    );
    assert_eq!(client.hover_uri(&widget_uri, 1, 13), Value::Null);

    shutdown(client, handle);
}

#[test]
fn prepare_rename_and_rename_reject_invalid_targets_and_names() {
    let (mut client, handle) = start_server();
    client.open(
        "\
class Main {
    int alpha;
    int beta;
    String s;
}
",
    );

    // Keyword in source -> prepareRename returns JSON-RPC error
    let kw_err = client.try_prepare_rename_uri(URI, 0, 1).unwrap_err();
    assert!(!kw_err.message.is_empty());

    // Invalid newName -> rename returns JSON-RPC error
    let bad_ident = client.try_rename_uri(URI, 1, 8, "123bad").unwrap_err();
    assert!(bad_ident.message.contains("identifier"), "{bad_ident:?}");

    // Java keyword as newName -> rename returns JSON-RPC error
    let kw_name = client.try_rename_uri(URI, 1, 8, "class").unwrap_err();
    assert!(kw_name.message.contains("keyword"), "{kw_name:?}");

    // Name collision -> rename returns JSON-RPC error
    let collision = client.try_rename_uri(URI, 1, 8, "beta").unwrap_err();
    assert!(!collision.message.is_empty());

    shutdown(client, handle);
}
