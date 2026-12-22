use std::{collections::BTreeMap, fmt};

use hir::{DefDatabase, FileId, MemberKind, SearchTarget, SmolStr};
use syntax::{
    LanguageLevel, Release, TextRange, TextSize,
    ext::{is_type_node, name_child},
    syntax_kind::SyntaxKind,
};

use crate::TextEdit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRenameResult {
    pub range: TextRange,
    pub placeholder: SmolStr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameError {
    pub message: String,
}

impl RenameError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for RenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RenameError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRename {
    pub file_id: FileId,
    pub old_type_name: SmolStr,
    pub new_type_name: SmolStr,
}

/// Workspace text edits and optional top-level `.java` file rename produced by [`rename`].
/// Each `Vec<TextEdit>` in `edits` is sorted deterministically in reverse offset order
/// (descending `range.start()`, then `range.end()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceChange {
    pub edits: BTreeMap<FileId, Vec<TextEdit>>,
    pub file_rename: Option<FileRename>,
}

pub fn prepare_rename(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
) -> Result<PrepareRenameResult, RenameError> {
    let root = db.syntax_tree(file_id);
    let offset_size = TextSize::from(offset);
    if offset_size > root.text_range().end() {
        return Err(RenameError::new("no symbol at cursor"));
    }
    let Some(token) = root.token_at_offset(offset_size).right_biased() else {
        return Err(RenameError::new("no symbol at cursor"));
    };
    if token.kind() != SyntaxKind::IDENT {
        return Err(RenameError::new("cannot rename non-identifier token"));
    }

    let Some(target) = hir::search_target_at_offset(db, file_id, offset) else {
        return Err(RenameError::new("no renamable symbol at cursor"));
    };
    let Some(resolved) = hir::resolve_at_offset(db, file_id, offset) else {
        return Err(RenameError::new("no renamable symbol at cursor"));
    };

    if matches!(target, SearchTarget::Package { .. }) {
        return Err(RenameError::new("renaming packages is not supported"));
    }
    if resolved.file_id.is_none() {
        return Err(RenameError::new(format!(
            "cannot rename binary/JDK symbol `{}`",
            resolved.name
        )));
    }
    if let SearchTarget::Member {
        owner_fqn,
        kind: MemberKind::Method,
        name,
        params_sig,
        override_root_binary,
        ..
    } = &target
        && (*override_root_binary
            || hir::method_override_root_is_binary(
                db,
                owner_fqn,
                name,
                params_sig.as_deref(),
            ))
    {
        return Err(RenameError::new(format!(
            "cannot rename method `{name}` because it overrides a binary/JDK supertype method"
        )));
    }

    if token.text() != target_ident_name(&target) {
        return Err(RenameError::new("cannot rename contextual keyword"));
    }

    Ok(PrepareRenameResult {
        range: token.text_range(),
        placeholder: SmolStr::new(token.text()),
    })
}

pub fn rename(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
    new_name: &str,
) -> Result<WorkspaceChange, RenameError> {
    let prep = prepare_rename(db, file_id, offset)?;
    let target = hir::search_target_at_offset(db, file_id, offset)
        .ok_or_else(|| RenameError::new("no renamable symbol at cursor"))?;

    let (effective_target, search_file_id, search_offset) =
        normalize_constructor_target(db, file_id, offset, target);

    let is_type = matches!(
        effective_target,
        SearchTarget::Type { .. } | SearchTarget::TypeParam { .. }
    );
    let level = db.file_language_level(file_id);
    validate_new_name(new_name, is_type, level)?;

    if new_name == prep.placeholder.as_str() {
        return Ok(WorkspaceChange {
            edits: BTreeMap::new(),
            file_rename: None,
        });
    }

    if let Some(reason) = hir::check_rename_collision(db, &effective_target, new_name) {
        return Err(RenameError::new(reason));
    }

    let mut locations: Vec<(FileId, TextRange)> =
        hir::find_references(db, search_file_id, search_offset, true)
            .into_iter()
            .map(|m| (m.file_id, m.range))
            .collect();

    let file_rename = if let SearchTarget::Type { fqn, simple_name } = &effective_target {
        locations.extend(hir::type_constructor_focus_ranges(db, fqn));
        let decl_file_id = db
            .workspace_index()
            .get_type(fqn)
            .map(|(fid, _)| fid)
            .unwrap_or(search_file_id);
        hir::is_top_level_public_type(db, decl_file_id, fqn).then(|| FileRename {
            file_id: decl_file_id,
            old_type_name: simple_name.clone(),
            new_type_name: SmolStr::new(new_name),
        })
    } else {
        None
    };

    locations.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.start().cmp(&a.1.start()))
            .then_with(|| b.1.end().cmp(&a.1.end()))
    });
    locations.dedup();

    let mut edits: BTreeMap<FileId, Vec<TextEdit>> = BTreeMap::new();
    for (fid, range) in locations {
        edits.entry(fid).or_default().push(TextEdit {
            range,
            new_text: new_name.to_string(),
        });
    }

    Ok(WorkspaceChange { edits, file_rename })
}

