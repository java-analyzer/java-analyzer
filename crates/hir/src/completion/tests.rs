use std::sync::Arc;

use ristretto_classfile::{
    attributes::{Annotation, Attribute},
    BaseType, ClassAccessFlags, ClassFile, ConstantPool, Field, FieldAccessFlags, FieldType,
    Method, MethodAccessFlags, JAVA_21,
};

use super::{
    members::{MemberCollectOpts, collect_members_for_ty},
    *,
};
use crate::{
    BinaryMemberSymbol, BinaryModuleInfo, BinaryOrigin, BinaryTypeSymbol, ClasspathIndex,
    DefDatabase, FileOrigin, LanguageLevel, LocalKind, MemberKind, ModuleDependency,
    ModuleGraphData, ModuleId, ModuleScopeConfig, ModuleTarget, Nullability, NullnessScope,
    ParamSummary, PrimitiveType, RootDatabase, RootScope, SourceDatabase, TypeIdentity,
    Visibility, VisibleScope, VisibleTypeOrigin,
    infer::InferCtx,
    test_fixture::{cursor, db_with, db_with_files},
};
use syntax::{Release, syntax_kind::SyntaxKind::*};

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

#[expect(clippy::too_many_arguments, reason = "concise test builder")]
fn bin_method(
    owner: &str,
    name: &str,
    is_public: bool,
    is_static: bool,
    is_abstract: bool,
    is_final: bool,
    ret: &str,
    params: &[(&str, &str, bool)],
) -> BinaryMemberSymbol {
    BinaryMemberSymbol {
        owner_type: owner.to_string(),
        name: SmolStr::new(name),
        kind: MemberKind::Method,
        is_public,
        is_static,
        is_final,
        is_abstract,
        is_deprecated: false,
        nullness_scope: NullnessScope::Inherited,
        decl_nullability: None,
        type_params: Vec::new(),
        type_param_bounds: Default::default(),
        type_ref: Some(ret.to_string()),
        params: params
            .iter()
            .map(|(n, ty, va)| ParamSummary {
                name: (!n.is_empty()).then(|| SmolStr::new(*n)),
                type_ref: (*ty).to_string(),
                is_varargs: *va,
                decl_nullability: None,
            })
            .collect(),
        is_varargs: params.last().is_some_and(|(_, _, va)| *va),
    }
}

#[test]
fn visibility_is_final_and_deprecated_lowering_across_declarations() {
    let src = "\
package com.example;

@Deprecated
public class Outer {
    private int privField;
    protected final String protField = \"\";
    int pkgField;
    public static final int PUB_CONST = 1;

    @java.lang.Deprecated
    protected void protMethod() {}

    private static class PrivNested {}
    public interface Iface {
        int CONST = 42;
        void api();
        default void def() {}
        private void helper() {}
        class NestedInIface {}
    }
    @interface Anno {
        String value();
        class NestedInAnno {}
    }
    enum Color {
        @Deprecated RED;
        Color() {}
        public void paint() {}
    }
    record Point(int x, @Deprecated int y) {}
}
";
    let (db, fid) = db_with(src);
    let tree = db.file_item_tree(fid);

    let (_, outer) = tree.find_type_by_fqn("com.example.Outer").unwrap();
    assert_eq!(outer.visibility, Visibility::Public);
    assert!(outer.is_deprecated);

    let member = |ty: &crate::TypeItem, name: &str| {
        ty.members
            .iter()
            .map(|&id| &tree.members[id])
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("missing member {name}"))
    };

    assert_eq!(member(outer, "privField").visibility, Visibility::Private);
    assert!(!member(outer, "privField").is_final);
    assert_eq!(member(outer, "protField").visibility, Visibility::Protected);
    assert!(member(outer, "protField").is_final);
    assert_eq!(
        member(outer, "pkgField").visibility,
        Visibility::PackagePrivate
    );
    assert_eq!(member(outer, "PUB_CONST").visibility, Visibility::Public);
    assert!(member(outer, "PUB_CONST").is_final);
    let prot_m = member(outer, "protMethod");
    assert_eq!(prot_m.visibility, Visibility::Protected);
    assert!(prot_m.is_deprecated);

    let (_, priv_nested) = tree
        .find_type_by_fqn("com.example.Outer.PrivNested")
        .unwrap();
    assert_eq!(priv_nested.visibility, Visibility::Private);

    let (_, iface) = tree.find_type_by_fqn("com.example.Outer.Iface").unwrap();
    assert_eq!(iface.visibility, Visibility::Public);
    assert_eq!(member(iface, "CONST").visibility, Visibility::Public);
    assert!(member(iface, "CONST").is_final);
    assert_eq!(member(iface, "api").visibility, Visibility::Public);
    assert_eq!(member(iface, "def").visibility, Visibility::Public);
    assert_eq!(member(iface, "helper").visibility, Visibility::Private);

    let (_, nested_in_iface) = tree
        .find_type_by_fqn("com.example.Outer.Iface.NestedInIface")
        .unwrap();
    assert_eq!(nested_in_iface.visibility, Visibility::Public);

    let (_, anno) = tree.find_type_by_fqn("com.example.Outer.Anno").unwrap();
    assert_eq!(anno.visibility, Visibility::PackagePrivate);
    assert_eq!(member(anno, "value").visibility, Visibility::Public);
    let (_, nested_in_anno) = tree
        .find_type_by_fqn("com.example.Outer.Anno.NestedInAnno")
        .unwrap();
    assert_eq!(nested_in_anno.visibility, Visibility::Public);

    let (_, color) = tree.find_type_by_fqn("com.example.Outer.Color").unwrap();
    assert_eq!(color.visibility, Visibility::PackagePrivate);
    let red = member(color, "RED");
    assert_eq!(red.visibility, Visibility::Public);
    assert!(red.is_final);
    assert!(red.is_deprecated);
    let enum_ctor = color
        .members
        .iter()
        .map(|&id| &tree.members[id])
        .find(|m| m.kind == MemberKind::Constructor)
        .unwrap();
    assert_eq!(enum_ctor.visibility, Visibility::Private);

    let (_, point) = tree.find_type_by_fqn("com.example.Outer.Point").unwrap();
    assert_eq!(member(point, "x").visibility, Visibility::Public);
    assert!(member(point, "x").is_final);
    assert!(!member(point, "x").is_deprecated);
    assert_eq!(member(point, "y").visibility, Visibility::Public);
    assert!(member(point, "y").is_final);
    assert!(member(point, "y").is_deprecated);

    // Compact source file (JEP 512)
    let compact = "int count = 1;\nvoid main() {}\n";
    let (cdb, cfid) = db_with(compact);
    let ctree = cdb.file_item_tree(cfid);
    for &mid in &ctree.top_level_members {
        assert_eq!(ctree.members[mid].visibility, Visibility::PackagePrivate);
    }
}

