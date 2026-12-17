use hir::{
    BinaryMemberSymbol, BinaryOrigin, BinaryTarget, BinaryTypeSymbol, ClasspathIndex, MemberKind,
    ParamSummary, SmolStr, TypeKind,
};
use syntax::TextRange;

use super::*;

fn slice(text: &str, range: TextRange) -> &str {
    &text[usize::from(range.start())..usize::from(range.end())]
}

fn jdk_origin() -> BinaryOrigin {
    BinaryOrigin::Jdk {
        module_name: Some(SmolStr::new("java.base")),
    }
}

fn build_rich_index() -> ClasspathIndex {
    let mut idx = ClasspathIndex::default();
    let origin = jdk_origin();

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Map"),
        qualified_name: "java.util.Map".to_string(),
        internal_name: "java/util/Map".to_string(),
        package: "java.util".to_string(),
        enclosing_type: None,
        kind: TypeKind::Interface,
        identity: hir::TypeIdentity::Unspecified,
        is_public: true,
        is_static: false,
        is_final: false,
        is_abstract: true,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![SmolStr::new("K"), SmolStr::new("V")],
        type_param_bounds: Default::default(),
        super_class: Some("java.lang.Object".to_string()),
        super_class_generic: None,
        interfaces: vec!["java.io.Serializable".to_string()],
        interfaces_generic: vec![],
        permitted_subclasses: vec![],
        members: vec![
            BinaryMemberSymbol {
                owner_type: "java.util.Map".to_string(),
                name: SmolStr::new("size"),
                kind: MemberKind::Method,
                is_public: true,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("int".to_string()),
                params: vec![],
                is_varargs: false,
            },
            BinaryMemberSymbol {
                owner_type: "java.util.Map".to_string(),
                name: SmolStr::new("of"),
                kind: MemberKind::Method,
                is_public: true,
                is_static: true,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("java.util.Map<K, V>".to_string()),
                params: vec![ParamSummary {
                    name: Some(SmolStr::new("entries")),
                    type_ref: "java.util.Map.Entry<K, V>".to_string(),
                    is_varargs: true,
                    decl_nullability: None,
                }],
                is_varargs: true,
            },
        ],
        nested_types: vec![],
        origin: origin.clone(),
    });

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Entry"),
        qualified_name: "java.util.Map.Entry".to_string(),
        internal_name: "java/util/Map$Entry".to_string(),
        package: "java.util".to_string(),
        enclosing_type: Some("java.util.Map".to_string()),
        kind: TypeKind::Interface,
        identity: hir::TypeIdentity::Unspecified,
        is_public: true,
        is_static: true,
        is_final: false,
        is_abstract: true,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![SmolStr::new("K"), SmolStr::new("V")],
        type_param_bounds: Default::default(),
        super_class: Some("java.lang.Object".to_string()),
        super_class_generic: None,
        interfaces: vec![],
        interfaces_generic: vec![],
        permitted_subclasses: vec![],
        members: vec![BinaryMemberSymbol {
            owner_type: "java.util.Map.Entry".to_string(),
            name: SmolStr::new("getKey"),
            kind: MemberKind::Method,
            is_public: true,
            is_static: false,
            is_final: false,
            is_abstract: false,
            is_deprecated: false,
            nullness_scope: hir::NullnessScope::Inherited,
            decl_nullability: None,
            type_params: vec![],
            type_param_bounds: Default::default(),
            type_ref: Some("K".to_string()),
            params: vec![],
            is_varargs: false,
        }],
        nested_types: vec![],
        origin: origin.clone(),
    });

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Shape"),
        qualified_name: "com.example.Shape".to_string(),
        internal_name: "com/example/Shape".to_string(),
        package: "com.example".to_string(),
        enclosing_type: None,
        kind: TypeKind::Class,
        identity: hir::TypeIdentity::Unspecified,
        is_public: true,
        is_static: false,
        is_final: false,
        is_abstract: true,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![],
        type_param_bounds: Default::default(),
        super_class: Some("com.example.BaseShape".to_string()),
        super_class_generic: None,
        interfaces: vec!["java.io.Serializable".to_string()],
        interfaces_generic: vec![],
        permitted_subclasses: vec!["com.example.Circle".to_string()],
        members: vec![
            BinaryMemberSymbol {
                owner_type: "com.example.Shape".to_string(),
                name: SmolStr::new("TAG"),
                kind: MemberKind::Field,
                is_public: true,
                is_static: true,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("String".to_string()),
                params: vec![],
                is_varargs: false,
            },
            BinaryMemberSymbol {
                owner_type: "com.example.Shape".to_string(),
                name: SmolStr::new("Shape"),
                kind: MemberKind::Constructor,
                is_public: false,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: None,
                params: vec![ParamSummary {
                    name: None,
                    type_ref: "int".to_string(),
                    is_varargs: false,
                    decl_nullability: None,
                }],
                is_varargs: false,
            },
            BinaryMemberSymbol {
                owner_type: "com.example.Shape".to_string(),
                name: SmolStr::new("area"),
                kind: MemberKind::Method,
                is_public: true,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("double".to_string()),
                params: vec![],
                is_varargs: false,
            },
        ],
        nested_types: vec![],
        origin: origin.clone(),
    });

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Color"),
        qualified_name: "com.example.Color".to_string(),
        internal_name: "com/example/Color".to_string(),
        package: "com.example".to_string(),
        enclosing_type: None,
        kind: TypeKind::Enum,
        identity: hir::TypeIdentity::Identity,
        is_public: true,
        is_static: false,
        is_final: true,
        is_abstract: false,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![],
        type_param_bounds: Default::default(),
        super_class: Some("java.lang.Enum".to_string()),
        super_class_generic: None,
        interfaces: vec![],
        interfaces_generic: vec![],
        permitted_subclasses: vec![],
        members: vec![
            BinaryMemberSymbol {
                owner_type: "com.example.Color".to_string(),
                name: SmolStr::new("RED"),
                kind: MemberKind::EnumConstant,
                is_public: true,
                is_static: true,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: None,
                params: vec![],
                is_varargs: false,
            },
            BinaryMemberSymbol {
                owner_type: "com.example.Color".to_string(),
                name: SmolStr::new("BLUE"),
                kind: MemberKind::EnumConstant,
                is_public: true,
                is_static: true,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: None,
                params: vec![],
                is_varargs: false,
            },
        ],
        nested_types: vec![],
        origin: origin.clone(),
    });

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Point"),
        qualified_name: "com.example.Point".to_string(),
        internal_name: "com/example/Point".to_string(),
        package: "com.example".to_string(),
        enclosing_type: None,
        kind: TypeKind::Record,
        identity: hir::TypeIdentity::Identity,
        is_public: true,
        is_static: false,
        is_final: true,
        is_abstract: false,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![],
        type_param_bounds: Default::default(),
        super_class: Some("java.lang.Record".to_string()),
        super_class_generic: None,
        interfaces: vec!["java.io.Serializable".to_string()],
        interfaces_generic: vec![],
        permitted_subclasses: vec![],
        members: vec![
            BinaryMemberSymbol {
                owner_type: "com.example.Point".to_string(),
                name: SmolStr::new("x"),
                kind: MemberKind::RecordComponent,
                is_public: true,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("int".to_string()),
                params: vec![],
                is_varargs: false,
            },
            BinaryMemberSymbol {
                owner_type: "com.example.Point".to_string(),
                name: SmolStr::new("y"),
                kind: MemberKind::RecordComponent,
                is_public: true,
                is_static: false,
                is_final: false,
                is_abstract: false,
                is_deprecated: false,
                nullness_scope: hir::NullnessScope::Inherited,
                decl_nullability: None,
                type_params: vec![],
                type_param_bounds: Default::default(),
                type_ref: Some("int".to_string()),
                params: vec![],
                is_varargs: false,
            },
        ],
        nested_types: vec![],
        origin: origin.clone(),
    });

    idx.insert_type(BinaryTypeSymbol {
        name: SmolStr::new("Tag"),
        qualified_name: "com.example.Tag".to_string(),
        internal_name: "com/example/Tag".to_string(),
        package: "com.example".to_string(),
        enclosing_type: None,
        kind: TypeKind::Annotation,
        identity: hir::TypeIdentity::Unspecified,
        is_public: true,
        is_static: false,
        is_final: false,
        is_abstract: true,
        is_deprecated: false,
        nullness_scope: hir::NullnessScope::Inherited,
        type_params: vec![],
        type_param_bounds: Default::default(),
        super_class: Some("java.lang.Object".to_string()),
        super_class_generic: None,
        interfaces: vec!["java.lang.annotation.Annotation".to_string()],
        interfaces_generic: vec![],
        permitted_subclasses: vec![],
        members: vec![BinaryMemberSymbol {
            owner_type: "com.example.Tag".to_string(),
            name: SmolStr::new("value"),
            kind: MemberKind::Method,
            is_public: true,
            is_static: false,
            is_final: false,
            is_abstract: false,
            is_deprecated: false,
            nullness_scope: hir::NullnessScope::Inherited,
            decl_nullability: None,
            type_params: vec![],
            type_param_bounds: Default::default(),
            type_ref: Some("String".to_string()),
            params: vec![],
            is_varargs: false,
        }],
        nested_types: vec![],
        origin,
    });

    idx.finalize();
    idx
}