fn normalize_constructor_target(
    db: &dyn DefDatabase,
    file_id: FileId,
    offset: u32,
    target: SearchTarget,
) -> (SearchTarget, FileId, u32) {
    let SearchTarget::Member {
        owner_fqn,
        kind: MemberKind::Constructor,
        name,
        ..
    } = target
    else {
        return (target, file_id, offset);
    };

    if let Some((type_fid, tid)) = db.workspace_index().get_type(&owner_fqn) {
        let tree = db.file_item_tree(type_fid);
        let focus = db
            .ast_id_map(type_fid)
            .range(tree.types[tid].ast_id)
            .selection_range;
        return (
            SearchTarget::Type {
                fqn: owner_fqn,
                simple_name: name,
            },
            type_fid,
            u32::from(focus.start()),
        );
    }

    let root = db.syntax_tree(file_id);
    if let Some(tok) = root.token_at_offset(TextSize::from(offset)).right_biased()
        && let Some(type_node) = tok
            .parent_ancestors()
            .find(|n| is_type_node(n.kind()))
        && let Some(name_node) = name_child(&type_node)
    {
        return (
            SearchTarget::Type {
                fqn: owner_fqn,
                simple_name: name,
            },
            file_id,
            u32::from(name_node.text_range().start()),
        );
    }

    (
        SearchTarget::Type {
            fqn: owner_fqn,
            simple_name: name,
        },
        file_id,
        offset,
    )
}

fn target_ident_name(target: &SearchTarget) -> &str {
    match target {
        SearchTarget::Local { name, .. } | SearchTarget::TypeParam { name, .. } => name.as_str(),
        SearchTarget::Type { simple_name, .. } => simple_name.as_str(),
        SearchTarget::Member { name, .. } => name.as_str(),
        SearchTarget::Package { fqn } => fqn.rsplit('.').next().unwrap_or(fqn),
    }
}

fn validate_new_name(
    new_name: &str,
    is_type: bool,
    level: LanguageLevel,
) -> Result<(), RenameError> {
    if !is_valid_java_identifier(new_name) {
        return Err(RenameError::new(format!(
            "`{new_name}` is not a valid Java identifier"
        )));
    }
    if new_name == "_" {
        if level.release >= Release::JAVA_9 {
            return Err(RenameError::new(
                "`_` is a keyword in Java 9+ and cannot be used as an identifier",
            ));
        }
        return Ok(());
    }
    if SyntaxKind::from_keyword(new_name).is_some() {
        return Err(RenameError::new(format!(
            "`{new_name}` is a Java keyword or literal and cannot be used as an identifier"
        )));
    }
    if is_type && matches!(new_name, "var" | "yield" | "record" | "sealed" | "permits") {
        return Err(RenameError::new(format!(
            "`{new_name}` is a restricted contextual keyword and cannot be used as a type name"
        )));
    }
    Ok(())
}

/// Validates a Java identifier per JLS §3.8 (`IdentifierChars` start/part).
pub fn is_valid_java_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_java_ident_start(first) && chars.all(is_java_ident_part)
}