#[test]
fn classfile_decodes_final_and_deprecated_flags() {
    let mut cp = ConstantPool::default();
    let this_cls = cp.add_class("com/example/Bin").unwrap();
    let super_cls = cp.add_class("java/lang/Object").unwrap();
    let dep_attr = cp.add_utf8("Deprecated").unwrap();
    let rva_attr = cp.add_utf8("RuntimeVisibleAnnotations").unwrap();
    let dep_ann = cp.add_utf8("Ljava/lang/Deprecated;").unwrap();
    let fname = cp.add_utf8("CONST").unwrap();
    let fdesc = cp.add_utf8("I").unwrap();
    let mname = cp.add_utf8("oldApi").unwrap();
    let mdesc = cp.add_utf8("()V").unwrap();

    let cf = ClassFile {
        version: JAVA_21,
        access_flags: ClassAccessFlags::PUBLIC | ClassAccessFlags::SUPER,
        this_class: this_cls,
        super_class: super_cls,
        fields: vec![Field {
            access_flags: FieldAccessFlags::PUBLIC
                | FieldAccessFlags::STATIC
                | FieldAccessFlags::FINAL,
            name_index: fname,
            descriptor_index: fdesc,
            field_type: FieldType::Base(BaseType::Int),
            attributes: vec![Attribute::Deprecated {
                name_index: dep_attr,
            }],
        }],
        methods: vec![Method {
            access_flags: MethodAccessFlags::PUBLIC | MethodAccessFlags::FINAL,
            name_index: mname,
            descriptor_index: mdesc,
            attributes: vec![Attribute::RuntimeVisibleAnnotations {
                name_index: rva_attr,
                annotations: vec![Annotation {
                    type_index: dep_ann,
                    elements: Vec::new(),
                }],
            }],
        }],
        attributes: vec![Attribute::Deprecated {
            name_index: dep_attr,
        }],
        constant_pool: cp,
        ..Default::default()
    };
    let mut bytes = Vec::new();
    cf.to_bytes(&mut bytes).unwrap();
    let Some(crate::ParsedClassfile::Type(bin)) = crate::parse_class_bytes(
        &bytes,
        BinaryOrigin::Jar {
            label: "test.jar".into(),
        },
    )
    .unwrap() else {
        panic!("expected ParsedClassfile::Type");
    };
    assert!(bin.is_deprecated);
    let field = bin.members.iter().find(|m| m.name == "CONST").unwrap();
    assert!(field.is_final);
    assert!(field.is_deprecated);
    let method = bin.members.iter().find(|m| m.name == "oldApi").unwrap();
    assert!(method.is_final);
    assert!(method.is_deprecated);
}

