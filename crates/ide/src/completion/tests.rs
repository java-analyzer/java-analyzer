use std::sync::Arc;

use hir::{
    BinaryMemberSymbol, BinaryModuleInfo, BinaryOrigin, BinaryTypeSymbol, ClasspathIndex, FileId,
    LanguageLevel, MemberKind, NullnessScope, ParamSummary, RootDatabase, SmolStr, TypeIdentity,
    TypeKind, ast_id_from_u32, ast_id_to_u32,
    test_fixture::{cursor, db_with, db_with_files},
};

use super::*;
use crate::AnalysisHost;

fn bin_cls(
    fqn: &str,
    kind: TypeKind,
    type_params: &[&str],
    super_class: Option<&str>,
    interfaces: &[&str],
    members: Vec<BinaryMemberSymbol>,
    origin: BinaryOrigin,
) -> BinaryTypeSymbol {
    let (pkg, name) = match fqn.rsplit_once('.') {
        Some((p, n)) => (p.to_string(), SmolStr::new(n)),
        None => (String::new(), SmolStr::new(fqn)),
    };
    BinaryTypeSymbol {
        name,
        qualified_name: fqn.to_string(),
        internal_name: fqn.replace('.', "/"),
        package: pkg,
        enclosing_type: None,
        kind,
        identity: if matches!(kind, TypeKind::Interface | TypeKind::Annotation) {
            TypeIdentity::Unspecified
        } else {
            TypeIdentity::Identity
        },
        is_public: true,
        is_static: false,
        is_final: false,
        is_abstract: matches!(kind, TypeKind::Interface | TypeKind::Annotation),
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        type_params: type_params.iter().map(|s| SmolStr::new(*s)).collect(),
        type_param_bounds: Default::default(),
        super_class: super_class.map(str::to_string),
        super_class_generic: None,
        interfaces: interfaces.iter().map(|s| (*s).to_string()).collect(),
        interfaces_generic: Vec::new(),
        permitted_subclasses: Vec::new(),
        members,
        nested_types: Vec::new(),
        origin,
    }
}

fn bin_method(
    owner: &str,
    name: &str,
    is_static: bool,
    is_public: bool,
    type_params: &[&str],
    ret: &str,
    params: &[(&str, &str, bool)],
) -> BinaryMemberSymbol {
    BinaryMemberSymbol {
        owner_type: owner.to_string(),
        name: SmolStr::new(name),
        kind: MemberKind::Method,
        is_public,
        is_static,
        is_final: false,
        is_abstract: false,
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        decl_nullability: None,
        type_params: type_params.iter().map(|s| SmolStr::new(*s)).collect(),
        type_param_bounds: Default::default(),
        type_ref: Some(ret.to_string()),
        params: params
            .iter()
            .map(|(n, t, varargs)| ParamSummary {
                name: Some(SmolStr::new(*n)),
                type_ref: (*t).to_string(),
                is_varargs: *varargs,
                decl_nullability: None,
            })
            .collect(),
        is_varargs: params.iter().any(|(_, _, v)| *v),
    }
}

fn bin_ctor(
    owner: &str,
    is_public: bool,
    params: &[(&str, &str, bool)],
) -> BinaryMemberSymbol {
    BinaryMemberSymbol {
        owner_type: owner.to_string(),
        name: SmolStr::new("<init>"),
        kind: MemberKind::Constructor,
        is_public,
        is_static: false,
        is_final: false,
        is_abstract: false,
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        decl_nullability: None,
        type_params: Vec::new(),
        type_param_bounds: Default::default(),
        type_ref: None,
        params: params
            .iter()
            .map(|(n, t, varargs)| ParamSummary {
                name: Some(SmolStr::new(*n)),
                type_ref: (*t).to_string(),
                is_varargs: *varargs,
                decl_nullability: None,
            })
            .collect(),
        is_varargs: params.iter().any(|(_, _, v)| *v),
    }
}

fn bin_field(owner: &str, name: &str, is_static: bool, ty: &str) -> BinaryMemberSymbol {
    BinaryMemberSymbol {
        owner_type: owner.to_string(),
        name: SmolStr::new(name),
        kind: MemberKind::Field,
        is_public: true,
        is_static,
        is_final: false,
        is_abstract: false,
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        decl_nullability: None,
        type_params: Vec::new(),
        type_param_bounds: Default::default(),
        type_ref: Some(ty.to_string()),
        params: Vec::new(),
        is_varargs: false,
    }
}

