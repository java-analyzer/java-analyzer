use hir::{
    CompletionMemberCandidate, CompletionMemberKind, MatchScore, Nullability, OverrideCandidate,
    Ty, TypeArg, TypeKind, TypeMatchScore, Visibility, WildcardBound,
};
use syntax::TextRange;

use super::{CompletionItem, CompletionItemKind, CompletionResolveTarget, TextEdit};

#[derive(Debug, Clone, Copy)]
pub(crate) struct MemberRenderOpts {
    pub(crate) replace_range: TextRange,
    pub(crate) has_following_lparen: bool,
    pub(crate) emit_parens: bool,
    pub(crate) tier: u8,
    pub(crate) type_score: TypeMatchScore,
    pub(crate) match_score: MatchScore,
    pub(crate) origin_score: u8,
}

pub(crate) fn format_sort_text(
    tier: u8,
    type_score: TypeMatchScore,
    match_score: MatchScore,
    origin_score: u8,
    name: &str,
) -> String {
    format!(
        "{tier:02}_{}_{}_{}_{name}",
        type_score as u8,
        match_score as u8,
        origin_score.min(9)
    )
}

pub(crate) fn type_kind_to_completion_kind(kind: TypeKind) -> CompletionItemKind {
    match kind {
        TypeKind::Class => CompletionItemKind::Class,
        TypeKind::Interface | TypeKind::Annotation => CompletionItemKind::Interface,
        TypeKind::Enum => CompletionItemKind::Enum,
        TypeKind::Record => CompletionItemKind::Struct,
    }
}

pub(crate) fn render_member_candidate(
    cand: &CompletionMemberCandidate,
    opts: MemberRenderOpts,
) -> CompletionItem {
    let kind = match cand.kind {
        CompletionMemberKind::Field => CompletionItemKind::Field,
        CompletionMemberKind::Method => CompletionItemKind::Method,
        CompletionMemberKind::EnumConstant => CompletionItemKind::EnumMember,
        CompletionMemberKind::RecordComponent => CompletionItemKind::Property,
        CompletionMemberKind::NestedType(tk) => type_kind_to_completion_kind(tk),
        CompletionMemberKind::ClassLiteral
        | CompletionMemberKind::ThisKeyword
        | CompletionMemberKind::SuperKeyword => CompletionItemKind::Keyword,
    };

    let is_callable = matches!(
        cand.kind,
        CompletionMemberKind::Method | CompletionMemberKind::RecordComponent
    );
    let (label_detail, label_description, detail, plain_text, snippet_text) = if is_callable {
        let params_sig = format_params_display(&cand.params);
        let ret_str = if matches!(cand.ty, Ty::Unknown) {
            String::new()
        } else {
            cand.ty.display_short()
        };
        let full_detail = if ret_str.is_empty() {
            params_sig.clone()
        } else {
            format!("{params_sig} -> {ret_str}")
        };
        let (plain, snip) = if !opts.emit_parens || opts.has_following_lparen {
            (cand.name.to_string(), None)
        } else if cand.params.is_empty() {
            (format!("{}()", cand.name), Some(format!("{}()$0", cand.name)))
        } else {
            (cand.name.to_string(), Some(format!("{}($1)$0", cand.name)))
        };
        (
            Some(params_sig),
            (!ret_str.is_empty()).then_some(ret_str),
            Some(full_detail),
            plain,
            snip,
        )
    } else {
        let ty_str = if matches!(cand.ty, Ty::Unknown | Ty::Void) {
            None
        } else {
            Some(cand.ty.display_short())
        };
        (
            None,
            ty_str.clone(),
            ty_str,
            cand.name.to_string(),
            None,
        )
    };

    let resolve_target = (cand.workspace_decl.is_some() || cand.binary_target.is_some()).then(
        || CompletionResolveTarget {
            workspace_decl: cand.workspace_decl,
            binary_target: cand.binary_target.clone(),
        },
    );

    CompletionItem {
        label: cand.name.to_string(),
        label_detail,
        label_description,
        detail,
        kind,
        lookup_filter: None,
        sort_text: format_sort_text(
            opts.tier,
            opts.type_score,
            opts.match_score,
            opts.origin_score,
            &cand.name,
        ),
        plain_edit: TextEdit {
            range: opts.replace_range,
            new_text: plain_text,
        },
        snippet_edit: snippet_text.map(|new_text| TextEdit {
            range: opts.replace_range,
            new_text,
        }),
        additional_edits: Vec::new(),
        deprecated: cand.is_deprecated,
        resolve_target,
    }
}

