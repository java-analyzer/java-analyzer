use std::collections::BTreeMap;

use hir::{FileItemTree, ImportKind};
use syntax::{
    SyntaxNode, TextRange,
    ext::{has_direct_token, path_text},
    syntax_kind::SyntaxKind::*,
};

use super::TextEdit;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AutoImportPlan {
    AlreadyInScope { insert_text: String },
    QualifyInline { insert_text: String },
    ImportEdit { insert_text: String, edit: TextEdit },
}

pub(crate) fn compute_auto_import_edit(
    root: &SyntaxNode,
    file_tree: &FileItemTree,
    target_fqn: &str,
    in_scope_by_simple: &BTreeMap<String, String>,
) -> AutoImportPlan {
    let (target_qualifier, simple_name) = match target_fqn.rsplit_once('.') {
        Some((pkg, simple)) => (pkg, simple),
        None => ("", target_fqn),
    };

    if target_qualifier.is_empty() || Some(target_qualifier) == file_tree.package.as_deref() {
        return AutoImportPlan::AlreadyInScope {
            insert_text: simple_name.to_string(),
        };
    }

    let has_single_match = file_tree.imports.iter().any(|(_, imp)| {
        matches!(imp.kind, ImportKind::SingleType | ImportKind::StaticSingle)
            && imp.path.join(".") == target_fqn
    });
    if has_single_match {
        return AutoImportPlan::AlreadyInScope {
            insert_text: simple_name.to_string(),
        };
    }

    // Check name collisions:
    // 1. Existing SingleType / StaticSingle import with same simple name pointing elsewhere.
    let single_import_collision = file_tree.imports.iter().any(|(_, imp)| {
        matches!(imp.kind, ImportKind::SingleType | ImportKind::StaticSingle)
            && imp.path.last().is_some_and(|last| last == simple_name)
            && imp.path.join(".") != target_fqn
    });
    if single_import_collision {
        return AutoImportPlan::QualifyInline {
            insert_text: target_fqn.to_string(),
        };
    }

    // 2. Top-level or nested type in this file with the same simple name and different FQN.
    let file_type_collision = file_tree
        .types
        .iter()
        .any(|(_, ty)| ty.name == simple_name && ty.qualified_name != target_fqn);
    if file_type_collision {
        return AutoImportPlan::QualifyInline {
            insert_text: target_fqn.to_string(),
        };
    }

    // 3. Any other type or type parameter already in unqualified scope with the same simple name.
    if let Some(existing_fqn) = in_scope_by_simple.get(simple_name)
        && existing_fqn != target_fqn
    {
        return AutoImportPlan::QualifyInline {
            insert_text: target_fqn.to_string(),
        };
    }

    // 4. Implicit `java.lang.*` (when unshadowed, already checked above) or matching `TypeOnDemand`.
    let on_demand_match = target_qualifier == "java.lang"
        || file_tree
            .imports
            .iter()
            .any(|(_, imp)| imp.kind == ImportKind::TypeOnDemand && imp.path.join(".") == target_qualifier);
    if on_demand_match {
        return AutoImportPlan::AlreadyInScope {
            insert_text: simple_name.to_string(),
        };
    }

    // 5. Synthesize deterministic sorted `import <target_fqn>;` edit.
    let edit = synthesize_import_insertion(root, target_fqn);
    AutoImportPlan::ImportEdit {
        insert_text: simple_name.to_string(),
        edit,
    }
}

fn synthesize_import_insertion(root: &SyntaxNode, target_fqn: &str) -> TextEdit {
    let mut all_imports = Vec::new();
    let mut non_static_imports = Vec::new();

    for imp in root.children().filter(|n| n.kind() == IMPORT_DECL) {
        let is_static = has_direct_token(&imp, STATIC_KW);
        let is_module = !is_static
            && imp.children_with_tokens().any(|el| {
                el.into_token()
                    .is_some_and(|t| t.kind() == IDENT && t.text() == "module")
            });
        let path_str = imp
            .children()
            .find(|n| n.kind() == PATH)
            .map(|p| path_text(&p))
            .unwrap_or_default();
        all_imports.push(imp.clone());
        if !is_static && !is_module {
            non_static_imports.push((path_str, imp));
        }
    }

    if !non_static_imports.is_empty() {
        for (path_str, imp_node) in &non_static_imports {
            if path_str.as_str() > target_fqn {
                return TextEdit {
                    range: TextRange::empty(imp_node.text_range().start()),
                    new_text: format!("import {target_fqn};\n"),
                };
            }
        }
        if let Some((_, last)) = non_static_imports.last() {
            return TextEdit {
                range: TextRange::empty(last.text_range().end()),
                new_text: format!("\nimport {target_fqn};"),
            };
        }
    }

    if let Some(first_imp) = all_imports.first() {
        return TextEdit {
            range: TextRange::empty(first_imp.text_range().start()),
            new_text: format!("import {target_fqn};\n\n"),
        };
    }

    if let Some(pkg_decl) = root.children().find(|n| n.kind() == PACKAGE_DECL) {
        return TextEdit {
            range: TextRange::empty(pkg_decl.text_range().end()),
            new_text: format!("\n\nimport {target_fqn};"),
        };
    }

    if let Some(shebang) = root.first_token().filter(|t| t.kind() == SHEBANG) {
        return TextEdit {
            range: TextRange::empty(shebang.text_range().end()),
            new_text: format!("\nimport {target_fqn};"),
        };
    }

    TextEdit {
        range: TextRange::empty(0.into()),
        new_text: format!("import {target_fqn};\n\n"),
    }
}
