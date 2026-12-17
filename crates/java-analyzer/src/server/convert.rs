use ide::{
    Analysis, BinaryOrigin, BinaryTarget, CompletionItem, CompletionItemKind,
    CompletionResolveTarget, FileId, SmolStr, ast_id_to_u32,
};
use line_index::LineIndex;
use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionProviderCapability, CompletionItemLabelDetails,
    CompletionItemTag, CompletionOptions, CompletionTextEdit, DiagnosticSeverity, DocumentSymbol,
    HoverProviderCapability, ImplementationProviderCapability, InsertTextFormat, Location, OneOf,
    ServerCapabilities, SymbolKind, TextDocumentSyncCapability, TextDocumentSyncKind,
    TypeDefinitionProviderCapability, Uri,
};
use serde::{Deserialize, Serialize};

use crate::convert::text_range_to_range_with_index;

use super::state::{CompletionClientCaps, GlobalState};

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
            ..Default::default()
        })),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(true),
            trigger_characters: Some(vec![".".to_string(), ":".to_string(), "@".to_string()]),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) fn capabilities_json() -> serde_json::Result<serde_json::Value> {
    let mut value = serde_json::to_value(capabilities())?;
    // `lsp-types` 0.97 omits `ServerCapabilities::type_hierarchy_provider`, so advertise
    // LSP 3.17 `typeHierarchyProvider` explicitly in the serialized capabilities object.
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "typeHierarchyProvider".to_string(),
            serde_json::Value::Bool(true),
        );
    }
    Ok(value)
}

pub(super) fn to_lsp_diagnostic(
    state: &GlobalState,
    file_id: FileId,
    uri: &Uri,
    text: &str,
    index: &LineIndex,
    analysis: &Analysis,
    diag: ide::Diagnostic,
) -> lsp_types::Diagnostic {
    let related_information: Vec<lsp_types::DiagnosticRelatedInformation> = diag
        .related
        .into_iter()
        .filter_map(|rel| {
            let rel_uri = if rel.file_id == file_id {
                uri.clone()
            } else {
                state.file_urls.get(&rel.file_id)?.clone()
            };
            let rel_range = if rel.file_id == file_id {
                text_range_to_range_with_index(
                    index,
                    text,
                    rel.range.start().into(),
                    rel.range.end().into(),
                )
            } else {
                let rel_text = analysis.file_text(rel.file_id).ok()?;
                let rel_index = state.line_index(rel.file_id, &rel_text);
                text_range_to_range_with_index(
                    &rel_index,
                    &rel_text,
                    rel.range.start().into(),
                    rel.range.end().into(),
                )
            };
            Some(lsp_types::DiagnosticRelatedInformation {
                location: Location {
                    uri: rel_uri,
                    range: rel_range,
                },
                message: rel.message,
            })
        })
        .collect();

    let mut message = diag.message;
    if let Some(help) = diag.help {
        message.push_str("\nhelp: ");
        message.push_str(&help);
    }

    lsp_types::Diagnostic {
        range: text_range_to_range_with_index(
            index,
            text,
            diag.range.start().into(),
            diag.range.end().into(),
        ),
        severity: Some(match diag.severity {
            ide::Severity::Error => DiagnosticSeverity::ERROR,
            ide::Severity::Warning => DiagnosticSeverity::WARNING,
            ide::Severity::Info => DiagnosticSeverity::INFORMATION,
        }),
        code: Some(lsp_types::NumberOrString::String(diag.code.to_string())),
        source: Some("java-analyzer".to_string()),
        message,
        related_information: (!related_information.is_empty()).then_some(related_information),
        ..Default::default()
    }
}

fn to_lsp_completion_kind(kind: CompletionItemKind) -> lsp_types::CompletionItemKind {
    match kind {
        CompletionItemKind::Method => lsp_types::CompletionItemKind::METHOD,
        CompletionItemKind::Constructor => lsp_types::CompletionItemKind::CONSTRUCTOR,
        CompletionItemKind::Field => lsp_types::CompletionItemKind::FIELD,
        CompletionItemKind::Variable => lsp_types::CompletionItemKind::VARIABLE,
        CompletionItemKind::Class => lsp_types::CompletionItemKind::CLASS,
        CompletionItemKind::Interface => lsp_types::CompletionItemKind::INTERFACE,
        CompletionItemKind::Enum => lsp_types::CompletionItemKind::ENUM,
        CompletionItemKind::EnumMember => lsp_types::CompletionItemKind::ENUM_MEMBER,
        CompletionItemKind::Struct => lsp_types::CompletionItemKind::STRUCT,
        CompletionItemKind::Module => lsp_types::CompletionItemKind::MODULE,
        CompletionItemKind::Property => lsp_types::CompletionItemKind::PROPERTY,
        CompletionItemKind::TypeParameter => lsp_types::CompletionItemKind::TYPE_PARAMETER,
        CompletionItemKind::Keyword => lsp_types::CompletionItemKind::KEYWORD,
        CompletionItemKind::Snippet => lsp_types::CompletionItemKind::SNIPPET,
    }
}

fn strip_trailing_call_parens(new_text: &mut String, format: &mut InsertTextFormat) {
    for suffix in ["()$0", "($1)$0", "()"] {
        if let Some(stripped) = new_text.strip_suffix(suffix) {
            new_text.truncate(stripped.len());
            *format = InsertTextFormat::PLAIN_TEXT;
            break;
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct CompletionResolveData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) workspace: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) binary: Option<BinaryTargetPayload>,
}

#[derive(Serialize, Deserialize)]
pub(super) enum BinaryOriginPayload {
    Jdk { module_name: Option<String> },
    Jar { label: String },
}