pub(crate) fn render_override_candidate(
    cand: &OverrideCandidate,
    text: &str,
    stub_replace_range: TextRange,
    already_has_override: bool,
    already_has_body_block: bool,
    enclosing_type_kind: Option<TypeKind>,
    match_score: MatchScore,
) -> CompletionItem {
    let indent = line_indent_at(text, stub_replace_range.start());

    let params_display: Vec<String> = cand
        .params
        .iter()
        .map(|(pname, ty, is_varargs)| format_param_display(ty, *is_varargs, pname))
        .collect();
    let params_display_sig = format!("({})", params_display.join(", "));
    let ret_display = cand.return_ty.display_short();

    let params_src: Vec<String> = cand
        .params
        .iter()
        .map(|(pname, ty, is_varargs)| format_param_source(ty, *is_varargs, pname))
        .collect();
    let params_src_sig = format!("({})", params_src.join(", "));
    let ret_src = format_java_source_ty(&cand.return_ty);

    let tparams_prefix = if cand.type_params.is_empty() {
        String::new()
    } else {
        format!("<{}> ", cand.type_params.join(", "))
    };

    let vis_kw = if enclosing_type_kind == Some(TypeKind::Interface) {
        ""
    } else {
        match cand.visibility {
            Visibility::Public => "public ",
            Visibility::Protected => "protected ",
            Visibility::PackagePrivate | Visibility::Private => "",
        }
    };

    let override_prefix = if already_has_override {
        String::new()
    } else {
        format!("@Override\n{indent}")
    };

    let header = format!(
        "{override_prefix}{vis_kw}{tparams_prefix}{ret_src} {}{params_src_sig}",
        cand.name
    );

    let (plain_text, snippet_text) = if already_has_body_block {
        (header, None)
    } else {
        let default_stmt = default_return_stmt(&cand.return_ty);
        let body_indent = format!("{indent}    ");
        let plain_body = if default_stmt.is_empty() {
            format!(" {{\n{body_indent}\n{indent}}}")
        } else {
            format!(" {{\n{body_indent}{default_stmt}\n{indent}}}")
        };
        let snippet_body = if default_stmt.is_empty() {
            format!(" {{\n{body_indent}$0\n{indent}}}")
        } else {
            format!(" {{\n{body_indent}${{0:{default_stmt}}}\n{indent}}}")
        };
        (
            format!("{header}{plain_body}"),
            Some(format!("{header}{snippet_body}")),
        )
    };

    let tier = if already_has_override { 0 } else { 2 };
    let origin_score = if cand.must_implement {
        0
    } else if cand.owner_fqn == "java.lang.Object" {
        2
    } else {
        1
    };

    let owner_short = cand
        .owner_fqn
        .rsplit('.')
        .next()
        .unwrap_or(&cand.owner_fqn);

    let resolve_target = (cand.workspace_decl.is_some() || cand.binary_target.is_some()).then(
        || CompletionResolveTarget {
            workspace_decl: cand.workspace_decl,
            binary_target: cand.binary_target.clone(),
        },
    );

    CompletionItem {
        label: cand.name.to_string(),
        label_detail: Some(format!("{params_display_sig} - Override in {owner_short}")),
        label_description: Some(ret_display.clone()),
        detail: Some(format!("{params_display_sig} -> {ret_display}")),
        kind: CompletionItemKind::Method,
        lookup_filter: None,
        sort_text: format_sort_text(
            tier,
            TypeMatchScore::Neutral,
            match_score,
            origin_score,
            &cand.name,
        ),
        plain_edit: TextEdit {
            range: stub_replace_range,
            new_text: plain_text,
        },
        snippet_edit: snippet_text.map(|new_text| TextEdit {
            range: stub_replace_range,
            new_text,
        }),
        additional_edits: Vec::new(),
        deprecated: cand.is_deprecated,
        resolve_target,
    }
}