fn completion_classpath() -> ClasspathIndex {
    let mut cp = ClasspathIndex::default();
    let jdk_base = BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.base")),
    };
    let jdk_sql = BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.sql")),
    };

    cp.insert_module(BinaryModuleInfo {
        name: SmolStr::new("java.base"),
        nullness_scope: NullnessScope::Inherited,
        exports: vec![
            "java.lang".to_string(),
            "java.util".to_string(),
            "java.io".to_string(),
        ],
        requires_transitive: vec![],
    });
    cp.insert_module(BinaryModuleInfo {
        name: SmolStr::new("java.sql"),
        nullness_scope: NullnessScope::Inherited,
        exports: vec!["java.sql".to_string()],
        requires_transitive: vec![],
    });

    cp.insert_type(bin_cls(
        "java.lang.Object",
        TypeKind::Class,
        &[],
        None,
        &[],
        vec![
            bin_method("java.lang.Object", "toString", false, true, &[], "java.lang.String", &[]),
            bin_method("java.lang.Object", "equals", false, true, &[], "boolean", &[("obj", "java.lang.Object", false)]),
            bin_method("java.lang.Object", "hashCode", false, true, &[], "int", &[]),
            bin_method("java.lang.Object", "clone", false, false, &[], "java.lang.Object", &[]),
            bin_method("java.lang.Object", "wait", false, true, &[], "void", &[]),
        ],
        jdk_base.clone(),
    ));

    let mut string_cls = bin_cls(
        "java.lang.String",
        TypeKind::Class,
        &[],
        Some("java.lang.Object"),
        &[],
        vec![
            bin_method("java.lang.String", "length", false, true, &[], "int", &[]),
            bin_method("java.lang.String", "substring", false, true, &[], "java.lang.String", &[("beginIndex", "int", false), ("endIndex", "int", false)]),
            bin_method("java.lang.String", "valueOf", true, true, &[], "java.lang.String", &[("i", "int", false)]),
        ],
        jdk_base.clone(),
    );
    string_cls.is_final = true;
    cp.insert_type(string_cls);

    cp.insert_type(bin_cls(
        "java.lang.Throwable",
        TypeKind::Class,
        &[],
        Some("java.lang.Object"),
        &[],
        vec![bin_method("java.lang.Throwable", "getMessage", false, true, &[], "java.lang.String", &[])],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.lang.Override",
        TypeKind::Annotation,
        &[],
        None,
        &[],
        vec![],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.lang.Math",
        TypeKind::Class,
        &[],
        Some("java.lang.Object"),
        &[],
        vec![
            bin_field("java.lang.Math", "PI", true, "double"),
            bin_method("java.lang.Math", "max", true, true, &[], "int", &[("a", "int", false), ("b", "int", false)]),
        ],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.util.List",
        TypeKind::Interface,
        &["E"],
        None,
        &[],
        vec![
            bin_method("java.util.List", "get", false, true, &[], "E", &[("index", "int", false)]),
            bin_method("java.util.List", "size", false, true, &[], "int", &[]),
        ],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.util.ArrayList",
        TypeKind::Class,
        &["E"],
        Some("java.lang.Object"),
        &["java.util.List"],
        vec![
            bin_ctor("java.util.ArrayList", true, &[]),
            bin_ctor("java.util.ArrayList", true, &[("initialCapacity", "int", false)]),
            bin_method("java.util.ArrayList", "get", false, true, &[], "E", &[("index", "int", false)]),
        ],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.util.HashSet",
        TypeKind::Class,
        &["E"],
        Some("java.lang.Object"),
        &[],
        vec![bin_ctor("java.util.HashSet", true, &[])],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.util.HashMap",
        TypeKind::Class,
        &["K", "V"],
        Some("java.lang.Object"),
        &[],
        vec![bin_ctor("java.util.HashMap", true, &[])],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.util.Date",
        TypeKind::Class,
        &[],
        Some("java.lang.Object"),
        &[],
        vec![bin_ctor("java.util.Date", true, &[])],
        jdk_base.clone(),
    ));

    cp.insert_type(bin_cls(
        "java.sql.Date",
        TypeKind::Class,
        &[],
        Some("java.util.Date"),
        &[],
        vec![bin_ctor("java.sql.Date", true, &[("date", "long", false)])],
        jdk_sql,
    ));

    cp.insert_type(bin_cls(
        "java.io.Serializable",
        TypeKind::Interface,
        &[],
        None,
        &[],
        vec![],
        jdk_base,
    ));

    cp.finalize();
    cp
}

fn db_with_cp(files: &[(u32, &str)], cp: ClasspathIndex) -> RootDatabase {
    let mut db = db_with_files(files);
    db.set_classpath_index(Arc::new(cp));
    db
}

fn labels(list: &CompletionList) -> Vec<&str> {
    list.items.iter().map(|i| i.label.as_str()).collect()
}

fn find_item<'a>(list: &'a CompletionList, label: &str) -> &'a CompletionItem {
    list.items
        .iter()
        .find(|i| i.label == label)
        .unwrap_or_else(|| {
            panic!(
                "item {label:?} not found in {:?}",
                labels(list)
            )
        })
}

fn apply_edit(src: &str, edit: &TextEdit) -> String {
    let mut out = src.to_string();
    let start: usize = edit.range.start().into();
    let end: usize = edit.range.end().into();
    out.replace_range(start..end, &edit.new_text);
    out
}