#[test]
fn jls_6_6_access_ctx_nestmates_protected_and_cross_package() {
    let base_src = "\
package p1;
public class Base {
    public int pubField;
    protected int protField;
    int pkgField;
    private int privField;
    protected static int protStatic;
    private static class PrivInner {}
    public class NestSibling {
        void test() {
            /*nest*/
        }
    }
}
class PkgOnly {}
";
    let same_pkg_src = "\
package p1;
public class SamePkg {
    void test() {
        /*same_pkg*/
    }
}
";
    let sub_src = "\
package p2;
import p1.Base;
public class Sub extends Base {
    void test(Base baseArg, Sub subArg) {
        /*sub*/
    }
}
";
    let other_src = "\
package p2;
import p1.Base;
public class Unrelated {
    void test() {
        /*other*/
    }
}
";
    let db = db_with_files(&[
        (1, base_src),
        (2, same_pkg_src),
        (3, sub_src),
        (4, other_src),
    ]);
    let base_tree = db.file_item_tree(FileId(1));
    let (_, base_ty) = base_tree.find_type_by_fqn("p1.Base").unwrap();
    let (priv_inner_id, _) = base_tree.find_type_by_fqn("p1.Base.PrivInner").unwrap();
    let (pkg_only_id, _) = base_tree.find_type_by_fqn("p1.PkgOnly").unwrap();

    let nest_ctx = AccessCtx::for_offset(&db, FileId(1), cursor(base_src, "/*nest*/"));
    let nest_scope = VisibleScope::for_file(&db, FileId(1));
    // Nestmate sees Base's private members and private nested class
    assert!(nest_ctx.is_member_accessible(
        &db,
        &nest_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Private,
        false,
        None,
    ));
    assert!(nest_ctx.is_workspace_type_accessible(&db, &nest_scope, FileId(1), priv_inner_id));

    let same_ctx = AccessCtx::for_offset(&db, FileId(2), cursor(same_pkg_src, "/*same_pkg*/"));
    let same_scope = VisibleScope::for_file(&db, FileId(2));
    assert!(same_ctx.is_workspace_type_accessible(&db, &same_scope, FileId(1), pkg_only_id));
    assert!(!same_ctx.is_workspace_type_accessible(&db, &same_scope, FileId(1), priv_inner_id));
    assert!(same_ctx.is_member_accessible(
        &db,
        &same_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::PackagePrivate,
        false,
        None,
    ));
    assert!(!same_ctx.is_member_accessible(
        &db,
        &same_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Private,
        false,
        None,
    ));

    let sub_ctx = AccessCtx::for_offset(&db, FileId(3), cursor(sub_src, "/*sub*/"));
    let sub_scope = VisibleScope::for_file(&db, FileId(3));
    let base_recv = Ty::raw_class("p1.Base");
    let sub_recv = Ty::raw_class("p2.Sub");
    // Protected static accessible without receiver restriction
    assert!(sub_ctx.is_member_accessible(
        &db,
        &sub_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Protected,
        true,
        None,
    ));
    // Protected instance accessible on `this`/`Sub`, rejected on `Base` receiver (JLS §6.6.2)
    assert!(sub_ctx.is_member_accessible(
        &db,
        &sub_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Protected,
        false,
        Some(&sub_recv),
    ));
    assert!(!sub_ctx.is_member_accessible(
        &db,
        &sub_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Protected,
        false,
        Some(&base_recv),
    ));
    // PackagePrivate rejected cross-package
    assert!(!sub_ctx.is_member_accessible(
        &db,
        &sub_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::PackagePrivate,
        false,
        None,
    ));

    let other_ctx = AccessCtx::for_offset(&db, FileId(4), cursor(other_src, "/*other*/"));
    let other_scope = VisibleScope::for_file(&db, FileId(4));
    assert!(!other_ctx.is_workspace_type_accessible(&db, &other_scope, FileId(1), pkg_only_id));
    assert!(!other_ctx.is_member_accessible(
        &db,
        &other_scope,
        "p1.Base",
        "p1",
        None,
        Some("p1.Base"),
        Visibility::Protected,
        false,
        Some(&sub_recv),
    ));
    let _ = base_ty;
}

#[test]
fn match_identifier_prefix_case_and_camelcase() {
    assert_eq!(
        match_identifier("", "HashSet"),
        Some(MatchScore::ExactPrefix)
    );
    assert_eq!(
        match_identifier("HashSe", "HashSet"),
        Some(MatchScore::ExactPrefix)
    );
    assert_eq!(
        match_identifier("hashse", "HashSet"),
        Some(MatchScore::CaseInsensitivePrefix)
    );
    assert_eq!(
        match_identifier("HSet", "HashSet"),
        Some(MatchScore::CamelCaseHump)
    );
    assert_eq!(
        match_identifier("HS", "HashSet"),
        Some(MatchScore::CamelCaseHump)
    );
    assert_eq!(
        match_identifier("ArrLi", "ArrayList"),
        Some(MatchScore::CamelCaseHump)
    );
    assert_eq!(
        match_identifier("CHM", "ConcurrentHashMap"),
        Some(MatchScore::CamelCaseHump)
    );
    assert_eq!(
        match_identifier("cHM", "concurrentHashMap"),
        Some(MatchScore::CamelCaseHump)
    );
    assert_eq!(match_identifier("HSet", "hashSet"), None);
    assert_eq!(match_identifier("XYZ", "HashSet"), None);
    assert_eq!(match_identifier("Alist", "ArrayList"), None);
}

