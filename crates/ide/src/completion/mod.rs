mod context;
mod expr_member;
mod import_edit;
mod import_module;
mod render;
#[cfg(test)]
mod tests;
mod type_items;
mod type_position;

use hir::{AccessCtx, AstId, BinaryTarget, DefDatabase, FileId, VisibleScope};
use syntax::{TextRange, syntax_kind::SyntaxKind::*};

use self::{
    context::{CompletionContext, classify_completion_context},
    expr_member::{
        collect_class_body_member_items, collect_dot_access_items, collect_method_ref_items,
        collect_unqualified_items,
    },
    import_module::{
        collect_import_decl_items, collect_module_body_items, collect_module_directive_items,
    },
    type_position::{
        collect_annotation_items, collect_new_expr_items, collect_qualified_type_path_items,
        collect_type_position_items,
    },
};
use crate::binary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionItemKind {
    Method,
    Constructor,
    Field,
    Variable,
    Class,
    Interface,
    Enum,
    EnumMember,
    Struct,   // Record
    Module,   // Package / JPMS module
    Property, // Record component
    TypeParameter,
    Keyword,
    Snippet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: TextRange,
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResolveTarget {
    pub workspace_decl: Option<(FileId, AstId)>,
    pub binary_target: Option<BinaryTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub label_detail: Option<String>,
    pub label_description: Option<String>,
    pub detail: Option<String>,
    pub kind: CompletionItemKind,
    pub lookup_filter: Option<String>,
    pub sort_text: String,
    pub plain_edit: TextEdit,
    pub snippet_edit: Option<TextEdit>,
    pub additional_edits: Vec<TextEdit>,
    pub deprecated: bool,
    pub resolve_target: Option<CompletionResolveTarget>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionList {
    pub is_incomplete: bool,
    pub items: Vec<CompletionItem>,
}

#[must_use]
pub fn completions(db: &dyn DefDatabase, file_id: FileId, offset: u32) -> Option<CompletionList> {
    let text = db.file_text(file_id);
    let root = db.syntax_tree(file_id);
    let classified = classify_completion_context(&root, &text, offset)?;

    let file_tree = db.file_item_tree(file_id);
    let scope = VisibleScope::for_file(db, file_id);
    let access = AccessCtx::for_offset(db, file_id, offset);

    let mut items = Vec::new();
    let mut is_incomplete = false;

    match &classified.kind {
        CompletionContext::ImportDecl {
            is_static,
            is_module,
            target_path,
        } => {
            collect_import_decl_items(
                db,
                file_id,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                *is_static,
                *is_module,
                target_path,
                &mut items,
            );
        }
        CompletionContext::ModuleDirective {
            directive,
            dotted_prefix,
        } => {
            collect_module_directive_items(
                &file_tree,
                &scope,
                &classified,
                *directive,
                dotted_prefix,
                &mut items,
            );
        }
        CompletionContext::ModuleBody => {
            collect_module_body_items(&classified, &mut items);
        }
        CompletionContext::DotAccess { receiver } => {
            collect_dot_access_items(
                db,
                file_id,
                &root,
                &scope,
                offset,
                &classified,
                receiver,
                &mut items,
            );
        }
        CompletionContext::QualifiedTypePath {
            segments,
            for_new_expr,
            for_annotation,
        } => {
            collect_qualified_type_path_items(
                db,
                &file_tree,
                &scope,
                &access,
                &classified,
                segments,
                *for_new_expr,
                *for_annotation,
                &mut items,
            );
        }
        CompletionContext::MethodRef { qualifier } => {
            collect_method_ref_items(
                db,
                file_id,
                &root,
                offset,
                &classified,
                qualifier,
                &mut items,
            );
        }
        CompletionContext::Annotation => {
            is_incomplete = collect_annotation_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                &mut items,
            );
        }
        CompletionContext::NewExpr {
            new_expr,
            outer_receiver,
        } => {
            is_incomplete = collect_new_expr_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                new_expr,
                outer_receiver.as_ref(),
                &mut items,
            );
        }
        CompletionContext::TypePosition {
            constraint,
            allow_primitives,
            allow_void,
        } => {
            is_incomplete = collect_type_position_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                *constraint,
                *allow_primitives,
                *allow_void,
                &mut items,
            );
        }
        CompletionContext::ClassBodyMember {
            body_node,
            already_has_override,
            already_has_body_block,
            stub_replace_range,
        } => {
            is_incomplete = collect_class_body_member_items(
                db,
                file_id,
                &text,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                body_node,
                *already_has_override,
                *already_has_body_block,
                *stub_replace_range,
                &mut items,
            );
        }
        CompletionContext::UnqualifiedExprOrStmt => {
            is_incomplete = collect_unqualified_items(
                db,
                file_id,
                &root,
                &file_tree,
                &scope,
                &access,
                offset,
                &classified,
                &mut items,
            );
        }
    }

    items.sort_by(|a, b| {
        a.sort_text
            .cmp(&b.sort_text)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.detail.cmp(&b.detail))
    });

    Some(CompletionList {
        is_incomplete,
        items,
    })
}

#[must_use]
pub fn resolve_completion_doc(
    db: &dyn DefDatabase,
    file_id: FileId,
    ast_id: AstId,
) -> Option<String> {
    let ast_range = db.ast_id_map(file_id).get(ast_id)?;
    let root = db.syntax_tree(file_id);
    let covering = root.covering_element(ast_range.full_range);
    let start_node = match covering {
        syntax::SyntaxElement::Node(n) => n,
        syntax::SyntaxElement::Token(t) => t.parent()?,
    };
    let mut decl_node = start_node
        .ancestors()
        .filter(|n| n.kind() != SOURCE_FILE && n.text_range() == ast_range.full_range)
        .last()?;
    if decl_node.kind() == VARIABLE_DECLARATOR
        && let Some(parent) = decl_node.parent()
        && parent.kind() == FIELD_DECL
    {
        decl_node = parent;
    }
    let raw_comment = binary::find_leading_doc_comment(&decl_node)?;
    binary::format_source_javadoc(&raw_comment)
}
