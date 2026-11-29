#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests"
)]

mod common;

use std::{fs, io::Write as _, path::Path};

use common::{TempWorkspace, shutdown, start_server, start_server_with_init};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

fn find_item<'a>(resp: &'a Value, label: &str) -> &'a Value {
    resp["items"]
        .as_array()
        .expect("completion items array")
        .iter()
        .find(|item| item["label"] == json!(label))
        .unwrap_or_else(|| panic!("expected completion item `{label}` in {resp}"))
}

fn full_completion_caps(root_uri: Option<&str>) -> Value {
    let mut params = json!({
        "capabilities": {
            "textDocument": {
                "completion": {
                    "completionItem": {
                        "snippetSupport": true,
                        "labelDetailsSupport": true
                    }
                }
            }
        }
    });
    if let Some(uri) = root_uri {
        params["rootUri"] = json!(uri);
        params["workspaceFolders"] = json!([{ "uri": uri, "name": "workspace" }]);
    }
    params
}

fn build_class_bytes(
    internal_name: &str,
    methods: &[(&str, &str, u16)],
    fields: &[(&str, &str, u16)],
) -> Vec<u8> {
    struct Cp(Vec<Vec<u8>>);
    impl Cp {
        fn push(&mut self, bytes: Vec<u8>) -> u16 {
            self.0.push(bytes);
            u16::try_from(self.0.len()).unwrap()
        }
        fn utf8(&mut self, s: &str) -> u16 {
            let mut b = vec![1];
            b.extend_from_slice(&u16::try_from(s.len()).unwrap().to_be_bytes());
            b.extend_from_slice(s.as_bytes());
            self.push(b)
        }
        fn class(&mut self, s: &str) -> u16 {
            let idx = self.utf8(s);
            let mut b = vec![7];
            b.extend_from_slice(&idx.to_be_bytes());
            self.push(b)
        }
    }

    let mut cp = Cp(Vec::new());
    let this_cls = cp.class(internal_name);
    let super_cls = cp.class("java/lang/Object");

    let enc_fields: Vec<(u16, u16, u16)> = fields
        .iter()
        .map(|&(n, d, f)| (f, cp.utf8(n), cp.utf8(d)))
        .collect();
    let enc_methods: Vec<(u16, u16, u16)> = methods
        .iter()
        .map(|&(n, d, f)| (f, cp.utf8(n), cp.utf8(d)))
        .collect();

    let mut out = Vec::new();
    out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&61u16.to_be_bytes());
    out.extend_from_slice(&u16::try_from(cp.0.len() + 1).unwrap().to_be_bytes());
    for entry in cp.0 {
        out.extend_from_slice(&entry);
    }
    out.extend_from_slice(&0x0001u16.to_be_bytes()); // ACC_PUBLIC
    out.extend_from_slice(&this_cls.to_be_bytes());
    out.extend_from_slice(&super_cls.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
    out.extend_from_slice(&u16::try_from(enc_fields.len()).unwrap().to_be_bytes());
    for (f, n, d) in enc_fields {
        out.extend_from_slice(&f.to_be_bytes());
        out.extend_from_slice(&n.to_be_bytes());
        out.extend_from_slice(&d.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&u16::try_from(enc_methods.len()).unwrap().to_be_bytes());
    for (f, n, d) in enc_methods {
        out.extend_from_slice(&f.to_be_bytes());
        out.extend_from_slice(&n.to_be_bytes());
        out.extend_from_slice(&d.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

fn write_jar(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    for &(name, bytes) in entries {
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn completion_respects_default_vs_full_client_capabilities() {
    let source = "\
package com.app;
class User {
    public String getName() { return \"a\"; }
    public String format(String prefix) { return prefix; }
}
class Main {
    void demo(User user) {
        user.
    }
}
";

    // 1. Default capabilities (`snippetSupport: false`, `labelDetailsSupport: false`)
    let (mut client, handle) = start_server();
    client.open(source);
    let default_resp = client.completion(7, 13);

    let get_name = find_item(&default_resp, "getName");
    assert_eq!(get_name["insertTextFormat"], json!(1));
    assert_eq!(get_name["textEdit"]["newText"], json!("getName()"));
    assert_eq!(get_name["labelDetails"], Value::Null);
    assert_eq!(get_name["detail"], json!("() -> String"));

    let format = find_item(&default_resp, "format");
    assert_eq!(format["insertTextFormat"], json!(1));
    assert_eq!(format["textEdit"]["newText"], json!("format"));
    assert_eq!(format["labelDetails"], Value::Null);
    assert_eq!(format["detail"], json!("(String prefix) -> String"));

    // Comment / literal returns null
    let source_comment = "class Main {\n    // user.\n    String s = \"user.\";\n}\n";
    client.change(2, source_comment);
    assert_eq!(client.completion(1, 12), Value::Null);
    assert_eq!(client.completion(2, 18), Value::Null);

    shutdown(client, handle);

    // 2. Full capabilities (`snippetSupport: true`, `labelDetailsSupport: true`)
    let (mut client, handle) = start_server_with_init(full_completion_caps(None));
    client.open(source);
    let full_resp = client.completion(7, 13);

    let get_name = find_item(&full_resp, "getName");
    assert_eq!(get_name["insertTextFormat"], json!(2));
    assert_eq!(get_name["textEdit"]["newText"], json!("getName()$0"));
    assert_eq!(get_name["labelDetails"]["detail"], json!("()"));
    assert_eq!(get_name["labelDetails"]["description"], json!("String"));
    assert_eq!(get_name["detail"], json!("() -> String"));

    let format = find_item(&full_resp, "format");
    assert_eq!(format["insertTextFormat"], json!(2));
    assert_eq!(format["textEdit"]["newText"], json!("format($1)$0"));
    assert_eq!(
        format["labelDetails"]["detail"],
        json!("(String prefix)")
    );
    assert_eq!(format["labelDetails"]["description"], json!("String"));
    assert_eq!(format["detail"], json!("(String prefix) -> String"));

    // Existing trailing `(` suppresses parentheses even with snippetSupport: true
    let existing_call = "\
package com.app;
class User {
    public String getName() { return \"a\"; }
}
class Main {
    void demo(User user) {
        user.getN()
    }
}
";
    client.change(2, existing_call);
    let paren_resp = client.completion(6, 17);
    let get_name_paren = find_item(&paren_resp, "getName");
    assert_eq!(get_name_paren["textEdit"]["newText"], json!("getName"));
    assert_eq!(get_name_paren["insertTextFormat"], json!(1));

    shutdown(client, handle);
}

#[test]
fn completion_handles_utf16_surrogate_pair_offsets() {
    let (mut client, handle) = start_server();
    let line = "        String s = \"😀\"; user.";
    let source = format!(
        "class User {{\n    public String getName() {{ return \"a\"; }}\n}}\nclass Main {{\n    void demo(User user) {{\n{line}\n    }}\n}}\n"
    );
    client.open(&source);

    // `😀` is 4 UTF-8 bytes but 2 UTF-16 code units.
    let utf16_col = u32::try_from(line.encode_utf16().count()).unwrap();
    let resp = client.completion(5, utf16_col);
    let get_name = find_item(&resp, "getName");
    assert_eq!(get_name["textEdit"]["newText"], json!("getName()"));
    assert_eq!(
        get_name["textEdit"]["range"],
        json!({
            "start": { "line": 5, "character": utf16_col },
            "end": { "line": 5, "character": utf16_col }
        })
    );

    shutdown(client, handle);
}

#[test]
fn completion_auto_import_emits_additional_text_edits() {
    let ws = TempWorkspace::new();
    ws.write(
        "src/com/example/Widget.java",
        "package com.example;\npublic class Widget {\n    public void ping() {}\n}\n",
    );
    let app_text = "\
package com.app;

public class App {
    void demo() {
        Wid
    }
}
";
    let app_uri = ws.write_uri("src/com/app/App.java", app_text);

    let (mut client, handle) = start_server_with_init(full_completion_caps(Some(&ws.root_uri())));
    client.open_uri(&app_uri, app_text);

    let resp = client.completion_uri(&app_uri, 4, 11);
    let widget = find_item(&resp, "Widget");
    assert_eq!(widget["textEdit"]["newText"], json!("Widget"));
    assert_eq!(
        widget["textEdit"]["range"],
        json!({
            "start": { "line": 4, "character": 8 },
            "end": { "line": 4, "character": 11 }
        })
    );
    let additional = widget["additionalTextEdits"]
        .as_array()
        .expect("additionalTextEdits");
    assert_eq!(additional.len(), 1);
    assert!(
        additional[0]["newText"]
            .as_str()
            .unwrap()
            .contains("import com.example.Widget;")
    );

    shutdown(client, handle);
}

#[test]
fn completion_override_stub_in_anonymous_class() {
    let ws = TempWorkspace::new();
    ws.write(
        "src/com/app/Handler.java",
        "\
package com.app;
public interface Handler<T> {
    T handle(String input);
    int priority();
}
",
    );
    let service_text = "\
package com.app;
public class Service {
    public Handler<String> make() {
        return new Handler<String>() {
            @Override
            public String handle(String input) { return input; }
            @Override
            pri {
                return 0;
            }
        };
    }
}
";
    let service_uri = ws.write_uri("src/com/app/Service.java", service_text);

    let (mut client, handle) = start_server_with_init(full_completion_caps(Some(&ws.root_uri())));
    client.open_uri(&service_uri, service_text);

    // Line 7: `            pri {` -> cursor right after `pri` (col 15)
    let resp = client.completion_uri(&service_uri, 7, 15);
    let items = resp["items"].as_array().expect("items");
    assert!(!items.is_empty());
    assert_eq!(items[0]["label"], json!("priority"));
    assert_eq!(items[0]["kind"], json!(2)); // CompletionItemKind::METHOD
    let new_text = items[0]["textEdit"]["newText"].as_str().unwrap();
    assert!(new_text.contains("public int priority()"), "{new_text}");
    assert!(!new_text.contains("@Override"), "{new_text}");
    assert!(!new_text.contains('{'), "{new_text}");
    assert_eq!(
        items[0]["textEdit"]["range"],
        json!({
            "start": { "line": 7, "character": 12 },
            "end": { "line": 7, "character": 15 }
        })
    );

    shutdown(client, handle);
}

#[test]
fn completion_resolve_attaches_workspace_and_binary_javadoc() {
    let ws = TempWorkspace::new();

    // Binary JAR 1: companion -sources.jar
    let widget_cls = build_class_bytes(
        "com/example/ext/Widget",
        &[("render", "()I", 0x0001)],
        &[],
    );
    write_jar(
        &ws.path().join("libs/widget.jar"),
        &[("com/example/ext/Widget.class", &widget_cls)],
    );
    write_jar(
        &ws.path().join("libs/widget-sources.jar"),
        &[(
            "com/example/ext/Widget.java",
            b"package com.example.ext;\n/** A UI widget. */\npublic class Widget {\n    /** Renders the widget cleanly. */\n    public int render() { return 42; }\n}\n",
        )],
    );

    // Binary JAR 2: companion -javadoc.jar
    let gadget_cls = build_class_bytes(
        "com/example/ext/Gadget",
        &[("spin", "()V", 0x0001)],
        &[],
    );
    write_jar(
        &ws.path().join("libs/gadget.jar"),
        &[("com/example/ext/Gadget.class", &gadget_cls)],
    );
    write_jar(
        &ws.path().join("libs/gadget-javadoc.jar"),
        &[(
            "com/example/ext/Gadget.html",
            br#"<html><body>
<section class="class-description" id="class-description">
<div class="block">A mechanical gadget.</div>
</section>
<section class="detail" id="spin()">
<h3>spin</h3>
<div class="block">Spins the gadget quickly.</div>
</section>
</body></html>"#,
        )],
    );

    ws.write(
        ".java-analyzer.toml",
        r#"release = 21
[modules."."]
dependencies = { include = ["libs/widget.jar", "libs/gadget.jar"] }
"#,
    );

    // Workspace class with Javadoc
    ws.write(
        "src/com/app/Helper.java",
        "\
package com.app;
/** Workspace helper class. */
public class Helper {
    /** Helper greeting doc. */
    public String greet() { return \"hi\"; }
}
",
    );

    let app_text = "\
package com.app;
import com.example.ext.Widget;
import com.example.ext.Gadget;
public class App {
    void demoH(Helper h) {
        h.
    }
    void demoW(Widget w) {
        w.
    }
    void demoG(Gadget g) {
        g.
    }
}
";
    let app_uri = ws.write_uri("src/com/app/App.java", app_text);

    let (mut client, handle) = start_server_with_init(full_completion_caps(Some(&ws.root_uri())));
    client.open_uri(&app_uri, app_text);

    // 1. Workspace method Javadoc via completionItem/resolve
    let ws_resp = client.completion_uri(&app_uri, 5, 10);
    let greet_item = find_item(&ws_resp, "greet").clone();
    assert_eq!(greet_item["documentation"], Value::Null);
    assert_ne!(greet_item["data"], Value::Null);

    let greet_resolved = client.resolve_completion(greet_item);
    assert_eq!(greet_resolved["documentation"]["kind"], json!("markdown"));
    assert!(
        greet_resolved["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("Helper greeting doc."),
        "resolved: {greet_resolved}"
    );

    // 2. Binary JAR (-sources.jar) Javadoc via completionItem/resolve
    let widget_resp = client.completion_uri(&app_uri, 8, 10);
    let render_item = find_item(&widget_resp, "render").clone();
    assert_eq!(render_item["documentation"], Value::Null);
    assert_ne!(render_item["data"], Value::Null);

    let render_resolved = client.resolve_completion(render_item);
    assert_eq!(render_resolved["documentation"]["kind"], json!("markdown"));
    assert!(
        render_resolved["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("Renders the widget cleanly."),
        "resolved: {render_resolved}"
    );

    // 3. Binary JAR (-javadoc.jar) HTML Javadoc via completionItem/resolve
    let gadget_resp = client.completion_uri(&app_uri, 11, 10);
    let spin_item = find_item(&gadget_resp, "spin").clone();
    assert_eq!(spin_item["documentation"], Value::Null);
    assert_ne!(spin_item["data"], Value::Null);

    let spin_resolved = client.resolve_completion(spin_item);
    assert_eq!(spin_resolved["documentation"]["kind"], json!("markdown"));
    assert!(
        spin_resolved["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("Spins the gadget quickly."),
        "resolved: {spin_resolved}"
    );

    // 4. Resolving item without data or with invalid data returns it unchanged without error
    let no_data = json!({ "label": "localVar" });
    assert_eq!(client.resolve_completion(no_data.clone()), no_data);
    let bad_data = json!({ "label": "weird", "data": { "unknown": 123 } });
    assert_eq!(client.resolve_completion(bad_data.clone()), bad_data);

    shutdown(client, handle);
}