#[test]
fn visible_scope_matching_types_isolation_jpms_and_mrjar() {
    let mut db = RootDatabase::default();
    let mod_app = ModuleId(0);
    let mod_lib = ModuleId(1);
    let f_app_main = FileId(1);
    let f_app_test = FileId(2);
    let f_lib_main = FileId(3);
    let f_lib_overlay = FileId(4);
    let f_lib_test = FileId(5);

    db.set_file_text(
        f_app_main,
        Arc::new("module app { requires java.base; requires lib; }\n".into()),
    );
    db.set_file_text(
        f_app_test,
        Arc::new("package app.test; public class AppTestHelper {}\n".into()),
    );
    db.set_file_text(
        f_lib_main,
        Arc::new("package lib.pub; public class LibWidget {}\n".into()),
    );
    db.set_file_text(
        f_lib_overlay,
        Arc::new(
            "package lib.pub; public class LibWidget { public static class Nested {} }\n".into(),
        ),
    );
    db.set_file_text(
        f_lib_test,
        Arc::new("package lib.test; public class LibTestSecret {}\n".into()),
    );
    let f_lib_modinfo = FileId(6);
    db.set_file_text(
        f_lib_modinfo,
        Arc::new("module lib { exports lib.pub; }\n".into()),
    );
    let f_app_user = FileId(7);
    db.set_file_text(
        f_app_user,
        Arc::new("package app; public class AppMain {}\n".into()),
    );

    for fid in [
        f_app_main,
        f_app_test,
        f_lib_main,
        f_lib_overlay,
        f_lib_test,
        f_lib_modinfo,
        f_app_user,
    ] {
        db.set_file_language_level(fid, LanguageLevel::latest());
    }

    db.set_workspace_modules(vec![
        (mod_app, Arc::new(vec![f_app_main, f_app_user, f_app_test])),
        (
            mod_lib,
            Arc::new(vec![f_lib_modinfo, f_lib_main, f_lib_overlay, f_lib_test]),
        ),
    ]);

    let mut graph = ModuleGraphData::default();
    graph.modules.insert(
        mod_app,
        ModuleScopeConfig {
            id: mod_app,
            base_release: Release::new(21),
            test_release: Release::new(21),
            dependencies: vec![ModuleDependency::Module {
                target: ModuleTarget::Workspace(mod_lib),
                scope: RootScope::Main,
                exported: false,
            }],
        },
    );
    graph.modules.insert(
        mod_lib,
        ModuleScopeConfig {
            id: mod_lib,
            base_release: Release::new(21),
            test_release: Release::new(21),
            dependencies: vec![],
        },
    );
    for (fid, mid, scope, ov) in [
        (f_app_main, mod_app, RootScope::Main, None),
        (f_app_user, mod_app, RootScope::Main, None),
        (f_app_test, mod_app, RootScope::Test, None),
        (f_lib_modinfo, mod_lib, RootScope::Main, None),
        (f_lib_main, mod_lib, RootScope::Main, None),
        (
            f_lib_overlay,
            mod_lib,
            RootScope::Main,
            Some(Release::new(21)),
        ),
        (f_lib_test, mod_lib, RootScope::Test, None),
    ] {
        graph.file_origins.insert(
            fid,
            FileOrigin {
                module_id: mid,
                scope,
                release_override: ov,
            },
        );
    }
    db.set_workspace_module_graph(Arc::new(graph));

    let mut cp = ClasspathIndex::default();
    let java_base = BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.base")),
    };
    cp.insert_module(BinaryModuleInfo {
        name: SmolStr::new("java.base"),
        nullness_scope: NullnessScope::Inherited,
        exports: vec!["java.lang".into(), "java.util".into()],
        requires_transitive: vec![],
    });
    cp.insert_module(BinaryModuleInfo {
        name: SmolStr::new("java.sql"),
        nullness_scope: NullnessScope::Inherited,
        exports: vec!["java.sql".into()],
        requires_transitive: vec![],
    });
    cp.insert_type(bin_cls(
        "java.util.HashSet",
        TypeKind::Class,
        &["E"],
        Some("java.lang.Object"),
        &[],
        vec![],
        java_base.clone(),
    ));
    cp.insert_type(bin_cls(
        "jdk.internal.misc.Unsafe",
        TypeKind::Class,
        &[],
        Some("java.lang.Object"),
        &[],
        vec![],
        java_base,
    ));
    cp.finalize();
    db.set_classpath_index(Arc::new(cp));

    let scope = VisibleScope::for_file(&db, f_app_user);
    let app_tree = db.file_item_tree(f_app_user);

    // Main file must NOT see AppTestHelper or LibTestSecret
    let (test_hits, _) = scope.matching_visible_types(&db, &app_tree, "Test", 50);
    assert!(test_hits.is_empty());

    // Main file must NOT see unexported jdk.internal.misc.Unsafe
    let (unsafe_hits, _) = scope.matching_visible_types(&db, &app_tree, "Unsafe", 50);
    assert!(unsafe_hits.is_empty());

    // Main file sees HashSet via CamelCase "HSet"
    let (hs_hits, _) = scope.matching_visible_types(&db, &app_tree, "HSet", 50);
    assert_eq!(hs_hits.len(), 1);
    assert_eq!(hs_hits[0].0.fqn(), "java.util.HashSet");
    assert_eq!(hs_hits[0].1, MatchScore::CamelCaseHump);

    // MR-JAR overlay deduplication: LibWidget appears exactly once, pointing to f_lib_overlay
    let (lib_hits, _) = scope.matching_visible_types(&db, &app_tree, "LibWidget", 50);
    assert_eq!(lib_hits.len(), 1);
    assert!(matches!(
        &lib_hits[0].0,
        VisibleTypeOrigin::Workspace { file_id, fqn, .. }
        if *file_id == f_lib_overlay && fqn == "lib.pub.LibWidget"
    ));

    // Subpackages & types
    let (subpkgs, direct_types) = scope.visible_subpackages_and_types(&db, &app_tree, "java");
    assert!(subpkgs.contains("util"));
    assert!(!subpkgs.contains("sql"));
    assert!(direct_types.is_empty());

    let (util_sub, util_types) = scope.visible_subpackages_and_types(&db, &app_tree, "java.util");
    assert!(util_sub.is_empty());
    assert_eq!(util_types.len(), 1);
    assert_eq!(util_types[0].fqn(), "java.util.HashSet");

    // JPMS modules & own packages
    let mods = scope.visible_jpms_modules();
    assert!(mods.contains("java.base"));
    assert!(mods.contains("lib"));
    assert!(!mods.contains("java.sql"));

    let own_pkgs = scope.own_module_packages(&app_tree);
    assert!(own_pkgs.contains("app"));
    assert!(!own_pkgs.contains("lib.pub"));
}

#[test]
fn salsa_early_cutoff_preserved_with_visibility_and_simple_name_index() {
    let initial = "\
package p;
public class Alpha {
    private int work() { return 1; }
}
";
    let edited = "\
package p;
public class Alpha {
    private int work() {
        int a = 1;
        int b = 2;
        return a + b;
    }
}
";
    let (mut db, fid) = db_with(initial);
    let tree_before = db.file_item_tree(fid);
    let mod_before = db.module_index(ModuleId(0));
    let ws_before = db.workspace_index();

    db.set_file_text(fid, Arc::new(edited.to_string()));
    let tree_after = db.file_item_tree(fid);
    let mod_after = db.module_index(ModuleId(0));
    let ws_after = db.workspace_index();

    assert_eq!(tree_before, tree_after);
    assert!(Arc::ptr_eq(&mod_before, &mod_after));
    assert!(Arc::ptr_eq(&ws_before, &ws_after));
}

