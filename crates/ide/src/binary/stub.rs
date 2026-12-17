use std::{collections::BTreeSet, fmt::Write as _};

use hir::{
    BinaryMemberSymbol, BinaryTarget, BinaryTypeSymbol, ClasspathIndex, MemberKind, ParamSummary,
    TypeKind,
};

/// Synthesizes a valid, readable `.java` stub file for the top-level compilation unit containing
/// `target`.
///
/// Walks `enclosing_type` up to the top-level type in `index` and renders its package declaration,
/// modifiers, type parameters, `extends`/`implements`/`permits` clauses, record components, enum
/// constants, fields, constructors, methods, and nested types recursively.
#[must_use]
pub fn synthesize_binary_stub(index: &ClasspathIndex, target: &BinaryTarget) -> Option<String> {
    let mut current = index.type_by_fqn(&target.qualified_name)?;
    let mut visited = BTreeSet::new();
    visited.insert(current.qualified_name.as_str());

    let mut path_to_target = vec![current.qualified_name.clone()];
    while let Some(enclosing_fqn) = &current.enclosing_type {
        if !visited.insert(enclosing_fqn.as_str()) {
            break;
        }
        let Some(parent) = index.type_by_fqn(enclosing_fqn) else {
            break;
        };
        current = parent;
        path_to_target.push(current.qualified_name.clone());
    }

    let mut out = String::new();
    if !current.package.is_empty() {
        let _ = writeln!(out, "package {};", current.package);
        out.push('\n');
    }

    render_type_stub(index, current, 0, &path_to_target, &mut out);
    Some(out)
}

fn render_type_stub(
    index: &ClasspathIndex,
    ty: &BinaryTypeSymbol,
    indent_level: usize,
    path_to_target: &[String],
    out: &mut String,
) {
    let indent = "    ".repeat(indent_level);
    let is_nested = indent_level > 0 || ty.enclosing_type.is_some();

    out.push_str(&indent);
    if ty.is_public {
        out.push_str("public ");
    } else if is_nested {
        out.push_str("protected ");
    }

    if is_nested && ty.is_static && ty.kind == TypeKind::Class {
        out.push_str("static ");
    }

    if !ty.permitted_subclasses.is_empty()
        && matches!(ty.kind, TypeKind::Class | TypeKind::Interface)
    {
        out.push_str("sealed ");
    } else if ty.is_final && ty.kind == TypeKind::Class {
        out.push_str("final ");
    }
    if ty.is_abstract && ty.kind == TypeKind::Class {
        out.push_str("abstract ");
    }

    let kw = match ty.kind {
        TypeKind::Class => "class",
        TypeKind::Interface => "interface",
        TypeKind::Enum => "enum",
        TypeKind::Record => "record",
        TypeKind::Annotation => "@interface",
    };
    let _ = write!(out, "{kw} {}", ty.name);

    if !ty.type_params.is_empty() && ty.kind != TypeKind::Enum && ty.kind != TypeKind::Annotation {
        out.push('<');
        for (i, tp) in ty.type_params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(tp);
        }
        out.push('>');
    }

    if ty.kind == TypeKind::Record {
        out.push('(');
        let mut first = true;
        for m in &ty.members {
            if m.kind != MemberKind::RecordComponent {
                continue;
            }
            if !first {
                out.push_str(", ");
            }
            first = false;
            let comp_ty = non_empty_type_or(m.type_ref.as_deref(), "Object");
            let _ = write!(out, "{comp_ty} {}", m.name);
        }
        out.push(')');
    }

    match ty.kind {
        TypeKind::Class => {
            if let Some(sup) = &ty.super_class
                && sup != "java.lang.Object"
            {
                let _ = write!(out, " extends {sup}");
            }
            if !ty.interfaces.is_empty() {
                let _ = write!(out, " implements {}", ty.interfaces.join(", "));
            }
            if !ty.permitted_subclasses.is_empty() {
                let _ = write!(out, " permits {}", ty.permitted_subclasses.join(", "));
            }
        }
        TypeKind::Interface => {
            if !ty.interfaces.is_empty() {
                let _ = write!(out, " extends {}", ty.interfaces.join(", "));
            }
            if !ty.permitted_subclasses.is_empty() {
                let _ = write!(out, " permits {}", ty.permitted_subclasses.join(", "));
            }
        }
        TypeKind::Enum | TypeKind::Record => {
            if !ty.interfaces.is_empty() {
                let _ = write!(out, " implements {}", ty.interfaces.join(", "));
            }
        }
        TypeKind::Annotation => {}
    }

    out.push_str(" {\n");

    let member_indent = "    ".repeat(indent_level + 1);
    render_type_members(ty, &member_indent, out);

    let mut rendered_nested = BTreeSet::new();
    for nested_name in &ty.nested_types {
        let nested_fqn = format!("{}.{nested_name}", ty.qualified_name);
        if let Some(nested_ty) = index.type_by_fqn(&nested_fqn) {
            rendered_nested.insert(nested_fqn);
            out.push('\n');
            render_type_stub(index, nested_ty, indent_level + 1, path_to_target, out);
        }
    }

    // Defensive fallback when `index.finalize()` was not called by a caller/test fixture.
    for candidate_fqn in path_to_target {
        if !rendered_nested.contains(candidate_fqn)
            && let Some(nested_ty) = index.type_by_fqn(candidate_fqn)
            && nested_ty.enclosing_type.as_deref() == Some(ty.qualified_name.as_str())
        {
            rendered_nested.insert(candidate_fqn.clone());
            out.push('\n');
            render_type_stub(index, nested_ty, indent_level + 1, path_to_target, out);
        }
    }

    let _ = writeln!(out, "{indent}}}");
}