#[test]
fn dot_completion_workspace_and_binary_jdk_types() {
    let user_src = "\
package app;
public class User {
    public String name;
    private int secret;
    public String getName() { return name; }
    public String greet(String prefix) { return prefix + name; }
}
";
    let main_src = "\
package app;
public class Main {
    void demo(User user, String label) {
        String a = user./*dot_user*/;
        int b = label./*dot_str*/;
        int c = \"abc\"./*dot_lit*/;
    }
}
";
    let db = db_with_cp(&[(1, user_src), (2, main_src)], completion_classpath());

    let user_list = completions(&db, FileId(2), cursor(main_src, "/*dot_user*/")).unwrap();
    assert!(labels(&user_list).contains(&"getName"));
    assert!(labels(&user_list).contains(&"greet"));
    assert!(labels(&user_list).contains(&"name"));
    assert!(!labels(&user_list).contains(&"secret"));

    let get_name = find_item(&user_list, "getName");
    assert_eq!(get_name.kind, CompletionItemKind::Method);
    assert_eq!(get_name.plain_edit.new_text, "getName()");
    assert_eq!(
        get_name.snippet_edit.as_ref().map(|e| e.new_text.as_str()),
        Some("getName()$0")
    );
    assert_eq!(get_name.label_detail.as_deref(), Some("()"));
    assert_eq!(get_name.label_description.as_deref(), Some("String"));
    assert_eq!(get_name.detail.as_deref(), Some("() -> String"));

    let greet = find_item(&user_list, "greet");
    assert_eq!(greet.plain_edit.new_text, "greet");
    assert_eq!(
        greet.snippet_edit.as_ref().map(|e| e.new_text.as_str()),
        Some("greet($1)$0")
    );
    assert_eq!(greet.label_detail.as_deref(), Some("(String prefix)"));
    assert_eq!(greet.detail.as_deref(), Some("(String prefix) -> String"));

    let str_list = completions(&db, FileId(2), cursor(main_src, "/*dot_str*/")).unwrap();
    let len_item = find_item(&str_list, "length");
    assert_eq!(len_item.plain_edit.new_text, "length()");
    assert_eq!(str_list.items[0].label, "length");

    let lit_list = completions(&db, FileId(2), cursor(main_src, "/*dot_lit*/")).unwrap();
    assert!(labels(&lit_list).contains(&"length"));
    assert!(labels(&lit_list).contains(&"substring"));
}