#[test]
fn expected_type_and_score_at_various_cursor_sites() {
    let src = "\
package p;
interface Fn { int apply(String s); }
class Helper {
    static void take(int a, String b) {}
}
public class Demo {
    int f(String s) {
        int a = /*var_init*/;
        String b = \"\";
        b = /*assign*/;
        Helper.take(1, /*call_arg*/);
        if (/*cond*/) {}
        Fn fn = x -> /*lambda_ret*/;
        return /*ret*/;
    }
    void bad() {
        throw /*throw_pos*/;
    }
}
";
    let (db, fid) = db_with(src);
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*var_init*/")),
        Some(Ty::Primitive(PrimitiveType::Int))
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*assign*/")),
        Some(Ty::string())
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*call_arg*/")),
        Some(Ty::string())
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*cond*/")),
        Some(Ty::Primitive(PrimitiveType::Boolean))
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*lambda_ret*/")),
        Some(Ty::Primitive(PrimitiveType::Int))
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*ret*/")),
        Some(Ty::Primitive(PrimitiveType::Int))
    );
    assert_eq!(
        expected_type_at_offset(&db, fid, cursor(src, "/*throw_pos*/")),
        Some(Ty::raw_class("java.lang.Throwable"))
    );

    let int_ty = Ty::Primitive(PrimitiveType::Int);
    let long_ty = Ty::Primitive(PrimitiveType::Long);
    let str_ty = Ty::string();
    assert_eq!(
        score_expected_type(&db, fid, &int_ty, Some(&int_ty)),
        TypeMatchScore::Exact
    );
    assert_eq!(
        score_expected_type(&db, fid, &int_ty, Some(&long_ty)),
        TypeMatchScore::Assignable
    );
    assert_eq!(
        score_expected_type(&db, fid, &str_ty, Some(&int_ty)),
        TypeMatchScore::Neutral
    );
}

#[test]
fn dot_method_ref_and_static_import_candidates() {
    let src = "\
package p;
import org.jspecify.annotations.NullMarked;
import org.jspecify.annotations.Nullable;

@NullMarked
class User {
    public String getName() { return \"\"; }
    private void secret() {}
    public static User create() { return new User(); }
    public static class Builder {}
}
class Box<T> {
    public T getValue() { return null; }
}
public class Caller {
    void test(Box<@Nullable User> box, String[] arr) {
        /*dot_box*/box.getValue().;
        /*dot_arr*/arr.;
        /*dot_type*/User.;
        /*mref_type*/User::;
        /*mref_expr*/box::;
    }
}
";
    let (mut db, fid) = db_with(src);
    let mut cp = ClasspathIndex::default();
    let jdk = BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.base")),
    };
    cp.insert_type(bin_cls(
        "java.lang.Object",
        TypeKind::Class,
        &[],
        None,
        &[],
        vec![
            bin_method(
                "java.lang.Object",
                "toString",
                true,
                false,
                false,
                false,
                "java.lang.String",
                &[],
            ),
            bin_method(
                "java.lang.Object",
                "clone",
                false,
                false,
                false,
                false,
                "java.lang.Object",
                &[],
            ),
        ],
        jdk,
    ));
    cp.finalize();
    db.set_classpath_index(Arc::new(cp));

    let root = db.syntax_tree(fid);
    let recv_at = |marker: &str| {
        let off = syntax::TextSize::from(cursor(src, marker));
        let tok = root.token_at_offset(off).right_biased().unwrap();
        tok.parent_ancestors()
            .find(|n| matches!(n.kind(), FIELD_ACCESS_EXPR | METHOD_REF_EXPR))
            .unwrap()
            .children()
            .next()
            .unwrap()
    };

    let box_res = collect_dot_candidates(
        &db,
        fid,
        &recv_at("/*dot_box*/"),
        cursor(src, "box.getValue()."),
    );
    assert!(matches!(
        box_res.receiver_kind,
        Some(DotReceiverKind::Value(_))
    ));
    assert!(box_res
        .members
        .iter()
        .any(|m| m.name == "getName" && m.inheritance_depth == 0));
    assert!(!box_res.members.iter().any(|m| m.name == "secret"));
    let to_str = box_res
        .members
        .iter()
        .find(|m| m.name == "toString")
        .unwrap();
    assert!(to_str.is_java_lang_object);
    assert!(to_str.inheritance_depth > 0);
    if let Some(DotReceiverKind::Value(ty)) = &box_res.receiver_kind {
        assert_eq!(ty.nullability(), Nullability::Nullable);
    }

    let arr_res = collect_dot_candidates(&db, fid, &recv_at("/*dot_arr*/"), cursor(src, "arr."));
    assert!(arr_res
        .members
        .iter()
        .any(|m| m.name == "length" && m.ty == Ty::Primitive(PrimitiveType::Int)));
    assert!(arr_res
        .members
        .iter()
        .any(|m| m.name == "clone" && matches!(m.ty, Ty::Array { .. })));

    let type_res = collect_dot_candidates(&db, fid, &recv_at("/*dot_type*/"), cursor(src, "User."));
    assert!(matches!(
        type_res.receiver_kind,
        Some(DotReceiverKind::Type(_))
    ));
    assert!(type_res
        .members
        .iter()
        .any(|m| m.name == "create" && m.is_static));
    assert!(type_res
        .members
        .iter()
        .any(|m| m.name == "Builder" && matches!(m.kind, CompletionMemberKind::NestedType(_))));
    assert!(type_res
        .members
        .iter()
        .any(|m| m.name == "class" && m.kind == CompletionMemberKind::ClassLiteral));
    assert!(!type_res.members.iter().any(|m| m.name == "getName"));

    let mref_type =
        collect_method_ref_candidates(&db, fid, &recv_at("/*mref_type*/"), cursor(src, "User::"));
    assert!(mref_type.is_type_qualifier);
    assert!(mref_type.offers_new);
    assert!(mref_type.methods.iter().any(|m| m.name == "getName"));
    assert!(mref_type.methods.iter().any(|m| m.name == "create"));

    let mref_expr =
        collect_method_ref_candidates(&db, fid, &recv_at("/*mref_expr*/"), cursor(src, "box::"));
    assert!(!mref_expr.is_type_qualifier);
    assert!(!mref_expr.offers_new);
    assert!(mref_expr.methods.iter().any(|m| m.name == "getValue"));

    let static_imp =
        collect_static_import_path_candidates(&db, fid, "p.User", cursor(src, "/*dot_type*/"));
    assert!(static_imp.members.iter().any(|m| m.name == "create"));
    assert!(static_imp.members.iter().any(|m| m.name == "Builder"));
}

