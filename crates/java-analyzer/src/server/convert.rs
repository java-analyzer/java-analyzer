use std::collections::HashMap;

use ide::{
    Analysis, BinaryOrigin, BinaryTarget, Cancellable, CompletionItem, CompletionItemKind,
    CompletionResolveTarget, FileId, SmolStr, ast_id_to_u32,
};
use line_index::LineIndex;
use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionProviderCapability, CompletionItemLabelDetails,
    CompletionItemTag, CompletionOptions, CompletionTextEdit, DiagnosticSeverity,
    DocumentChangeOperation, DocumentChanges, DocumentHighlightKind, DocumentSymbol,
    HoverProviderCapability, ImplementationProviderCapability, InsertTextFormat, Location, OneOf,
    OptionalVersionedTextDocumentIdentifier, PrepareRenameResponse, RenameFile, RenameOptions,
    ResourceOp, ServerCapabilities, SymbolKind, TextDocumentEdit, TextDocumentSyncCapability,
    TextDocumentSyncKind, TypeDefinitionProviderCapability, Uri, WorkspaceEdit,
};
use serde::{Deserialize, Serialize};

use crate::convert::{path_to_uri, text_range_to_range_with_index};

use super::state::{CompletionClientCaps, GlobalState, GlobalStateSnapshot};

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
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

pub(super) fn to_lsp_document_highlight(
    index: &LineIndex,
    text: &str,
    highlight: ide::DocumentHighlight,
) -> lsp_types::DocumentHighlight {
    lsp_types::DocumentHighlight {
        range: text_range_to_range_with_index(
            index,
            text,
            highlight.range.start().into(),
            highlight.range.end().into(),
        ),
        kind: Some(match highlight.kind {
            ide::HighlightKind::Read => DocumentHighlightKind::READ,
            ide::HighlightKind::Write => DocumentHighlightKind::WRITE,
        }),
    }
}

pub(super) fn to_lsp_workspace_symbol(
    uri: Uri,
    index: &LineIndex,
    text: &str,
    sym: ide::WorkspaceSymbol,
) -> lsp_types::WorkspaceSymbol {
    let range = text_range_to_range_with_index(
        index,
        text,
        sym.focus_range.start().into(),
        sym.focus_range.end().into(),
    );
    lsp_types::WorkspaceSymbol {
        name: sym.name.to_string(),
        kind: to_lsp_symbol_kind(sym.kind),
        tags: None,
        container_name: (!sym.container_name.is_empty()).then_some(sym.container_name),
        location: OneOf::Left(Location { uri, range }),
        data: None,
    }
}

pub(super) fn to_prepare_rename_response(
    index: &LineIndex,
    text: &str,
    prep: ide::PrepareRenameResult,
) -> PrepareRenameResponse {
    PrepareRenameResponse::RangeWithPlaceholder {
        range: text_range_to_range_with_index(
            index,
            text,
            prep.range.start().into(),
            prep.range.end().into(),
        ),
        placeholder: prep.placeholder.to_string(),
    }
}

#[expect(
    clippy::mutable_key_type,
    reason = "lsp_types::WorkspaceEdit::changes requires HashMap<Uri, Vec<TextEdit>>"
)]
pub(super) fn to_lsp_workspace_edit(
    snap: &GlobalStateSnapshot,
    change: ide::WorkspaceChange,
) -> Cancellable<WorkspaceEdit> {
    let applicable_rename = change.file_rename.as_ref().and_then(|fr| {
        let old_path = snap.file_path(fr.file_id)?;
        let expected_name = format!("{}.java", fr.old_type_name);
        if old_path.file_name().and_then(|n| n.to_str()) != Some(expected_name.as_str()) {
            return None;
        }
        let old_uri = snap.file_urls.get(&fr.file_id)?.clone();
        let new_path = old_path.with_file_name(format!("{}.java", fr.new_type_name));
        let new_uri = path_to_uri(&new_path)?;
        Some((old_uri, new_uri))
    });

    let mut per_file: Vec<(Uri, Option<i32>, Vec<lsp_types::TextEdit>)> =
        Vec::with_capacity(change.edits.len());
    for (file_id, edits) in change.edits {
        let Some((uri, version)) = snap.file_uri_and_version(file_id) else {
            continue;
        };
        let text = snap.analysis.file_text(file_id)?;
        let index = snap.line_index(file_id, &text);
        let lsp_edits = edits
            .into_iter()
            .map(|edit| lsp_types::TextEdit {
                range: text_range_to_range_with_index(
                    &index,
                    &text,
                    edit.range.start().into(),
                    edit.range.end().into(),
                ),
                new_text: edit.new_text,
            })
            .collect();
        per_file.push((uri, version, lsp_edits));
    }

    if let Some((old_uri, new_uri)) = applicable_rename {
        if snap.supports_rename_resource_op {
            let mut ops: Vec<DocumentChangeOperation> = Vec::with_capacity(per_file.len() + 1);
            for (uri, version, edits) in per_file {
                ops.push(DocumentChangeOperation::Edit(TextDocumentEdit {
                    text_document: OptionalVersionedTextDocumentIdentifier { uri, version },
                    edits: edits.into_iter().map(OneOf::Left).collect(),
                }));
            }
            ops.push(DocumentChangeOperation::Op(ResourceOp::Rename(
                RenameFile {
                    old_uri,
                    new_uri,
                    options: None,
                    annotation_id: None,
                },
            )));
            return Ok(WorkspaceEdit {
                document_changes: Some(DocumentChanges::Operations(ops)),
                ..Default::default()
            });
        }
        tracing::debug!(
            old_uri = %old_uri.as_str(),
            new_uri = %new_uri.as_str(),
            "skipping top-level .java file rename because client does not advertise resourceOperations rename"
        );
    }

    let changes: HashMap<Uri, Vec<lsp_types::TextEdit>> = per_file
        .into_iter()
        .map(|(uri, _version, edits)| (uri, edits))
        .collect();
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}
