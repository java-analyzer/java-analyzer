use std::{collections::BTreeMap, sync::Arc};

use smol_str::SmolStr;
use syntax::Release;

use super::*;
use crate::{
    BinaryMemberSymbol, BinaryOrigin, BinaryTypeSymbol, ClasspathIndex, FileOrigin, MemberKind,
    ModuleGraphData, ModuleId, ModuleScopeConfig, NullnessScope, ParamSummary, ResolvedSymbolKind,
    RootDatabase, RootScope, TypeIdentity, TypeKind,
    test_fixture::{cursor, db_with, db_with_files, slice},
};

fn text_at<'a>(db: &'a RootDatabase, m: &ReferenceMatch, texts: &'a [(FileId, &str)]) -> &'a str {
    let src = texts
        .iter()
        .find(|(fid, _)| *fid == m.file_id)
        .map(|(_, s)| *s)
        .unwrap_or_else(|| panic!("missing file {:?}", m.file_id));
    let _ = db;
    slice(src, m.range)
}

fn binary_classpath() -> ClasspathIndex {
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
            is_abstract: false,
            is_final: false,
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
        origin: jdk.clone(),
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

    cp.insert_type(BinaryTypeSymbol {
        origin: jdk,
        name: SmolStr::new("Function"),
        qualified_name: "java.util.function.Function".to_string(),
        internal_name: "java/util/function/Function".to_string(),
        package: "java.util.function".to_string(),
        enclosing_type: None,
        kind: TypeKind::Interface,
        identity: TypeIdentity::Unspecified,
        is_public: true,
        is_static: false,
        is_abstract: true,
        is_final: false,
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        type_params: vec![SmolStr::new("T"), SmolStr::new("R")],
        type_param_bounds: BTreeMap::new(),
        super_class: None,
        super_class_generic: None,
        interfaces: Vec::new(),
        interfaces_generic: Vec::new(),
        permitted_subclasses: Vec::new(),
        members: vec![BinaryMemberSymbol {
            owner_type: "java.util.function.Function".to_string(),
            name: SmolStr::new("apply"),
            kind: MemberKind::Method,
            is_public: true,
            is_static: false,
            is_abstract: true,
            is_final: false,
            is_deprecated: false,
            nullness_scope: NullnessScope::Inherited,
            decl_nullability: None,
            type_params: Vec::new(),
            type_param_bounds: BTreeMap::new(),
            type_ref: Some("R".to_string()),
            params: vec![ParamSummary {
                name: Some(SmolStr::new("t")),
                type_ref: "T".to_string(),
                is_varargs: false,
                decl_nullability: None,
            }],
            is_varargs: false,
        }],
        nested_types: Vec::new(),
    });

    cp
}

#[test]
fn find_references_local_variable_shadowing_and_include_declaration() {
    let src = "\
class Demo {
    void test(int /*param*/x) {
        int y = /*use_param*/x + 1;
        {
            int /*inner*/x = 2;
            y = /*use_inner*/x + 3;
        }
        int z = /*use_param2*/x;
    }
    void other() {
        int x = 99;
    }
}
";
    let (db, fid) = db_with(src);

    let with_decl = find_references(&db, fid, cursor(src, "/*param*/"), true);
    assert_eq!(with_decl.len(), 3);
    assert!(with_decl.iter().all(|m| slice(src, m.range) == "x"));
    assert_eq!(
        with_decl
            .iter()
            .filter(|m| m.access == ReferenceAccess::Declaration)
            .count(),
        1
    );

    let without_decl = find_references(&db, fid, cursor(src, "/*use_param*/"), false);
    assert_eq!(without_decl.len(), 2);
    assert!(
        without_decl
            .iter()
            .all(|m| m.access == ReferenceAccess::Read)
    );

    let inner_refs = find_references(&db, fid, cursor(src, "/*inner*/"), true);
    assert_eq!(inner_refs.len(), 2);
}