#[derive(Serialize, Deserialize)]
pub(super) struct BinaryTargetPayload {
    origin: BinaryOriginPayload,
    internal_name: String,
    qualified_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    member_name: Option<String>,
}

impl BinaryTargetPayload {
    fn from_target(target: BinaryTarget) -> Self {
        let origin = match target.origin {
            BinaryOrigin::Jdk { module_name } => BinaryOriginPayload::Jdk {
                module_name: module_name.map(|s| s.to_string()),
            },
            BinaryOrigin::Jar { label } => BinaryOriginPayload::Jar { label },
        };
        Self {
            origin,
            internal_name: target.internal_name,
            qualified_name: target.qualified_name,
            member_name: target.member_name.map(|s| s.to_string()),
        }
    }

    pub(super) fn into_binary_target(self) -> BinaryTarget {
        let origin = match self.origin {
            BinaryOriginPayload::Jdk { module_name } => BinaryOrigin::Jdk {
                module_name: module_name.map(SmolStr::new),
            },
            BinaryOriginPayload::Jar { label } => BinaryOrigin::Jar { label },
        };
        BinaryTarget {
            origin,
            internal_name: self.internal_name,
            qualified_name: self.qualified_name,
            member_name: self.member_name.map(SmolStr::new),
        }
    }
}

impl CompletionResolveData {
    fn into_json(target: CompletionResolveTarget) -> Option<serde_json::Value> {
        let workspace = target
            .workspace_decl
            .map(|(file_id, ast_id)| (file_id.0, ast_id_to_u32(ast_id)));
        let binary = target.binary_target.map(BinaryTargetPayload::from_target);
        if workspace.is_none() && binary.is_none() {
            return None;
        }
        serde_json::to_value(Self { workspace, binary }).ok()
    }
}

pub(super) fn to_lsp_completion_item(
    index: &LineIndex,
    text: &str,
    caps: CompletionClientCaps,
    item: CompletionItem,
) -> lsp_types::CompletionItem {
    let (mut chosen_edit, mut insert_text_format) = if caps.snippet_support {
        match item.snippet_edit {
            Some(snip) => (snip, InsertTextFormat::SNIPPET),
            None => (item.plain_edit, InsertTextFormat::PLAIN_TEXT),
        }
    } else {
        (item.plain_edit, InsertTextFormat::PLAIN_TEXT)
    };
    if matches!(
        item.kind,
        CompletionItemKind::Method | CompletionItemKind::Constructor
    ) && text
        .get(usize::from(chosen_edit.range.end())..)
        .is_some_and(|tail| tail.starts_with('('))
    {
        strip_trailing_call_parens(&mut chosen_edit.new_text, &mut insert_text_format);
    }

    let edit_range = text_range_to_range_with_index(
        index,
        text,
        chosen_edit.range.start().into(),
        chosen_edit.range.end().into(),
    );
    let additional_text_edits = (!item.additional_edits.is_empty()).then(|| {
        item.additional_edits
            .into_iter()
            .map(|edit| lsp_types::TextEdit {
                range: text_range_to_range_with_index(
                    index,
                    text,
                    edit.range.start().into(),
                    edit.range.end().into(),
                ),
                new_text: edit.new_text,
            })
            .collect()
    });
    let label_details = (caps.label_details_support
        && (item.label_detail.is_some() || item.label_description.is_some()))
    .then_some(CompletionItemLabelDetails {
        detail: item.label_detail,
        description: item.label_description,
    });

    lsp_types::CompletionItem {
        label: item.label,
        label_details,
        kind: Some(to_lsp_completion_kind(item.kind)),
        detail: item.detail,
        tags: item
            .deprecated
            .then(|| vec![CompletionItemTag::DEPRECATED]),
        sort_text: Some(item.sort_text),
        filter_text: item.lookup_filter,
        insert_text_format: Some(insert_text_format),
        text_edit: Some(CompletionTextEdit::Edit(lsp_types::TextEdit {
            range: edit_range,
            new_text: chosen_edit.new_text,
        })),
        additional_text_edits,
        data: item.resolve_target.and_then(CompletionResolveData::into_json),
        ..Default::default()
    }
}

pub(super) fn to_lsp_symbol_kind(kind: ide::SymbolKind) -> SymbolKind {
    match kind {
        ide::SymbolKind::Class => SymbolKind::CLASS,
        ide::SymbolKind::Interface | ide::SymbolKind::Annotation => SymbolKind::INTERFACE,
        ide::SymbolKind::Enum => SymbolKind::ENUM,
        ide::SymbolKind::Record => SymbolKind::STRUCT,
        ide::SymbolKind::Field => SymbolKind::FIELD,
        ide::SymbolKind::Method => SymbolKind::METHOD,
        ide::SymbolKind::Constructor => SymbolKind::CONSTRUCTOR,
        ide::SymbolKind::EnumConstant => SymbolKind::ENUM_MEMBER,
    }
}

#[allow(deprecated)] // `DocumentSymbol::deprecated` is deprecated but has no default.
pub(super) fn to_document_symbol(
    index: &LineIndex,
    text: &str,
    node: &ide::StructureNode,
) -> DocumentSymbol {
    let range = |r: ide::TextRange| {
        text_range_to_range_with_index(index, text, r.start().into(), r.end().into())
    };
    DocumentSymbol {
        name: node.name.clone(),
        detail: node.detail.clone(),
        kind: to_lsp_symbol_kind(node.kind),
        tags: None,
        deprecated: None,
        range: range(node.range),
        selection_range: range(node.selection_range),
        children: Some(
            node.children
                .iter()
                .map(|c| to_document_symbol(index, text, c))
                .collect(),
        ),
    }
}