#[test]
fn lexical_locals_enclosing_members_and_override_candidates() {
    let src = "\
package p;
interface Handler<T> {
    void handle(T item);
    default void helper() {}
}
abstract class Base<T> implements Handler<T> {
    public int priority() { return 0; }
    public final void locked() {}
    public void helper() {}
}
class User {}
public class Impl extends Base<User> {
    private int fieldVal;
    void m(int paramA) {
        String x = \"outer\";
        {
            int x = 1;
            if (x > 0) {
                /*scope*/
            }
            int later = 2;
        }
    }
    void anonTest() {
        Handler<User> h = new Handler<User>() {
            /*anon_body*/
        };
    }
    /*class_body*/
}
";
    let (db, fid) = db_with(src);
    let locals = collect_lexical_locals(&db, fid, cursor(src, "/*scope*/"));
    // Shadowing: inner `int x` shadows outer `String x`
    let xs: Vec<_> = locals.iter().filter(|l| l.name == "x").collect();
    assert_eq!(xs.len(), 1);
    assert_eq!(xs[0].ty, Ty::Primitive(PrimitiveType::Int));
    // Forward decl `later` excluded
    assert!(!locals.iter().any(|l| l.name == "later"));
    // Outer param included with larger depth
    assert!(locals
        .iter()
        .any(|l| l.name == "paramA" && l.lexical_depth > xs[0].lexical_depth));

    let enc = collect_enclosing_and_static_import_members(&db, fid, cursor(src, "/*scope*/"));
    assert!(enc
        .enclosing_members
        .iter()
        .any(|m| m.name == "fieldVal" && m.inheritance_depth == 0));
    assert!(enc
        .enclosing_members
        .iter()
        .any(|m| m.name == "priority" && m.inheritance_depth > 0));

    let in_scope_types = collect_in_scope_types(&db, fid, cursor(src, "/*scope*/"));
    assert!(in_scope_types.iter().any(|t| t.simple_name == "User"));
    assert!(in_scope_types.iter().any(|t| t.simple_name == "Impl"));

    let root = db.syntax_tree(fid);
    let class_body = root
        .token_at_offset(syntax::TextSize::from(cursor(src, "/*class_body*/")))
        .right_biased()
        .unwrap()
        .parent_ancestors()
        .find(|n| n.kind() == CLASS_BODY)
        .unwrap();
    let overrides = collect_override_candidates(&db, fid, &class_body);
    let handle = overrides.iter().find(|o| o.name == "handle").unwrap();
    assert!(handle.must_implement);
    assert_eq!(handle.params.len(), 1);
    assert_eq!(handle.params[0].1, Ty::raw_class("p.User"));
    let helper = overrides.iter().find(|o| o.name == "helper").unwrap();
    // Implemented in concrete superclass Base -> must_implement == false
    assert!(!helper.must_implement);
    // `locked()` is final -> excluded
    assert!(!overrides.iter().any(|o| o.name == "locked"));

    let anon_body = root
        .token_at_offset(syntax::TextSize::from(cursor(src, "/*anon_body*/")))
        .right_biased()
        .unwrap()
        .parent_ancestors()
        .find(|n| n.kind() == CLASS_BODY)
        .unwrap();
    let anon_overrides = collect_override_candidates(&db, fid, &anon_body);
    let anon_handle = anon_overrides.iter().find(|o| o.name == "handle").unwrap();
    assert!(anon_handle.must_implement);
    assert_eq!(anon_handle.params[0].1, Ty::raw_class("p.User"));
}