fn is_java_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_java_ident_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use hir::{
        BinaryMemberSymbol, BinaryOrigin, BinaryTypeSymbol, ClasspathIndex, LanguageLevel,
        MemberKind, NullnessScope, Release, RootDatabase, SmolStr, TypeIdentity, TypeKind,
        test_fixture::{cursor, db_with, db_with_files, slice},
    };

    use super::*;
    use crate::AnalysisHost;

    fn jdk_classpath() -> ClasspathIndex {
        let mut cp = ClasspathIndex::default();
        let jdk = BinaryOrigin::Jdk {
            module_name: Some(SmolStr::new("java.base")),
        };
        cp.insert_type(BinaryTypeSymbol {
            origin: jdk.clone(),
            name: SmolStr::new("Object"),
            qualified_name: "java.lang.Object".to_string(),
            internal_name: "java/lang/Object".to_string(),
            package: "java.lang".to_string(),
            enclosing_type: None,
            kind: TypeKind::Class,
            identity: TypeIdentity::Identity,
            is_public: true,
            is_static: false,
            is_abstract: false,
            is_final: false,
            is_deprecated: false,
            nullness_scope: NullnessScope::Inherited,
            type_params: Vec::new(),
            type_param_bounds: BTreeMap::new(),
            super_class: None,
            super_class_generic: None,
            interfaces: Vec::new(),
            interfaces_generic: Vec::new(),
            permitted_subclasses: Vec::new(),
            members: vec![BinaryMemberSymbol {
                owner_type: "java.lang.Object".to_string(),
                name: SmolStr::new("toString"),
                kind: MemberKind::Method,
                is_public: true,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: NullnessScope::Inherited,
                decl_nullability: None,
                type_params: Vec::new(),
                type_param_bounds: BTreeMap::new(),
                type_ref: Some("java.lang.String".to_string()),
                params: Vec::new(),
                is_varargs: false,
            }],
            nested_types: Vec::new(),
        });
        cp.insert_type(BinaryTypeSymbol {
            origin: jdk,
            name: SmolStr::new("String"),
            qualified_name: "java.lang.String".to_string(),
            internal_name: "java/lang/String".to_string(),
            package: "java.lang".to_string(),
            enclosing_type: None,
            kind: TypeKind::Class,
            identity: TypeIdentity::Identity,
            is_public: true,
            is_static: false,
            is_abstract: false,
            is_final: true,
            is_deprecated: false,
            nullness_scope: NullnessScope::Inherited,
            type_params: Vec::new(),
            type_param_bounds: BTreeMap::new(),
            super_class: Some("java.lang.Object".to_string()),
            super_class_generic: None,
            interfaces: Vec::new(),
            interfaces_generic: Vec::new(),
            permitted_subclasses: Vec::new(),
            members: Vec::new(),
            nested_types: Vec::new(),
        });
        cp
    }

    fn apply_edits(src: &str, edits: &[TextEdit]) -> String {
        let mut out = src.to_string();
        for edit in edits {
            let start = usize::from(edit.range.start());
            let end = usize::from(edit.range.end());
            out.replace_range(start..end, &edit.new_text);
        }
        out
    }

    #[test]
    fn prepare_rename_accepts_workspace_and_rejects_invalid_targets() {
        let src = "\
package com.example;
public class MyBox {
    String label;
    @Override
    public String toString() { return label; }
}
";
        let mut db = db_with_files(&[(1, src)]);
        db.set_classpath_index(Arc::new(jdk_classpath()));
        let fid = FileId(1);

        // Workspace class
        let prep = prepare_rename(&db, fid, cursor(src, "public class ")).unwrap();
        assert_eq!(prep.placeholder, "MyBox");
        assert_eq!(slice(src, prep.range), "MyBox");

        // Workspace field
        let field_prep = prepare_rename(&db, fid, cursor(src, "String ")).unwrap();
        assert_eq!(field_prep.placeholder, "label");

        // Keyword rejected
        assert!(prepare_rename(&db, fid, 1).is_err());

        // Package rejected
        assert!(prepare_rename(&db, fid, cursor(src, "package com.")).is_err());

        // Binary JDK type (`String`) rejected
        assert!(prepare_rename(&db, fid, cursor(src, "    ")).is_err());

        // Override of binary JDK `Object.toString()` rejected
        let err = prepare_rename(&db, fid, cursor(src, "public String ")).unwrap_err();
        assert!(
            err.message.to_lowercase().contains("binary")
                || err.message.to_lowercase().contains("jdk")
                || err.message.to_lowercase().contains("override"),
            "unexpected error: {}",
            err.message
        );
    }

    #[test]
    fn rename_type_syncs_constructors_across_files_and_sets_file_rename() {
        let widget = "\
package com.example;
public class Widget {
    public Widget() {}
    public Widget(int x) {}
}
";
        let app = "\
package com.app;
import com.example.Widget;
class App {
    Widget make() {
        return new Widget(1);
    }
}
";
        let db = db_with_files(&[(1, widget), (2, app)]);
        let change = rename(&db, FileId(1), cursor(widget, "public class "), "Gadget").unwrap();

        assert_eq!(
            change.file_rename,
            Some(FileRename {
                file_id: FileId(1),
                old_type_name: SmolStr::new("Widget"),
                new_type_name: SmolStr::new("Gadget"),
            })
        );

        let f1_edits = &change.edits[&FileId(1)];
        assert!(f1_edits.windows(2).all(|w| w[0].range.start() > w[1].range.start()));
        assert_eq!(
            apply_edits(widget, f1_edits),
            "\
package com.example;
public class Gadget {
    public Gadget() {}
    public Gadget(int x) {}
}
"
        );

        let f2_edits = &change.edits[&FileId(2)];
        assert_eq!(
            apply_edits(app, f2_edits),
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

        // Renaming from a usage in App.java also identifies FileId(1) for FileRename
        let change_from_app = rename(&db, FileId(2), cursor(app, "return new "), "Gadget").unwrap();
        assert_eq!(change_from_app, change);

        // Renaming from a constructor declaration redirects cleanly to owning Type
        let change_from_ctor =
            rename(&db, FileId(1), cursor(widget, "    public "), "Gadget").unwrap();
        assert_eq!(change_from_ctor, change);
    }

    #[test]
    fn rename_rejects_invalid_identifiers_keywords_and_collisions() {
        let src = "\
package com.example;
class Foo {
    int alpha;
    int beta;
    void run(int param) {
        int local = 1;
    }
}
class Existing {}
";
        let (db, fid) = db_with(src);

        // Non-public type rename does not emit file_rename
        let ok_change = rename(&db, fid, cursor(src, "class "), "Bar").unwrap();
        assert_eq!(ok_change.file_rename, None);

        // Invalid identifiers
        assert!(rename(&db, fid, cursor(src, "int "), "").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "1bad").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "bad-name").is_err());

        // Keywords and literals
        assert!(rename(&db, fid, cursor(src, "int "), "class").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "true").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "null").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "_").is_err());

        // Contextual keywords disallowed for Type, allowed for local/field
        for kw in ["var", "yield", "record", "sealed", "permits"] {
            assert!(
                rename(&db, fid, cursor(src, "class "), kw).is_err(),
                "type rename to `{kw}` should fail"
            );
            assert!(
                rename(&db, fid, cursor(src, "int "), kw).is_ok(),
                "field rename to `{kw}` should succeed"
            );
        }

        // Collisions
        assert!(rename(&db, fid, cursor(src, "class "), "Existing").is_err());
        assert!(rename(&db, fid, cursor(src, "int "), "beta").is_err());
        let local_off = src.find("local = 1").unwrap() as u32;
        assert!(rename(&db, fid, local_off, "param").is_err());
    }

    #[test]
    fn rename_allows_underscore_in_java_8_only() {
        let src = "class C { void m() { int a = 1; } }";
        let mut db = RootDatabase::default();
        let fid = FileId(1);
        db.set_file_text(fid, Arc::new(src.to_string()));
        db.set_file_language_level(fid, LanguageLevel::new(Release::JAVA_8, false));
        db.set_workspace_files(Arc::new(vec![fid]));

        let off = src.find("a = 1").unwrap() as u32;
        assert!(rename(&db, fid, off, "_").is_ok());

        db.set_file_language_level(fid, LanguageLevel::new(Release::JAVA_9, false));
        assert!(rename(&db, fid, off, "_").is_err());
    }

    #[test]
    fn analysis_wrappers_expose_references_highlights_symbols_and_rename() {
        let src = "\
package demo;
public class Item {
    int count;
    void bump() {
        count = count + 1;
    }
}
";
        let mut host = AnalysisHost::new();
        let fid = FileId(1);
        host.set_file_text(fid, Arc::new(src.to_string()));
        host.set_workspace_files(Arc::new(vec![fid]));
        let analysis = host.analysis();

        let refs = analysis
            .find_references(fid, cursor(src, "int "), true)
            .unwrap();
        assert_eq!(refs.len(), 3);

        let highlights = analysis
            .document_highlights(fid, cursor(src, "int "))
            .unwrap();
        assert_eq!(highlights.len(), 3);
        assert_eq!(
            highlights.iter().map(|h| h.kind).collect::<Vec<_>>(),
            vec![
                crate::HighlightKind::Write,
                crate::HighlightKind::Write,
                crate::HighlightKind::Read,
            ]
        );

        let syms = analysis.workspace_symbols("Item", 10).unwrap();
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].name, "Item");

        let prep = analysis
            .prepare_rename(fid, cursor(src, "int "))
            .unwrap()
            .unwrap();
        assert_eq!(prep.placeholder, "count");

        let change = analysis
            .rename(fid, cursor(src, "int "), "total")
            .unwrap()
            .unwrap();
        assert_eq!(
            apply_edits(src, &change.edits[&fid]),
            "\
package demo;
public class Item {
    int total;
    void bump() {
        total = total + 1;
    }
}
"
        );
    }
}