fn format_params_display(params: &[hir::CompletionParam]) -> String {
    let parts: Vec<String> = params
        .iter()
        .map(|p| format_param_display(&p.ty, p.is_varargs, &p.name))
        .collect();
    format!("({})", parts.join(", "))
}

fn format_param_display(ty: &Ty, is_varargs: bool, name: &str) -> String {
    if is_varargs && let Ty::Array { elem, nullability } = ty {
        let suffix = match nullability {
            Nullability::NonNull => "!",
            Nullability::Nullable => "?",
            Nullability::Unspecified => "",
        };
        format!("{}...{} {}", elem.display_short(), suffix, name)
    } else {
        format!("{} {}", ty.display_short(), name)
    }
}

fn format_param_source(ty: &Ty, is_varargs: bool, name: &str) -> String {
    if is_varargs && let Ty::Array { elem, .. } = ty {
        format!("{}... {}", format_java_source_ty(elem), name)
    } else {
        format!("{} {}", format_java_source_ty(ty), name)
    }
}

pub(crate) fn format_java_source_ty(ty: &Ty) -> String {
    strip_nullability(ty).display_short_source()
}

trait SourceTyDisplay {
    fn display_short_source(&self) -> String;
}

impl SourceTyDisplay for Ty {
    fn display_short_source(&self) -> String {
        match self {
            Ty::Unknown => "Object".to_string(),
            _ => self.display_short(),
        }
    }
}

fn strip_nullability(ty: &Ty) -> Ty {
    match ty {
        Ty::Class {
            fqn, type_args, ..
        } => Ty::Class {
            fqn: fqn.clone(),
            type_args: type_args
                .iter()
                .map(|a| match a {
                    TypeArg::Type(t) => TypeArg::Type(strip_nullability(t)),
                    TypeArg::Wildcard(WildcardBound::Extends(t)) => {
                        TypeArg::Wildcard(WildcardBound::Extends(Box::new(strip_nullability(t))))
                    }
                    TypeArg::Wildcard(WildcardBound::Super(t)) => {
                        TypeArg::Wildcard(WildcardBound::Super(Box::new(strip_nullability(t))))
                    }
                    TypeArg::Wildcard(WildcardBound::Unbounded) => {
                        TypeArg::Wildcard(WildcardBound::Unbounded)
                    }
                })
                .collect(),
            nullability: Nullability::Unspecified,
        },
        Ty::Array { elem, .. } => Ty::Array {
            elem: Box::new(strip_nullability(elem)),
            nullability: Nullability::Unspecified,
        },
        Ty::TypeVar { name, bounds, .. } => Ty::TypeVar {
            name: name.clone(),
            bounds: bounds.iter().map(strip_nullability).collect(),
            nullability: Nullability::Unspecified,
        },
        Ty::Intersection(members) => {
            Ty::Intersection(members.iter().map(strip_nullability).collect())
        }
        other => other.clone(),
    }
}

fn default_return_stmt(ty: &Ty) -> &'static str {
    match ty {
        Ty::Void => "",
        Ty::Primitive(p) => match p {
            hir::PrimitiveType::Boolean => "return false;",
            _ => "return 0;",
        },
        _ => "return null;",
    }
}

fn line_indent_at(text: &str, offset: syntax::TextSize) -> String {
    let off = usize::from(offset).min(text.len());
    let line_start = text[..off].rfind('\n').map_or(0, |idx| idx + 1);
    text[line_start..off]
        .chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .collect()
}