#[test]
fn dot_completion_generic_chains_and_nullability() {
    let jspecify = "\
package org.jspecify.annotations;
public @interface NullMarked {}
public @interface Nullable {}
";
    let model = "\
package app;
import org.jspecify.annotations.*;

@NullMarked
public class User {
    public String displayName() { return \"u\"; }
    public @Nullable User partner() { return null; }
}
class Box<T> {
    private T value;
    public T getValue() { return value; }
}
";
    let main_src = "\
package app;
import java.util.List;
import org.jspecify.annotations.*;

@NullMarked
class App {
    void test(Box<User> box, List<@Nullable User> users) {
        String s = box.getValue()./*box*/;
        String u = users.get(0)./*list*/;
        User p = box.getValue()./*part*/partner();
    }
}
";
    let db = db_with_cp(
        &[(1, jspecify), (2, model), (3, main_src)],
        completion_classpath(),
    );

    let box_list = completions(&db, FileId(3), cursor(main_src, "/*box*/")).unwrap();
    assert!(labels(&box_list).contains(&"displayName"));
    let partner = find_item(&box_list, "partner");
    assert_eq!(partner.label_description.as_deref(), Some("User?"));
    let display = find_item(&box_list, "displayName");
    assert_eq!(display.label_description.as_deref(), Some("String!"));

    let users_list = completions(&db, FileId(3), cursor(main_src, "/*list*/")).unwrap();
    assert!(labels(&users_list).contains(&"displayName"));
}

#[test]
fn dot_completion_arrays_this_super_static_and_package() {
    let src = "\
package app;
interface Mixin {
    default String mixinMethod() { return \"m\"; }
}
class Base {
    protected int baseField;
    public String baseMethod() { return \"b\"; }
    public String overridden() { return \"base\"; }
}
class Outer {
    int outerVal;
    class Inner extends Base implements Mixin {
        int innerVal;
        @Override
        public String overridden() { return \"inner\"; }
        void run(int[] arr) {
            int x = arr./*arr*/;
            int y = this./*this*/;
            String z = super./*super*/;
            String m = Mixin.super./*iface_super*/;
            int o = Outer.this./*outer_this*/;
            String st = String./*static_type*/;
            java.util./*pkg*/;
        }
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let arr_list = completions(&db, FileId(1), cursor(src, "/*arr*/")).unwrap();
    assert!(labels(&arr_list).contains(&"length"));
    assert!(labels(&arr_list).contains(&"clone"));
    assert!(labels(&arr_list).contains(&"toString"));

    let this_list = completions(&db, FileId(1), cursor(src, "/*this*/")).unwrap();
    assert!(labels(&this_list).contains(&"innerVal"));
    assert!(labels(&this_list).contains(&"baseField"));

    let super_list = completions(&db, FileId(1), cursor(src, "/*super*/")).unwrap();
    assert!(labels(&super_list).contains(&"baseMethod"));
    assert!(labels(&super_list).contains(&"baseField"));

    let iface_super_list = completions(&db, FileId(1), cursor(src, "/*iface_super*/")).unwrap();
    assert!(labels(&iface_super_list).contains(&"mixinMethod"));

    let outer_this_list = completions(&db, FileId(1), cursor(src, "/*outer_this*/")).unwrap();
    assert!(labels(&outer_this_list).contains(&"outerVal"));

    let static_list = completions(&db, FileId(1), cursor(src, "/*static_type*/")).unwrap();
    assert!(labels(&static_list).contains(&"valueOf"));
    assert!(labels(&static_list).contains(&"class"));
    assert!(!labels(&static_list).contains(&"length"));

    let pkg_list = completions(&db, FileId(1), cursor(src, "/*pkg*/")).unwrap();
    assert!(labels(&pkg_list).contains(&"List"));
    assert!(labels(&pkg_list).contains(&"ArrayList"));
}

#[test]
fn method_ref_completion_type_and_value() {
    let src = "\
package app;
class User {
    public static User create() { return new User(); }
    public String getName() { return \"a\"; }
}
class Demo {
    void test(User u) {
        Object a = User::/*type_ref*/;
        Object b = u::/*val_ref*/;
        Object c = int[]::/*arr_ref*/;
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let type_ref = completions(&db, FileId(1), cursor(src, "/*type_ref*/")).unwrap();
    assert!(labels(&type_ref).contains(&"new"));
    assert!(labels(&type_ref).contains(&"create"));
    assert!(labels(&type_ref).contains(&"getName"));
    let create = find_item(&type_ref, "create");
    assert_eq!(create.plain_edit.new_text, "create");
    assert_eq!(create.snippet_edit, None);

    let val_ref = completions(&db, FileId(1), cursor(src, "/*val_ref*/")).unwrap();
    assert!(!labels(&val_ref).contains(&"new"));
    assert!(!labels(&val_ref).contains(&"create"));
    let get_name = find_item(&val_ref, "getName");
    assert_eq!(get_name.plain_edit.new_text, "getName");
    assert_eq!(get_name.snippet_edit, None);

    let arr_ref = completions(&db, FileId(1), cursor(src, "/*arr_ref*/")).unwrap();
    assert!(labels(&arr_ref).contains(&"new"));
}

#[test]
fn lexical_scope_completion_shadowing_forward_exclusion_loops_patterns_and_static_boundary() {
    let src = "\
package app;
import static java.lang.Math.PI;

class ScopeDemo {
    int instField = 1;
    static int staticField = 2;

    void instanceMethod(int argVal, Object obj) {
        int localVal = argVal + 1;
        for (int loopIdx = 0; loopIdx < 1; loopIdx++) {
            for (String item : new String[0]) {
                try (AutoCloseable res = null) {
                    if (obj instanceof String patStr) {
                        int x = /*inside*/;
                    }
                } catch (Exception ex) {
                    /*in_catch*/;
                }
            }
        }
        int mid = /*before_later*/;
        int later = 99;
    }

    static void staticMethod() {
        int s = /*in_static*/;
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let inside = completions(&db, FileId(1), cursor(src, "/*inside*/")).unwrap();
    let inside_labels = labels(&inside);
    assert!(inside_labels.contains(&"localVal"));
    assert!(inside_labels.contains(&"argVal"));
    assert!(inside_labels.contains(&"loopIdx"));
    assert!(inside_labels.contains(&"item"));
    assert!(inside_labels.contains(&"res"));
    assert!(inside_labels.contains(&"patStr"));
    assert!(inside_labels.contains(&"instField"));
    assert!(inside_labels.contains(&"PI"));

    let catch_list = completions(&db, FileId(1), cursor(src, "/*in_catch*/")).unwrap();
    assert!(labels(&catch_list).contains(&"ex"));

    let before_later = completions(&db, FileId(1), cursor(src, "/*before_later*/")).unwrap();
    assert!(labels(&before_later).contains(&"localVal"));
    assert!(!labels(&before_later).contains(&"later"));

    let in_static = completions(&db, FileId(1), cursor(src, "/*in_static*/")).unwrap();
    assert!(labels(&in_static).contains(&"staticField"));
    assert!(!labels(&in_static).contains(&"instField"));

    // Compact source file (JEP 512)
    let compact = "\
int topVal = 42;
void main() {
    int local = top/*compact*/;
}
";
    let (cdb, cfid) = db_with(compact);
    let compact_list = completions(&cdb, cfid, cursor(compact, "/*compact*/")).unwrap();
    assert!(labels(&compact_list).contains(&"topVal"));
}

#[test]
fn auto_import_edits_empty_package_sorted_skip_and_conflict_inline() {
    // 1. Empty file (no package, no imports)
    let empty_src = "class A { void m() { HashSe } }";
    let empty_off = empty_src.find("HashSe").unwrap() as u32 + "HashSe".len() as u32;
    let db1 = db_with_cp(&[(1, empty_src)], completion_classpath());
    let l1 = completions(&db1, FileId(1), empty_off).unwrap();
    let hs1 = find_item(&l1, "HashSet");
    assert_eq!(hs1.plain_edit.new_text, "HashSet");
    assert_eq!(hs1.additional_edits.len(), 1);
    assert_eq!(hs1.additional_edits[0].range, TextRange::empty(0.into()));
    assert_eq!(hs1.additional_edits[0].new_text, "import java.util.HashSet;\n\n");

    // 2. Package only
    let pkg_src = "package app;\nclass A { void m() { HashSe } }";
    let pkg_off = pkg_src.find("HashSe").unwrap() as u32 + "HashSe".len() as u32;
    let db2 = db_with_cp(&[(1, pkg_src)], completion_classpath());
    let l2 = completions(&db2, FileId(1), pkg_off).unwrap();
    let hs2 = find_item(&l2, "HashSet");
    assert_eq!(hs2.additional_edits.len(), 1);
    let pkg_end = "package app;".len() as u32;
    assert_eq!(hs2.additional_edits[0].range, TextRange::empty(pkg_end.into()));
    assert_eq!(hs2.additional_edits[0].new_text, "\n\nimport java.util.HashSet;");

    // 3. Sorted insertion among existing imports
    let imp_src = "package app;\nimport java.io.Serializable;\nimport java.util.List;\nclass A { void m() { HashSe } }";
    let imp_off = imp_src.find("HashSe").unwrap() as u32 + "HashSe".len() as u32;
    let db3 = db_with_cp(&[(1, imp_src)], completion_classpath());
    let l3 = completions(&db3, FileId(1), imp_off).unwrap();
    let hs3 = find_item(&l3, "HashSet");
    assert_eq!(hs3.additional_edits.len(), 1);
    let list_imp_pos = imp_src.find("import java.util.List;").unwrap() as u32;
    assert_eq!(hs3.additional_edits[0].range, TextRange::empty(list_imp_pos.into()));
    assert_eq!(hs3.additional_edits[0].new_text, "import java.util.HashSet;\n");

    // 4. Skip java.lang / same-package / already imported
    let skip_src = "package app;\nimport java.util.HashSet;\nclass Helper {}\nclass A { void m() { Stri\nHashSe\nHelp } }";
    let db4 = db_with_cp(&[(1, skip_src)], completion_classpath());
    let str_off = skip_src.find("Stri").unwrap() as u32 + 4;
    let hs_off = skip_src.find("HashSe").unwrap() as u32 + 6;
    let help_off = skip_src.find("Help").unwrap() as u32 + 4;
    assert!(find_item(&completions(&db4, FileId(1), str_off).unwrap(), "String").additional_edits.is_empty());
    assert!(find_item(&completions(&db4, FileId(1), hs_off).unwrap(), "HashSet").additional_edits.is_empty());
    assert!(find_item(&completions(&db4, FileId(1), help_off).unwrap(), "Helper").additional_edits.is_empty());

    // 5. Conflict -> QualifyInline
    let conflict_src = "package app;\nimport java.util.Date;\nclass A { void m() { Date } }";
    let conf_off = conflict_src.rfind("Date").unwrap() as u32 + 4;
    let db5 = db_with_cp(&[(1, conflict_src)], completion_classpath());
    let l5 = completions(&db5, FileId(1), conf_off).unwrap();
    let sql_date = l5
        .items
        .iter()
        .find(|i| i.label == "Date" && i.label_description.as_deref() == Some("java.sql"))
        .expect("java.sql.Date candidate missing");
    assert_eq!(sql_date.plain_edit.new_text, "java.sql.Date");
    assert!(sql_date.additional_edits.is_empty());
}

#[test]
fn unqualified_prefix_gating_and_is_incomplete() {
    let src = "\
package app;
class A {
    void m() {
        /*empty*/;
        h/*one_lower*/;
        H/*one_upper*/;
        Ha/*two_lower*/;
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let empty = completions(&db, FileId(1), cursor(src, "/*empty*/")).unwrap();
    assert!(empty.is_incomplete);
    assert!(!labels(&empty).contains(&"HashSet"));

    let one_lower = completions(&db, FileId(1), src.find("h/*one_lower*/").unwrap() as u32 + 1).unwrap();
    assert!(one_lower.is_incomplete);
    assert!(!labels(&one_lower).contains(&"HashSet"));

    let one_upper = completions(&db, FileId(1), src.find("H/*one_upper*/").unwrap() as u32 + 1).unwrap();
    assert!(one_upper.is_incomplete);
    assert!(labels(&one_upper).contains(&"HashSet"));

    let two_lower = completions(&db, FileId(1), src.find("Ha/*two_lower*/").unwrap() as u32 + 2).unwrap();
    assert!(!two_lower.is_incomplete);
    assert!(labels(&two_lower).contains(&"HashSet"));
}

#[test]
fn override_stub_completion_all_cst_shapes_and_generic_substitution() {
    let base_src = "\
package app;
public interface Handler<T> {
    T handle(String input);
    int priority();
}
";
    // Shape 1: empty line in CLASS_BODY; Shape 2: after @Override; Shape 3: bare `pri`
    let sub1 = "\
package app;
public class MyHandler implements Handler<String> {
    /*empty_body*/
}
";
    let sub2 = "\
package app;
public class MyHandler implements Handler<String> {
    @Override
    /*after_override*/
}
";
    let sub3 = "\
package app;
public class MyHandler implements Handler<String> {
    han
}
";
    // Shape 4: exact Service.java benchmark probe: `@Override\n            pri {\n                return 0;\n            }` inside `new Handler<String>() { ... }`
    let sub4 = "\
package app;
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

    let db = db_with_cp(
        &[(1, base_src), (2, sub1), (3, sub2), (4, sub3), (5, sub4)],
        completion_classpath(),
    );

    let l1 = completions(&db, FileId(2), cursor(sub1, "/*empty_body*/")).unwrap();
    let handle1 = find_item(&l1, "handle");
    assert_eq!(handle1.kind, CompletionItemKind::Method);
    assert!(handle1.plain_edit.new_text.contains("@Override"));
    assert!(handle1.plain_edit.new_text.contains("public String handle(String input)"));
    assert!(handle1.plain_edit.new_text.contains("return null;"));

    let l2 = completions(&db, FileId(3), cursor(sub2, "/*after_override*/")).unwrap();
    let prio2 = find_item(&l2, "priority");
    assert!(!prio2.plain_edit.new_text.contains("@Override"));
    assert!(prio2.plain_edit.new_text.contains("public int priority()"));
    assert!(prio2.plain_edit.new_text.contains("return 0;"));

    let off3 = sub3.find("han").unwrap() as u32 + 3;
    let l3 = completions(&db, FileId(4), off3).unwrap();
    let handle3 = find_item(&l3, "handle");
    let applied3 = apply_edit(sub3, &handle3.plain_edit);
    assert!(applied3.contains("@Override"));
    assert!(applied3.contains("public String handle(String input)"));

    let off4 = sub4.find("pri {").unwrap() as u32 + 3;
    let l4 = completions(&db, FileId(5), off4).unwrap();
    assert_eq!(l4.items[0].label, "priority");
    let prio4 = &l4.items[0];
    assert!(!prio4.plain_edit.new_text.contains("@Override"));
    assert!(!prio4.plain_edit.new_text.contains('{'));
    let applied4 = apply_edit(sub4, &prio4.plain_edit);
    assert!(applied4.contains("@Override\n            public int priority() {\n                return 0;\n            }"));
}

#[test]
fn expected_type_ranking() {
    let src = "\
package app;
import java.util.List;
class Rank {
    int intField;
    String strField;

    void demo(String strParam, int intParam) {
        int n = /*expect_int*/;
        boolean flag = /*expect_bool*/;
        List<String> list = new /*expect_list*/;
    }

    String retDemo(int aNum, String aStr) {
        return /*expect_ret*/;
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let int_list = completions(&db, FileId(1), cursor(src, "/*expect_int*/")).unwrap();
    let int_pos = int_list.items.iter().position(|i| i.label == "intParam").unwrap();
    let str_pos = int_list.items.iter().position(|i| i.label == "strParam").unwrap();
    assert!(int_pos < str_pos);

    let bool_list = completions(&db, FileId(1), cursor(src, "/*expect_bool*/")).unwrap();
    let true_pos = bool_list.items.iter().position(|i| i.label == "true").unwrap();
    let int_kw_pos = bool_list.items.iter().position(|i| i.label == "int").unwrap();
    assert!(true_pos < int_kw_pos);

    let new_list = completions(&db, FileId(1), cursor(src, "/*expect_list*/")).unwrap();
    let al = find_item(&new_list, "ArrayList");
    assert_eq!(al.plain_edit.new_text, "ArrayList<>()");
    assert_eq!(
        al.snippet_edit.as_ref().map(|e| e.new_text.as_str()),
        Some("ArrayList<>($1)$0")
    );
    assert!(!al.additional_edits.is_empty());

    let ret_list = completions(&db, FileId(1), cursor(src, "/*expect_ret*/")).unwrap();
    let r_str = ret_list.items.iter().position(|i| i.label == "aStr").unwrap();
    let r_num = ret_list.items.iter().position(|i| i.label == "aNum").unwrap();
    assert!(r_str < r_num);
}

#[test]
fn trivia_and_literal_suppression() {
    let src = r#"
class Guard {
    void m() {
        // line /*line*/ comment
        /* block /*block*/ comment */
        /* after_block */int a = 1;
        String s = "inside /*str*/ string";
        String tb = """
            inside /*tb*/ text block
            """;
        char c = 'x';
        int num = 123;
        double d = 12.;
    }
}
"#;
    let (db, fid) = db_with(src);

    assert!(completions(&db, fid, cursor(src, "// line ")).is_none());
    assert!(completions(&db, fid, cursor(src, "/* block ")).is_none());
    assert!(completions(&db, fid, cursor(src, "/* after_block */")).is_some());
    assert!(completions(&db, fid, cursor(src, "\"inside ")).is_none());
    assert!(completions(&db, fid, cursor(src, "inside /*tb*/")).is_none());
    assert!(completions(&db, fid, src.find("'x'").unwrap() as u32 + 1).is_none());
    assert!(completions(&db, fid, src.find("123").unwrap() as u32 + 3).is_none());
    assert!(completions(&db, fid, src.find("12.").unwrap() as u32 + 3).is_none());
}

#[test]
fn existing_parens_and_angle_preservation() {
    let src = "\
package app;
class User {
    public String getName() { return \"\"; }
    public String getNotes(int x) { return \"\"; }
}
class Demo {
    void m(User user) {
        String s = user.getN();
        java.util.ArrayList<String> x = new ArrayLi<String>();
    }
}
";
    let db = db_with_cp(&[(1, src)], completion_classpath());

    let call_off = src.find("getN()").unwrap() as u32 + 4;
    let call_list = completions(&db, FileId(1), call_off).unwrap();
    let get_name = find_item(&call_list, "getName");
    assert_eq!(get_name.plain_edit.new_text, "getName");
    assert_eq!(get_name.snippet_edit, None);
    let get_notes = find_item(&call_list, "getNotes");
    assert_eq!(get_notes.plain_edit.new_text, "getNotes");
    assert_eq!(get_notes.snippet_edit, None);

    let new_off = src.find("ArrayLi<String>").unwrap() as u32 + 7;
    let new_list = completions(&db, FileId(1), new_off).unwrap();
    let al = find_item(&new_list, "ArrayList");
    assert_eq!(al.plain_edit.new_text, "ArrayList");
    assert_eq!(al.snippet_edit, None);
}

#[test]
fn import_decl_and_module_directive_and_annotation_and_type_position() {
    let mod_info = "\
module my.app {
    requires /*req*/;
    exports /*exp*/;
}
";
    let code = "\
package app.sub;
import java.util./*imp*/;
import static java.lang.Math./*imp_static*/;
import module java./*imp_mod*/;

@/*anno*/
class FinalCls {}
final class SealedFinal {}
class OpenBase {}
interface MyIface {}

class Child extends /*ext*/ implements /*impl*/ {
    void m(java.util.List</*targ*/> xs) {}
}
";
    let db = db_with_cp(&[(1, mod_info), (2, code)], completion_classpath());

    let req = completions(&db, FileId(1), cursor(mod_info, "/*req*/")).unwrap();
    assert!(labels(&req).contains(&"java.base"));
    assert!(labels(&req).contains(&"transitive"));

    let exp = completions(&db, FileId(1), cursor(mod_info, "/*exp*/")).unwrap();
    assert!(labels(&exp).contains(&"app.sub"));

    let imp = completions(&db, FileId(2), cursor(code, "/*imp*/")).unwrap();
    assert!(labels(&imp).contains(&"List"));
    assert!(labels(&imp).contains(&"*"));
    assert!(find_item(&imp, "List").additional_edits.is_empty());

    let imp_static = completions(&db, FileId(2), cursor(code, "/*imp_static*/")).unwrap();
    assert!(labels(&imp_static).contains(&"PI"));
    assert!(labels(&imp_static).contains(&"max"));
    assert!(labels(&imp_static).contains(&"*"));

    let imp_mod = completions(&db, FileId(2), cursor(code, "/*imp_mod*/")).unwrap();
    assert!(labels(&imp_mod).contains(&"base"));
    assert!(labels(&imp_mod).contains(&"sql"));

    let anno = completions(&db, FileId(2), cursor(code, "/*anno*/")).unwrap();
    assert!(labels(&anno).contains(&"Override"));
    assert!(!labels(&anno).contains(&"OpenBase"));

    let ext = completions(&db, FileId(2), cursor(code, "/*ext*/")).unwrap();
    assert!(labels(&ext).contains(&"OpenBase"));
    assert!(!labels(&ext).contains(&"SealedFinal"));
    assert!(!labels(&ext).contains(&"MyIface"));
    assert!(!labels(&ext).contains(&"int"));

    let impl_list = completions(&db, FileId(2), cursor(code, "/*impl*/")).unwrap();
    assert!(labels(&impl_list).contains(&"MyIface"));
    assert!(!labels(&impl_list).contains(&"OpenBase"));
    assert!(!labels(&impl_list).contains(&"int"));

    let targ = completions(&db, FileId(2), cursor(code, "/*targ*/")).unwrap();
    assert!(!labels(&targ).contains(&"int"));
}

#[test]
fn resolve_completion_doc_extracts_javadoc_and_handles_missing_or_stale_ast_id() {
    let src = "\
package app;
/** A documented user entity. */
public class User {
    /** User display name. */
    public String name;

    /**
     * Greets someone.
     * @param who target person
     * @return greeting string
     */
    public String greet(String who) { return who; }

    public void undocumented() {}
}
class Caller {
    void m(User u) {
        u./*dot*/;
        Us/*type*/;
    }
}
";
    let (db, fid) = db_with(src);

    let dot = completions(&db, fid, cursor(src, "/*dot*/")).unwrap();
    let greet_target = find_item(&dot, "greet")
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .expect("greet workspace_decl");
    let greet_doc = resolve_completion_doc(&db, greet_target.0, greet_target.1).unwrap();
    assert!(greet_doc.contains("Greets someone."));
    assert!(greet_doc.contains("@param"));
    assert!(greet_doc.contains("`who`"));

    let name_target = find_item(&dot, "name")
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .expect("name workspace_decl");
    let name_doc = resolve_completion_doc(&db, name_target.0, name_target.1).unwrap();
    assert!(name_doc.contains("User display name."));

    let undoc_target = find_item(&dot, "undocumented")
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .expect("undocumented workspace_decl");
    assert!(resolve_completion_doc(&db, undoc_target.0, undoc_target.1).is_none());

    let type_list = completions(&db, fid, src.find("Us/*type*/").unwrap() as u32 + 2).unwrap();
    let user_target = find_item(&type_list, "User")
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .expect("User workspace_decl");
    let user_doc = resolve_completion_doc(&db, user_target.0, user_target.1).unwrap();
    assert!(user_doc.contains("A documented user entity."));

    // AstId roundtrip + stale AstId safety
    let raw = ast_id_to_u32(greet_target.1);
    assert_eq!(ast_id_from_u32(raw), greet_target.1);
    let stale = ast_id_from_u32(99_999);
    assert!(resolve_completion_doc(&db, fid, stale).is_none());
}

#[test]
fn analysis_completions_and_resolve_doc_cancellable_api() {
    let src = "\
package app;
class User {
    /** Returns the user's name. */
    public String getName() { return \"\"; }
}
class Demo {
    void m(User user) {
        user./*dot*/;
    }
}
";
    let mut host = AnalysisHost::new();
    let fid = FileId(1);
    host.set_file_text(fid, Arc::new(src.to_string()));
    host.set_file_language_level(fid, LanguageLevel::latest());
    host.set_workspace_files(Arc::new(vec![fid]));

    let snap = host.analysis();
    let list = snap.completions(fid, cursor(src, "/*dot*/")).unwrap().unwrap();
    let get_name = find_item(&list, "getName");
    let (decl_fid, ast_id) = get_name
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .unwrap();
    let doc = snap.resolve_completion_doc(decl_fid, ast_id).unwrap().unwrap();
    assert!(doc.contains("Returns the user's name."));
}

#[test]
fn service_bench_probe_mutations_and_edge_cases() {
    let models = "\
package bench.app;
public class User {
    /** User name. */
    public String getName() { return \"\"; }
    public String displayName() { return \"\"; }
}
class GenericBox<T> {
    private T value;
    public T getValue() { return value; }
}
interface Handler {
    String handle(String input);
    int priority();
}
";
    let service = "\
package bench.app;
import java.util.List;

public class Service {
    private int computeScore(User user, String label) {
        String s1 = user.
        int len = label.
        return len;
    }

    public String inspectBox(GenericBox<User> box) {
        String direct = box.getValue().
        return direct;
    }

    public int scopeCheck(int argVal) {
        int localVal = argVal + 1;
        return loc;
    }

    public int autoImportCheck() {
        HashSe
        return 0;
    }

    public Handler makeAnonymousHandler() {
        return new Handler() {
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
    let db = db_with_cp(&[(1, models), (2, service)], completion_classpath());
    let fid = FileId(2);

    // 1. completion_dot_workspace
    let off_user = service.find("user.\n").unwrap() as u32 + 5;
    let l_user = completions(&db, fid, off_user).unwrap();
    assert!(labels(&l_user).contains(&"getName"));

    // 2. completion_dot_jdk
    let off_label = service.find("label.\n").unwrap() as u32 + 6;
    let l_label = completions(&db, fid, off_label).unwrap();
    assert!(labels(&l_label).contains(&"length"));

    // 3. completion_dot_generic
    let off_box = service.find("box.getValue().\n").unwrap() as u32 + "box.getValue().".len() as u32;
    let l_box = completions(&db, fid, off_box).unwrap();
    assert!(labels(&l_box).contains(&"displayName"));

    // 4. completion_scope
    let off_scope = service.find("return loc;").unwrap() as u32 + "return loc".len() as u32;
    let l_scope = completions(&db, fid, off_scope).unwrap();
    assert_eq!(l_scope.items[0].label, "localVal");

    // 5. completion_auto_import
    let off_ai = service.find("HashSe\n").unwrap() as u32 + "HashSe".len() as u32;
    let l_ai = completions(&db, fid, off_ai).unwrap();
    let hs = find_item(&l_ai, "HashSet");
    assert_eq!(hs.additional_edits.len(), 1);
    assert!(hs.additional_edits[0].new_text.contains("import java.util.HashSet;"));

    // 6. completion_override
    let off_ov = service.find("pri {\n").unwrap() as u32 + 3;
    let l_ov = completions(&db, fid, off_ov).unwrap();
    assert_eq!(l_ov.items[0].label, "priority");

    // 7. completion_resolve
    let get_name_target = find_item(&l_user, "getName")
        .resolve_target
        .as_ref()
        .and_then(|t| t.workspace_decl)
        .unwrap();
    let doc = resolve_completion_doc(&db, get_name_target.0, get_name_target.1).unwrap();
    assert!(doc.contains("User name."));

    // 8. Static-only import file auto-import insertion
    let static_imp_src = "package app;\nimport static java.lang.Math.PI;\nclass C { void m() { HashSe } }";
    let db_si = db_with_cp(&[(1, static_imp_src)], completion_classpath());
    let off_si = static_imp_src.find("HashSe").unwrap() as u32 + 6;
    let l_si = completions(&db_si, FileId(1), off_si).unwrap();
    let hs_si = find_item(&l_si, "HashSet");
    assert_eq!(hs_si.additional_edits.len(), 1);
    assert_eq!(
        hs_si.additional_edits[0].range,
        TextRange::empty((static_imp_src.find("import static").unwrap() as u32).into())
    );
    assert_eq!(
        hs_si.additional_edits[0].new_text,
        "import java.util.HashSet;\n\n"
    );

    // 9. outer.new Inner() completion
    let outer_new_src = "\
package app;
class Outer {
    class Inner {}
    static class StaticNested {}
}
class Test {
    void m(Outer o) {
        o.new /*outer_new*/;
    }
}
";
    let (odb, ofid) = db_with(outer_new_src);
    let l_on = completions(&odb, ofid, cursor(outer_new_src, "/*outer_new*/")).unwrap();
    assert!(labels(&l_on).contains(&"Inner"));
}