#[test]
fn dot_super_outer_this_package_and_override_dedup() {
    let src = "\
package p;
interface Greeter {
    void abstractGreet();
    default String defaultGreet() { return \"hi\"; }
}
class Parent {
    public String work(int a) { return \"\"; }
    public String work(String s) { return s; }
    private void hidden() {}
}
public class Child extends Parent implements Greeter {
    public String work(int a) { return \"child\"; }
    public void abstractGreet() {}
    void childRun() {
        /*sup*/super.;
    }
    class Inner {
        void run() {
            /*iface_sup*/Greeter.super.;
            /*outer*/Child.;
            /*pkg*/java.util.;
        }
    }
}
";
    let (mut db, fid) = db_with(src);
    let mut cp = ClasspathIndex::default();
    cp.insert_type(bin_cls(
        "java.util.List",
        TypeKind::Interface,
        &["E"],
        Some("java.lang.Object"),
        &[],
        vec![],
        BinaryOrigin::Jdk {
            module_name: Some(SmolStr::new("java.base")),
        },
    ));
    cp.finalize();
    db.set_classpath_index(Arc::new(cp));

    let root = db.syntax_tree(fid);
    let recv_at = |dot_marker: &str| {
        let off = syntax::TextSize::from(cursor(src, dot_marker));
        let tok = root.token_at_offset(off).left_biased().unwrap();
        tok.parent_ancestors()
            .find(|n| n.kind() == FIELD_ACCESS_EXPR)
            .unwrap()
            .children()
            .next()
            .unwrap()
    };

    let sup_res = collect_dot_candidates(&db, fid, &recv_at("super."), cursor(src, "super."));
    assert!(matches!(
        sup_res.receiver_kind,
        Some(DotReceiverKind::Super(_))
    ));
    assert!(sup_res.members.iter().any(|m| m.name == "work"));
    assert!(!sup_res.members.iter().any(|m| m.name == "hidden"));

    let iface_sup_res = collect_dot_candidates(
        &db,
        fid,
        &recv_at("Greeter.super."),
        cursor(src, "Greeter.super."),
    );
    assert!(iface_sup_res
        .members
        .iter()
        .any(|m| m.name == "defaultGreet"));
    assert!(!iface_sup_res
        .members
        .iter()
        .any(|m| m.name == "abstractGreet"));

    let outer_res = collect_dot_candidates(&db, fid, &recv_at("Child."), cursor(src, "Child."));
    assert!(outer_res
        .members
        .iter()
        .any(|m| m.name == "this" && m.kind == CompletionMemberKind::ThisKeyword));
    assert!(outer_res
        .members
        .iter()
        .any(|m| m.name == "super" && m.kind == CompletionMemberKind::SuperKeyword));

    let pkg_res =
        collect_dot_candidates(&db, fid, &recv_at("java.util."), cursor(src, "java.util."));
    assert!(
        matches!(pkg_res.receiver_kind, Some(DotReceiverKind::Package(ref p)) if p == "java.util")
    );
    assert!(pkg_res
        .package_types
        .iter()
        .any(|t| t.fqn() == "java.util.List"));

    // Verify overload preservation + override deduplication on Child instance
    let this_expr = root
        .token_at_offset(syntax::TextSize::from(cursor(src, "/*sup*/")))
        .right_biased()
        .unwrap()
        .parent_ancestors()
        .find(|n| n.kind() == CLASS_DECL)
        .unwrap();
    let child_ty = Ty::raw_class("p.Child");
    let child_ctx = InferCtx::new(&db, fid);
    let access = AccessCtx::for_offset(&db, fid, cursor(src, "/*sup*/"));
    let child_members = collect_members_for_ty(
        &child_ctx,
        &access,
        &child_ty,
        MemberCollectOpts {
            include_instance: true,
            include_static: false,
            exclude_abstract: false,
            enforce_protected_receiver: false,
            include_nested_types: false,
        },
    );
    let work_overloads: Vec<_> = child_members.iter().filter(|m| m.name == "work").collect();
    assert_eq!(work_overloads.len(), 2);
    let work_int = work_overloads
        .iter()
        .find(|m| {
            m.params
                .first()
                .is_some_and(|p| p.ty == Ty::Primitive(PrimitiveType::Int))
        })
        .unwrap();
    assert_eq!(work_int.inheritance_depth, 0);
    let _ = this_expr;
}

#[test]
fn lexical_locals_patterns_resources_and_static_boundaries() {
    let src = "\
package p;
import static p.Statics.MAGIC;
class Statics {
    public static final int MAGIC = 7;
}
public class Scopes<T> {
    int instField;
    static int statField;
    static void staticMethod() {
        /*in_static*/
    }
    void flow(Object obj, java.util.List<String> items) {
        try (var res = new Object()) {
            for (int i = 0; i < 3; i++) {
                for (var item : items) {
                    if (obj instanceof String s) {
                        /*flow*/
                    }
                }
            }
        } catch (RuntimeException ex) {
            /*in_catch*/
        }
        boolean b = obj instanceof Integer n && /*after_amp2*/;
    }
}
";
    let (db, fid) = db_with(src);
    let flow_locals = collect_lexical_locals(&db, fid, cursor(src, "/*flow*/"));
    assert!(flow_locals
        .iter()
        .any(|l| l.name == "s" && l.kind == LocalKind::PatternVar));
    assert!(flow_locals
        .iter()
        .any(|l| l.name == "item" && l.kind == LocalKind::ForEachVar));
    assert!(flow_locals
        .iter()
        .any(|l| l.name == "i" && l.kind == LocalKind::LocalVar));
    assert!(flow_locals
        .iter()
        .any(|l| l.name == "res" && l.kind == LocalKind::ResourceVar));

    let catch_locals = collect_lexical_locals(&db, fid, cursor(src, "/*in_catch*/"));
    assert!(catch_locals
        .iter()
        .any(|l| l.name == "ex" && l.kind == LocalKind::CatchParam));
    assert!(!catch_locals.iter().any(|l| l.name == "res"));

    let amp_locals = collect_lexical_locals(&db, fid, cursor(src, "/*after_amp2*/"));
    assert!(amp_locals
        .iter()
        .any(|l| l.name == "n" && l.kind == LocalKind::PatternVar));

    let static_enc =
        collect_enclosing_and_static_import_members(&db, fid, cursor(src, "/*in_static*/"));
    assert!(static_enc
        .enclosing_members
        .iter()
        .any(|m| m.name == "statField"));
    assert!(!static_enc
        .enclosing_members
        .iter()
        .any(|m| m.name == "instField"));
    assert!(static_enc
        .static_imported_members
        .iter()
        .any(|m| m.name == "MAGIC"));

    let static_types = collect_in_scope_types(&db, fid, cursor(src, "/*in_static*/"));
    assert!(!static_types.iter().any(|t| t.simple_name == "T"));

    let flow_types = collect_in_scope_types(&db, fid, cursor(src, "/*flow*/"));
    assert!(flow_types
        .iter()
        .any(|t| t.simple_name == "T" && t.origin == InScopeTypeOrigin::TypeParam));
}

#[test]
fn flow_scoped_pattern_completion_across_flat_and_chain() {
    let src = "\
class FlatAndPatterns {
    void test(Object o1, Object o2, Object o3, Object o4) {
        boolean b = o1 instanceof String s1
            && (/*pos2*/o2 instanceof Integer i2)
            && (/*pos3*/o3 instanceof Long l3)
            && (/*pos4*/o4 instanceof Double d4)
            && /*pos5*/s1.length() + /*pos5_i*/i2 + /*pos5_l*/l3 + /*pos5_d*/d4 > 0;
        boolean unparen = o1 instanceof String us1
            && /*upos2*/o2 instanceof Integer ui2
            && /*upos3*/o3 instanceof Long ul3
            && /*upos4*/o4 instanceof Double ud4
            && /*upos5*/us1.length() + /*upos5_i*/ui2 + /*upos5_l*/ul3 + /*upos5_d*/ud4 > 0;
        boolean trailing = o1 instanceof String ts1
            && o2 instanceof Integer ti2
            && o3 instanceof Long tl3
            && o4 instanceof Double td4
            && /*trailing*/;
    }
}
";
    let (db, fid) = db_with(src);
    let names_at = |marker: &str| -> Vec<String> {
        collect_lexical_locals(&db, fid, cursor(src, marker))
            .into_iter()
            .filter(|l| l.kind == LocalKind::PatternVar)
            .map(|l| l.name.to_string())
            .collect()
    };

    let at2 = names_at("/*pos2*/");
    assert!(at2.contains(&"s1".to_string()), "got {at2:?}");

    let at3 = names_at("/*pos3*/");
    assert!(
        at3.contains(&"s1".to_string()) && at3.contains(&"i2".to_string()),
        "got {at3:?}"
    );

    let at4 = names_at("/*pos4*/");
    assert!(
        at4.contains(&"s1".to_string())
            && at4.contains(&"i2".to_string())
            && at4.contains(&"l3".to_string()),
        "got {at4:?}"
    );

    for m in ["/*pos5*/", "/*pos5_i*/", "/*pos5_l*/", "/*pos5_d*/"] {
        let at5 = names_at(m);
        for expected in ["s1", "i2", "l3", "d4"] {
            assert!(
                at5.contains(&expected.to_string()),
                "missing {expected} at {m}: {at5:?}"
            );
        }
    }

    let at_trailing = names_at("/*trailing*/");
    for expected in ["ts1", "ti2", "tl3", "td4"] {
        assert!(
            at_trailing.contains(&expected.to_string()),
            "missing {expected} at trailing: {at_trailing:?}"
        );
    }

    let u2 = names_at("/*upos2*/");
    assert!(u2.contains(&"us1".to_string()), "got {u2:?}");
    for future in ["ui2", "ul3", "ud4"] {
        assert!(
            !u2.contains(&future.to_string()),
            "later pattern {future} leaked into /*upos2*/: {u2:?}"
        );
    }
    let u3 = names_at("/*upos3*/");
    assert!(
        u3.contains(&"us1".to_string()) && u3.contains(&"ui2".to_string()),
        "got {u3:?}"
    );
    let u4 = names_at("/*upos4*/");
    assert!(
        u4.contains(&"us1".to_string())
            && u4.contains(&"ui2".to_string())
            && u4.contains(&"ul3".to_string()),
        "got {u4:?}"
    );
    for m in ["/*upos5*/", "/*upos5_i*/", "/*upos5_l*/", "/*upos5_d*/"] {
        let u5 = names_at(m);
        for expected in ["us1", "ui2", "ul3", "ud4"] {
            assert!(
                u5.contains(&expected.to_string()),
                "missing {expected} at {m}: {u5:?}"
            );
        }
    }
}

#[test]
fn visible_scope_sorts_before_truncation_and_marks_truncated() {
    let mut db = RootDatabase::default();
    let mut cp = ClasspathIndex::default();
    let jdk = BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.base")),
    };
    cp.insert_type(bin_cls(
        "java.util.HashMap",
        TypeKind::Class,
        &[],
        None,
        &[],
        vec![],
        jdk.clone(),
    ));
    cp.insert_type(bin_cls(
        "java.util.HashSet",
        TypeKind::Class,
        &[],
        None,
        &[],
        vec![],
        jdk.clone(),
    ));
    cp.insert_type(bin_cls(
        "java.util.hashTool",
        TypeKind::Class,
        &[],
        None,
        &[],
        vec![],
        jdk,
    ));
    cp.finalize();
    db.set_classpath_index(Arc::new(cp));
    let fid = FileId(1);
    db.set_file_text(fid, Arc::new("class A {}".into()));
    db.set_file_language_level(fid, LanguageLevel::latest());
    db.set_workspace_files(Arc::new(vec![fid]));

    let scope = VisibleScope::for_file(&db, fid);
    let tree = db.file_item_tree(fid);
    let (hits, truncated) = scope.matching_visible_types(&db, &tree, "Hash", 2);
    assert!(truncated);
    assert_eq!(hits.len(), 2);
    // ExactPrefix ("HashMap", "HashSet") must sort ahead of CaseInsensitivePrefix ("hashTool")
    assert_eq!(hits[0].0.simple_name(), "HashMap");
    assert_eq!(hits[0].1, MatchScore::ExactPrefix);
    assert_eq!(hits[1].0.simple_name(), "HashSet");
    assert_eq!(hits[1].1, MatchScore::ExactPrefix);
}