#[test]
fn synthesize_stub_and_locate_roundtrip_for_all_kinds() {
    let idx = build_rich_index();

    // Nested interface member (`Map.Entry.getKey`) walks up to `Map` and parses cleanly.
    let entry_get_key = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "java/util/Map$Entry".to_string(),
        qualified_name: "java.util.Map.Entry".to_string(),
        member_name: Some(SmolStr::new("getKey")),
    };
    let map_stub = synthesize_binary_stub(&idx, &entry_get_key).unwrap();
    let parse_map = syntax::parse(&map_stub);
    assert!(
        parse_map.errors().is_empty(),
        "stub had syntax errors: {:?}\n{map_stub}",
        parse_map.errors()
    );
    assert!(map_stub.contains("package java.util;"));
    assert!(map_stub.contains("public interface Map<K, V> extends java.io.Serializable {"));
    assert!(map_stub.contains("public int size();"));
    assert!(map_stub.contains("public static java.util.Map<K, V> of(java.util.Map.Entry<K, V>... entries) { throw new UnsupportedOperationException(); }"));
    assert!(map_stub.contains("public interface Entry<K, V> {"));

    let located_get_key = locate_binary_symbol_in_source(&map_stub, &entry_get_key).unwrap();
    assert_eq!(slice(&map_stub, located_get_key), "getKey");

    let entry_target = BinaryTarget {
        member_name: None,
        ..entry_get_key.clone()
    };
    assert_eq!(
        slice(
            &map_stub,
            locate_binary_symbol_in_source(&map_stub, &entry_target).unwrap()
        ),
        "Entry"
    );

    // Missing member falls back to enclosing target type's NAME range.
    let missing_member = BinaryTarget {
        member_name: Some(SmolStr::new("nonExistent")),
        ..entry_get_key
    };
    assert_eq!(
        slice(
            &map_stub,
            locate_binary_symbol_in_source(&map_stub, &missing_member).unwrap()
        ),
        "Entry"
    );

    // Sealed abstract class with extends, implements, permits, field, protected ctor, method.
    let shape_ctor = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "com/example/Shape".to_string(),
        qualified_name: "com.example.Shape".to_string(),
        member_name: Some(SmolStr::new("Shape")),
    };
    let shape_stub = synthesize_binary_stub(&idx, &shape_ctor).unwrap();
    assert!(syntax::parse(&shape_stub).errors().is_empty(), "{shape_stub}");
    assert!(shape_stub.contains(
        "public sealed abstract class Shape extends com.example.BaseShape implements java.io.Serializable permits com.example.Circle"
    ));
    assert!(shape_stub.contains("protected Shape(int arg0) { throw new UnsupportedOperationException(); }"));
    assert_eq!(
        slice(
            &shape_stub,
            locate_binary_symbol_in_source(&shape_stub, &shape_ctor).unwrap()
        ),
        "Shape"
    );
    let shape_tag = BinaryTarget {
        member_name: Some(SmolStr::new("TAG")),
        ..shape_ctor
    };
    assert_eq!(
        slice(
            &shape_stub,
            locate_binary_symbol_in_source(&shape_stub, &shape_tag).unwrap()
        ),
        "TAG"
    );

    // Enum constants
    let color_red = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "com/example/Color".to_string(),
        qualified_name: "com.example.Color".to_string(),
        member_name: Some(SmolStr::new("RED")),
    };
    let color_stub = synthesize_binary_stub(&idx, &color_red).unwrap();
    assert!(syntax::parse(&color_stub).errors().is_empty(), "{color_stub}");
    assert!(color_stub.contains("RED, BLUE;"));
    assert_eq!(
        slice(
            &color_stub,
            locate_binary_symbol_in_source(&color_stub, &color_red).unwrap()
        ),
        "RED"
    );

    // Record components
    let point_y = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "com/example/Point".to_string(),
        qualified_name: "com.example.Point".to_string(),
        member_name: Some(SmolStr::new("y")),
    };
    let point_stub = synthesize_binary_stub(&idx, &point_y).unwrap();
    assert!(syntax::parse(&point_stub).errors().is_empty(), "{point_stub}");
    assert!(point_stub.contains("public record Point(int x, int y) implements java.io.Serializable"));
    assert_eq!(
        slice(
            &point_stub,
            locate_binary_symbol_in_source(&point_stub, &point_y).unwrap()
        ),
        "y"
    );

    // Annotation
    let tag_val = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "com/example/Tag".to_string(),
        qualified_name: "com.example.Tag".to_string(),
        member_name: Some(SmolStr::new("value")),
    };
    let tag_stub = synthesize_binary_stub(&idx, &tag_val).unwrap();
    assert!(syntax::parse(&tag_stub).errors().is_empty(), "{tag_stub}");
    assert!(tag_stub.contains("public @interface Tag {"));
    assert!(tag_stub.contains("public String value();"));
    assert_eq!(
        slice(
            &tag_stub,
            locate_binary_symbol_in_source(&tag_stub, &tag_val).unwrap()
        ),
        "value"
    );

    // Unknown type returns None
    let missing_type = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "com/example/Missing".to_string(),
        qualified_name: "com.example.Missing".to_string(),
        member_name: None,
    };
    assert!(synthesize_binary_stub(&idx, &missing_type).is_none());
}