#[test]
fn find_references_field_vs_parameter_shadowing() {
    let src = "\
class Boxed {
    private int /*field*/value;
    Boxed(int /*param*/value) {
        this./*this_field*/value = /*use_param*/value;
    }
    int getValue() {
        return /*ret_field*/value;
    }
}
";
    let (db, fid) = db_with(src);

    let field_refs = find_references(&db, fid, cursor(src, "/*field*/"), true);
    assert_eq!(field_refs.len(), 3);
    assert_eq!(
        field_refs.iter().map(|m| m.access).collect::<Vec<_>>(),
        vec![
            ReferenceAccess::Declaration,
            ReferenceAccess::Write,
            ReferenceAccess::Read,
        ]
    );

    let param_refs = find_references(&db, fid, cursor(src, "/*param*/"), true);
    assert_eq!(param_refs.len(), 2);
}

#[test]
fn find_references_overloaded_methods() {
    let src = "\
class Printer {
    void /*print_int*/print(int x) {}
    void /*print_str*/print(String s) {}
    void run() {
        /*call_int*/print(1);
        /*call_str*/print(\"hi\");
        this./*call_int2*/print(42);
    }
}
";
    let mut db = db_with_files(&[(1, src)]);
    db.set_classpath_index(Arc::new(binary_classpath()));
    let fid = FileId(1);

    let int_refs = find_references(&db, fid, cursor(src, "/*print_int*/"), true);
    assert_eq!(int_refs.len(), 3);
    assert!(int_refs.iter().all(|m| slice(src, m.range) == "print"));

    let str_refs = find_references(&db, fid, cursor(src, "/*call_str*/"), true);
    assert_eq!(str_refs.len(), 2);
}