fn render_type_members(ty: &BinaryTypeSymbol, member_indent: &str, out: &mut String) {
    if ty.kind == TypeKind::Enum {
        let enum_consts: Vec<&str> = ty
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::EnumConstant)
            .map(|m| m.name.as_str())
            .collect();
        if !enum_consts.is_empty() {
            let _ = writeln!(out, "{member_indent}{};", enum_consts.join(", "));
        }
    }

    for m in &ty.members {
        match m.kind {
            MemberKind::EnumConstant | MemberKind::RecordComponent => {}
            MemberKind::Field => render_field_stub(m, member_indent, out),
            MemberKind::Constructor => render_constructor_stub(ty, m, member_indent, out),
            MemberKind::Method => render_method_stub(ty, m, member_indent, out),
        }
    }
}

fn render_field_stub(member: &BinaryMemberSymbol, indent: &str, out: &mut String) {
    let vis = if member.is_public {
        "public"
    } else {
        "protected"
    };
    let static_kw = if member.is_static { " static" } else { "" };
    let field_ty = non_empty_type_or(member.type_ref.as_deref(), "Object");
    let _ = writeln!(out, "{indent}{vis}{static_kw} {field_ty} {};", member.name);
}

fn render_constructor_stub(
    owner: &BinaryTypeSymbol,
    member: &BinaryMemberSymbol,
    indent: &str,
    out: &mut String,
) {
    let vis = if member.is_public {
        "public"
    } else {
        "protected"
    };
    let params = format_stub_params(&member.params);
    let _ = writeln!(
        out,
        "{indent}{vis} {}({params}) {{ throw new UnsupportedOperationException(); }}",
        owner.name
    );
}

fn render_method_stub(
    owner: &BinaryTypeSymbol,
    member: &BinaryMemberSymbol,
    indent: &str,
    out: &mut String,
) {
    let vis = if member.is_public {
        "public"
    } else {
        "protected"
    };
    let static_kw = if member.is_static { " static" } else { "" };
    let ret_ty = non_empty_type_or(member.type_ref.as_deref(), "void");
    let params = format_stub_params(&member.params);
    let body = if owner.kind == TypeKind::Annotation
        || (owner.kind == TypeKind::Interface && !member.is_static)
    {
        ";"
    } else {
        " { throw new UnsupportedOperationException(); }"
    };
    let _ = writeln!(
        out,
        "{indent}{vis}{static_kw} {ret_ty} {}({params}){body}",
        member.name
    );
}

fn format_stub_params(params: &[ParamSummary]) -> String {
    let mut out = String::new();
    for (i, param) in params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let ty = non_empty_type_or(Some(param.type_ref.as_str()), "Object");
        out.push_str(ty);
        if param.is_varargs {
            out.push_str("...");
        }
        out.push(' ');
        match &param.name {
            Some(name) if !name.is_empty() => out.push_str(name),
            _ => {
                let _ = write!(out, "arg{i}");
            }
        }
    }
    out
}

fn non_empty_type_or<'a>(ty: Option<&'a str>, fallback: &'a str) -> &'a str {
    match ty {
        Some(s) if !s.trim().is_empty() => s.trim(),
        _ => fallback,
    }
}