#[test]
fn extract_javadoc_from_source_formats_tags_and_html() {
    let src = r#"
package java.util;

/**
 * A map entry (key-value pair). See {@link Map#entrySet()}.
 */
public interface Map<K, V> {
    /**
     * Nested entry docs with {@code Map<K, V>} and <code>null</code>.
     * <p>
     * Example:
     * <pre>
     * var x = entry.compute(1);
     * </pre>
     *
     * @param key the lookup key
     * @return the computed value
     * @throws IllegalArgumentException if invalid
     */
    interface Entry<K, V> {
        /**
         * Returns the key for {@code this} entry.
         * @return the key
         */
        K getKey();
    }
}
"#;

    let map_target = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "java/util/Map".to_string(),
        qualified_name: "java.util.Map".to_string(),
        member_name: None,
    };
    let map_doc = extract_javadoc_from_source(src, &map_target).unwrap();
    assert_eq!(
        map_doc,
        "A map entry (key-value pair). See `Map.entrySet()`."
    );

    let entry_target = BinaryTarget {
        internal_name: "java/util/Map$Entry".to_string(),
        qualified_name: "java.util.Map.Entry".to_string(),
        member_name: None,
        ..map_target.clone()
    };
    let entry_doc = extract_javadoc_from_source(src, &entry_target).unwrap();
    assert!(
        entry_doc.contains("Nested entry docs with `Map<K, V>` and `null`."),
        "{entry_doc}"
    );
    assert!(
        entry_doc.contains("```\nvar x = entry.compute(1);\n```"),
        "{entry_doc}"
    );
    assert!(
        entry_doc.contains("- **@param** `key` — the lookup key"),
        "{entry_doc}"
    );
    assert!(
        entry_doc.contains("- **@return** the computed value"),
        "{entry_doc}"
    );
    assert!(
        entry_doc.contains("- **@throws** `IllegalArgumentException` — if invalid"),
        "{entry_doc}"
    );

    let get_key_target = BinaryTarget {
        member_name: Some(SmolStr::new("getKey")),
        ..entry_target
    };
    let get_key_doc = extract_javadoc_from_source(src, &get_key_target).unwrap();
    assert!(get_key_doc.contains("Returns the key for `this` entry."));
    assert!(get_key_doc.contains("- **@return** the key"));

    let missing_member = BinaryTarget {
        member_name: Some(SmolStr::new("missing")),
        ..map_target
    };
    assert!(extract_javadoc_from_source(src, &missing_member).is_none());
}