#[test]
fn find_references_override_family_and_binary_root_check() {
    let api_src = "\
package com.api;
public interface Repo {
    void /*api_save*/save(String item);
}
";
    let base_src = "\
package com.impl;
import com.api.Repo;
public class BaseRepo implements Repo {
    @Override
    public void /*base_save*/save(String item) {}
}
";
    let sub_src = "\
package com.impl;
public class SubRepo extends BaseRepo {
    @Override
    public void /*sub_save*/save(String item) {}

    @Override
    public String /*obj_to_string*/toString() {
        return \"sub\";
    }
}
";
    let app_src = "\
package com.app;
import com.api.Repo;
import com.impl.SubRepo;
class App {
    void run(Repo r, SubRepo s) {
        r./*call_repo*/save(\"a\");
        s./*call_sub*/save(\"b\");
        Runnable ref = () -> s./*call_lambda*/save(\"c\");
        String t = s./*call_to_string*/toString();
    }
}
";
    let mut db = db_with_files(&[(1, api_src), (2, base_src), (3, sub_src), (4, app_src)]);
    db.set_classpath_index(Arc::new(binary_classpath()));

    let refs = find_references(&db, FileId(3), cursor(sub_src, "/*sub_save*/"), true);
    assert_eq!(refs.len(), 6, "expected 3 decls + 3 calls: {refs:?}");
    let texts = [
        (FileId(1), api_src),
        (FileId(2), base_src),
        (FileId(3), sub_src),
        (FileId(4), app_src),
    ];
    assert!(refs.iter().all(|m| text_at(&db, m, &texts) == "save"));

    let refs_no_decl = find_references(&db, FileId(1), cursor(api_src, "/*api_save*/"), false);
    assert_eq!(refs_no_decl.len(), 3);
    assert!(
        refs_no_decl
            .iter()
            .all(|m| m.access == ReferenceAccess::Read)
    );

    let ws_target = search_target_at_offset(&db, FileId(3), cursor(sub_src, "/*sub_save*/"))
        .expect("target for SubRepo.save");
    assert!(matches!(
        ws_target,
        SearchTarget::Member {
            override_root_binary: false,
            ..
        }
    ));
    assert!(!method_override_root_is_binary(
        &db,
        "com.impl.SubRepo",
        "save",
        Some("(String)")
    ));

    let bin_target = search_target_at_offset(&db, FileId(3), cursor(sub_src, "/*obj_to_string*/"))
        .expect("target for SubRepo.toString");
    assert!(matches!(
        bin_target,
        SearchTarget::Member {
            override_root_binary: true,
            ..
        }
    ));
    assert!(method_override_root_is_binary(
        &db,
        "com.impl.SubRepo",
        "toString",
        Some("()")
    ));

    let to_str_refs = find_references(&db, FileId(3), cursor(sub_src, "/*obj_to_string*/"), true);
    assert_eq!(to_str_refs.len(), 2);
}

#[test]
fn find_references_type_and_constructor_coupling() {
    let widget_src = "\
package ui;
public class /*cls*/Widget {
    public /*ctor0*/Widget() {}
    public /*ctor1*/Widget(int size) {
        /*this_call*/this();
    }
}
";
    let sub_src = "\
package ui;
import java.util.function.Function;
public class SubWidget extends Widget {
    public SubWidget() {
        /*super_call*/super(10);
    }
    void build() {
        /*var_ty*/Widget w0 = new /*new0*/Widget();
        Widget w1 = new /*new1*/Widget(42);
        Function<Integer, Widget> fn = Widget::/*mref_new*/new;
    }
}
";
    let mut db = db_with_files(&[(1, widget_src), (2, sub_src)]);
    db.set_classpath_index(Arc::new(binary_classpath()));

    // Type target includes class decl, constructor decls, extends/var type refs, new Widget(...),
    // Function<Integer, Widget>, and Widget::new qualifier.
    let type_refs = find_references(&db, FileId(1), cursor(widget_src, "/*cls*/"), true);
    assert_eq!(type_refs.len(), 10, "got: {type_refs:?}");

    let type_refs_no_decl = find_references(&db, FileId(1), cursor(widget_src, "/*cls*/"), false);
    // Excludes `class Widget`, keeps constructors + usages.
    assert_eq!(type_refs_no_decl.len(), 9);

    // Targeting Widget() matches ctor0, new Widget(), and this()
    let ctor0_refs = find_references(&db, FileId(1), cursor(widget_src, "/*ctor0*/"), true);
    assert_eq!(ctor0_refs.len(), 3, "ctor0 refs: {ctor0_refs:?}");

    // Targeting Widget(int) matches ctor1, super(10), new Widget(42), and Function<...> = Widget::new
    let ctor1_refs = find_references(&db, FileId(1), cursor(widget_src, "/*ctor1*/"), true);
    assert_eq!(ctor1_refs.len(), 4, "ctor1 refs: {ctor1_refs:?}");

    // Starting from Widget::new resolves to ctor1
    let from_mref = find_references(&db, FileId(2), cursor(sub_src, "/*mref_new*/"), true);
    assert_eq!(from_mref, ctor1_refs);
}

#[test]
fn find_references_static_imports_and_type_params() {
    let util_src = "\
package util;
public class MathUtil {
    public static final int /*const*/MAX = 10;
    public static int /*method*/twice(int x) { return x * 2; }
}
";
    let app_src = "\
package app;
import static util.MathUtil./*imp_const*/MAX;
import static util.MathUtil./*imp_method*/twice;
class Box</*tp*/T> {
    /*tp_field*/T value;
    </*inner_tp*/T> /*inner_tp_ret*/T echo(/*inner_tp_param*/T v) { return v; }
    int useUtil() {
        return /*use_const*/MAX + /*use_method*/twice(3);
    }
}
";
    let db = db_with_files(&[(1, util_src), (2, app_src)]);

    let const_refs = find_references(&db, FileId(1), cursor(util_src, "/*const*/"), true);
    assert_eq!(const_refs.len(), 3);

    let method_refs = find_references(&db, FileId(1), cursor(util_src, "/*method*/"), true);
    assert_eq!(method_refs.len(), 3);

    let outer_tp_refs = find_references(&db, FileId(2), cursor(app_src, "/*tp*/"), true);
    assert_eq!(outer_tp_refs.len(), 2);

    let inner_tp_refs = find_references(&db, FileId(2), cursor(app_src, "/*inner_tp*/"), true);
    assert_eq!(inner_tp_refs.len(), 3);
}

#[test]
fn find_references_respects_module_visibility_isolation() {
    let a_src = "package shared; public class /*cls_a*/Helper {}";
    let b_src = "package shared; public class /*cls_b*/Helper {}";
    let use_a = "package app; import shared.Helper; class UseA { Helper h; }";
    let use_b = "package test; import shared.Helper; class UseB { Helper h; }";

    let mut db = db_with_files(&[(1, a_src), (2, b_src), (3, use_a), (4, use_b)]);
    let mut modules = BTreeMap::new();
    modules.insert(
        ModuleId(0),
        ModuleScopeConfig {
            id: ModuleId(0),
            base_release: Release::JAVA_21,
            test_release: Release::JAVA_21,
            dependencies: Vec::new(),
        },
    );
    modules.insert(
        ModuleId(1),
        ModuleScopeConfig {
            id: ModuleId(1),
            base_release: Release::JAVA_21,
            test_release: Release::JAVA_21,
            dependencies: Vec::new(),
        },
    );
    let mut file_origins = BTreeMap::new();
    for (fid, mid) in [
        (FileId(1), ModuleId(0)),
        (FileId(3), ModuleId(0)),
        (FileId(2), ModuleId(1)),
        (FileId(4), ModuleId(1)),
    ] {
        file_origins.insert(
            fid,
            FileOrigin {
                module_id: mid,
                scope: RootScope::Main,
                release_override: None,
            },
        );
    }
    db.set_workspace_modules(vec![
        (ModuleId(0), Arc::new(vec![FileId(1), FileId(3)])),
        (ModuleId(1), Arc::new(vec![FileId(2), FileId(4)])),
    ]);
    db.set_workspace_module_graph(Arc::new(ModuleGraphData {
        modules,
        file_origins,
    }));

    let refs_a = find_references(&db, FileId(1), cursor(a_src, "/*cls_a*/"), true);
    assert!(refs_a.iter().all(|m| matches!(m.file_id.0, 1 | 3)));
    assert_eq!(refs_a.len(), 3);

    let refs_b = find_references(&db, FileId(2), cursor(b_src, "/*cls_b*/"), true);
    assert!(refs_b.iter().all(|m| matches!(m.file_id.0, 2 | 4)));
    assert_eq!(refs_b.len(), 3);
}

#[test]
fn document_highlights_classifies_declaration_read_and_write() {
    let src = "\
class Counter {
    int count;
    Counter other;
    void tick() {
        int /*decl*/x = 0;
        /*write_eq*/x = /*read_rhs*/x + 1;
        /*write_plus*/x += 2;
        ++/*write_pre*/x;
        /*write_post*/x++;
        int z = /*read_expr*/x;
        this./*write_field*/count = 1;
        this./*read_qual*/other./*write_nested*/count = 2;
    }
}
";
    let (db, fid) = db_with(src);

    let x_hl = document_highlights(&db, fid, cursor(src, "/*decl*/"));
    assert_eq!(x_hl.len(), 7);
    assert_eq!(
        x_hl.iter().map(|m| m.access).collect::<Vec<_>>(),
        vec![
            ReferenceAccess::Declaration,
            ReferenceAccess::Write,
            ReferenceAccess::Read,
            ReferenceAccess::Write,
            ReferenceAccess::Write,
            ReferenceAccess::Write,
            ReferenceAccess::Read,
        ]
    );

    let count_hl = document_highlights(&db, fid, cursor(src, "/*write_field*/"));
    assert_eq!(count_hl.len(), 3);
    assert_eq!(
        count_hl.iter().map(|m| m.access).collect::<Vec<_>>(),
        vec![
            ReferenceAccess::Declaration,
            ReferenceAccess::Write,
            ReferenceAccess::Write,
        ]
    );

    let other_hl = document_highlights(&db, fid, cursor(src, "/*read_qual*/"));
    assert_eq!(other_hl.len(), 2);
    assert_eq!(
        other_hl.iter().map(|m| m.access).collect::<Vec<_>>(),
        vec![ReferenceAccess::Declaration, ReferenceAccess::Read]
    );
}

#[test]
fn workspace_symbols_camel_case_prefix_qualified_empty_and_limit() {
    let f1 = "\
package com.example;
public class HashMap {
    int size;
    void putValue(String k) {}
}
";
    let f2 = "\
package pkg;
public class Foo {
    public Foo() {}
    void bar() {}
}
class FooHelper {}
";
    let f3 = "\
package com.other;
public enum Color { RED, BLUE }
public record Point(int x, int y) {}
";
    let db = db_with_files(&[(1, f1), (2, f2), (3, f3)]);

    // CamelCase
    let hm = workspace_symbols(&db, "HM", 50);
    assert_eq!(hm.first().map(|s| s.name.as_str()), Some("HashMap"));
    assert_eq!(hm[0].container_name, "com.example");
    assert_eq!(hm[0].kind, ResolvedSymbolKind::Class);

    // Exact vs prefix ordering
    let foo = workspace_symbols(&db, "Foo", 50);
    let names: Vec<&str> = foo.iter().map(|s| s.name.as_str()).collect();
    assert!(names.starts_with(&["Foo", "Foo", "FooHelper"]));

    // Qualified query
    let q = workspace_symbols(&db, "pkg.Foo", 50);
    assert!(
        q.iter()
            .any(|s| s.name == "Foo" && s.container_name == "pkg")
    );

    // Member qualified query
    let m = workspace_symbols(&db, "Foo.bar", 50);
    assert!(
        m.iter()
            .any(|s| s.name == "bar" && s.container_name == "pkg.Foo" && s.kind == ResolvedSymbolKind::Method)
    );

    // Empty query returns top-N types deterministically
    let empty_all = workspace_symbols(&db, "", 10);
    assert_eq!(empty_all.len(), 5);
    let empty_capped = workspace_symbols(&db, "", 2);
    assert_eq!(empty_capped.len(), 2);
    assert_eq!(empty_capped, empty_all[..2].to_vec());

    // Record component & enum constant included in non-empty query
    let red = workspace_symbols(&db, "RED", 10);
    assert_eq!(red.len(), 1);
    assert_eq!(red[0].kind, ResolvedSymbolKind::EnumConstant);

    let comp = workspace_symbols(&db, "x", 10);
    assert!(
        comp.iter()
            .any(|s| s.name == "x" && s.kind == ResolvedSymbolKind::RecordComponent)
    );
}

#[test]
fn rename_helper_queries_work() {
    let f1 = "\
package com.example;
public class Widget {
    int count;
    public Widget() {}
    public Widget(int count) {}
    void test(int p) {
        int local = 1;
    }
}
";
    let f2 = "\
package com.example;
class Other {}
";
    let db = db_with_files(&[(1, f1), (2, f2)]);

    assert!(is_top_level_public_type(&db, FileId(1), "com.example.Widget"));
    assert!(!is_top_level_public_type(&db, FileId(2), "com.example.Other"));

    let ctor_ranges = type_constructor_focus_ranges(&db, "com.example.Widget");
    assert_eq!(ctor_ranges.len(), 2);
    assert!(ctor_ranges.iter().all(|(fid, r)| *fid == FileId(1) && slice(f1, *r) == "Widget"));

    let type_target = search_target_at_offset(&db, FileId(1), cursor(f1, "class ")).unwrap();
    assert!(check_rename_collision(&db, &type_target, "Other").is_some());
    assert!(check_rename_collision(&db, &type_target, "Widget2").is_none());

    let local_target = search_target_at_offset(&db, FileId(1), cursor(f1, "int ")).unwrap();
    // Wait: first `int ` is `int count;`! Let's check collision on `local` using exact offset.
    let _ = local_target;
    let local_off = f1.find("local = 1").unwrap() as u32;
    let local_target = search_target_at_offset(&db, FileId(1), local_off).unwrap();
    assert!(check_rename_collision(&db, &local_target, "p").is_some());
    assert!(check_rename_collision(&db, &local_target, "fresh").is_none());
}

#[test]
fn find_references_same_arity_inheritance_anon_class_generic_and_package() {
    let api_src = "\
package com./*pkg*/demo;
public interface Task {
    void /*task_run*/run();
}
";
    let repo_src = "\
package com.demo;
public interface Repo<T> {
    void /*repo_save*/save(T item);
}
";
    let user_src = "\
package com.demo;
public class User {}
";
    let impl_src = "\
package com.app;
import com./*pkg_imp*/demo.Task;
import com.demo.Repo;
import com.demo.User;
class UserRepo implements Repo<User> {
    @Override
    public void /*user_save*/save(User item) {}
}
class Base {
    void /*base_int*/work(int x) {}
    void /*base_str*/work(String s) {}
}
class Sub extends Base {
    @Override
    void /*sub_str*/work(String s) {}
}
class Runner {
    void exec(Repo<User> r, UserRepo ur, User u) {
        r./*call_repo*/save(u);
        ur./*call_ur*/save(u);
        Task t = new Task() {
            @Override
            public void /*anon_run*/run() {
                /*anon_self*/run();
            }
        };
        t./*call_task*/run();
        Sub s = new Sub();
        s./*call_int*/work(1);
        s./*call_str*/work(\"ok\");
    }
}
";
    let mut db = db_with_files(&[(1, api_src), (2, repo_src), (3, user_src), (4, impl_src)]);
    db.set_classpath_index(Arc::new(binary_classpath()));

    // Anonymous class override + inner call + interface call
    let task_refs = find_references(&db, FileId(1), cursor(api_src, "/*task_run*/"), true);
    assert_eq!(task_refs.len(), 4, "task_refs: {task_refs:?}");

    // Generic interface override: Repo<T>.save(T) <-> UserRepo.save(User)
    let repo_refs = find_references(&db, FileId(2), cursor(repo_src, "/*repo_save*/"), true);
    assert_eq!(repo_refs.len(), 4, "repo_refs: {repo_refs:?}");

    // Same-arity inheritance overload separation: work(int) vs work(String)
    let int_refs = find_references(&db, FileId(4), cursor(impl_src, "/*base_int*/"), true);
    assert_eq!(int_refs.len(), 2, "int_refs: {int_refs:?}");
    let str_refs = find_references(&db, FileId(4), cursor(impl_src, "/*base_str*/"), true);
    assert_eq!(str_refs.len(), 3, "str_refs: {str_refs:?}");

    // Package references
    let pkg_refs = find_references(&db, FileId(1), cursor(api_src, "/*pkg*/"), true);
    assert_eq!(pkg_refs.len(), 6, "pkg_refs: {pkg_refs:?}");
}

#[test]
fn check_rename_collision_allows_disjoint_sibling_blocks() {
    let src = "\
class Blocks {
    void m() {
        {
            int x = 1;
        }
        {
            int y = 2;
        }
    }
}
";
    let (db, fid) = db_with(src);
    let x_off = src.find("x = 1").unwrap() as u32;
    let target = search_target_at_offset(&db, fid, x_off).unwrap();
    assert!(check_rename_collision(&db, &target, "y").is_none());
}