#[test]
fn extract_javadoc_from_html_supports_modern_and_legacy_javadoc() {
    let modern_html = r#"
<!DOCTYPE HTML>
<html>
<body>
<section class="class-description" id="class-description">
<div class="horizontal-scroll">
<div class="block">Represents character strings like <code>"abc"</code>.
<p>Supports &lt;T&gt; &amp; &quot;quoted&quot;&nbsp;text.</p>
<ul><li>Fast</li><li>Immutable</li></ul>
<a href="CharSequence.html"><code>CharSequence</code></a>
<pre>String s = "hi";</pre>
</div>
</div>
</section>
<section class="detail" id="&lt;init&gt;(char[])">
<h3>String</h3>
<div class="block">Allocates a new <code>String</code> from characters.</div>
</section>
<section class="detail" id="length()">
<h3>length</h3>
<div class="block">Returns the length of this string.</div>
</section>
</body>
</html>
"#;

    let str_type = BinaryTarget {
        origin: jdk_origin(),
        internal_name: "java/lang/String".to_string(),
        qualified_name: "java.lang.String".to_string(),
        member_name: None,
    };
    let type_doc = extract_javadoc_from_html(modern_html, &str_type).unwrap();
    assert!(
        type_doc.contains("Represents character strings like `\"abc\"`."),
        "{type_doc}"
    );
    assert!(
        type_doc.contains("Supports <T> & \"quoted\" text."),
        "{type_doc}"
    );
    assert!(type_doc.contains("- Fast\n- Immutable"), "{type_doc}");
    assert!(
        type_doc.contains("[`CharSequence`](CharSequence.html)"),
        "{type_doc}"
    );
    assert!(
        type_doc.contains("```\nString s = \"hi\";\n```"),
        "{type_doc}"
    );

    let len_target = BinaryTarget {
        member_name: Some(SmolStr::new("length")),
        ..str_type.clone()
    };
    assert_eq!(
        extract_javadoc_from_html(modern_html, &len_target).as_deref(),
        Some("Returns the length of this string.")
    );

    let ctor_target = BinaryTarget {
        member_name: Some(SmolStr::new("String")),
        ..str_type.clone()
    };
    assert_eq!(
        extract_javadoc_from_html(modern_html, &ctor_target).as_deref(),
        Some("Allocates a new `String` from characters.")
    );

    // Legacy JDK 8 HTML format
    let legacy_html = r#"
<div class="description">
<ul class="blockList"><li class="blockList">
<div class="block">Legacy class doc.</div>
</li></ul>
</div>
<ul class="blockList"><li class="blockList">
<a name="out"></a>
<h4>out</h4>
<div class="block">The &quot;standard&quot; output stream.</div>
</li></ul>
"#;
    assert_eq!(
        extract_javadoc_from_html(legacy_html, &str_type).as_deref(),
        Some("Legacy class doc.")
    );
    let out_target = BinaryTarget {
        member_name: Some(SmolStr::new("out")),
        ..str_type
    };
    assert_eq!(
        extract_javadoc_from_html(legacy_html, &out_target).as_deref(),
        Some("The \"standard\" output stream.")
    );
}

#[test]
fn append_javadoc_to_hover_inserts_before_origin_line() {
    let with_origin = "```java\nint java.lang.String.length()\n```\n*from JDK module `java.base`*";
    assert_eq!(
        append_javadoc_to_hover(with_origin, "Returns the length."),
        "```java\nint java.lang.String.length()\n```\n\nReturns the length.\n\n*from JDK module `java.base`*"
    );
    assert_eq!(append_javadoc_to_hover(with_origin, "   "), with_origin);

    let without_origin = "```java\nint Foo.bar()\n```";
    assert_eq!(
        append_javadoc_to_hover(without_origin, "Does bar."),
        "```java\nint Foo.bar()\n```\n\nDoes bar."
    );
}
