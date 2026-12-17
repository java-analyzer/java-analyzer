use std::{borrow::Cow, path::PathBuf};

use ide::{Cancellable, FileId, NavigationTarget, TypeHierarchyNode, ast_id_from_u32};
use line_index::LineIndex;
use lsp_types::{
    CompletionParams, CompletionResponse, DocumentSymbolParams, DocumentSymbolResponse,
    Documentation, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents, HoverParams,
    Location, MarkupContent, MarkupKind, Range, TextDocumentPositionParams, TypeHierarchyItem,
    TypeHierarchyPrepareParams, TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri,
    request::{
        GotoImplementationParams, GotoImplementationResponse, GotoTypeDefinitionParams,
        GotoTypeDefinitionResponse,
    },
};

use crate::{
    classpath_loader::{lookup_binary_javadoc, materialize_binary_location},
    convert::{path_to_uri, position_to_offset_with_index, text_range_to_range_with_index},
};

use super::{
    convert::{
        CompletionResolveData, to_document_symbol, to_lsp_completion_item, to_lsp_symbol_kind,
    },
    state::GlobalStateSnapshot,
};

impl GlobalStateSnapshot {
    pub(super) fn line_index(&self, file_id: FileId, text: &str) -> Cow<'_, LineIndex> {
        match self.line_indexes.get(&file_id) {
            Some(index) => Cow::Borrowed(index.as_ref()),
            None => Cow::Owned(LineIndex::new(text)),
        }
    }

    fn position_offset(
        &self,
        pos: &TextDocumentPositionParams,
    ) -> Cancellable<Option<(FileId, u32)>> {
        let Some(&file_id) = self.files.get(&pos.text_document.uri) else {
            return Ok(None);
        };
        let text = self.analysis.file_text(file_id)?;
        let index = self.line_index(file_id, &text);
        Ok(position_to_offset_with_index(&index, &text, pos.position).map(|off| (file_id, off)))
    }

    fn resolve_navigation_target(
        &self,
        target: NavigationTarget,
    ) -> Cancellable<Option<(Uri, Range, Range)>> {
        match target {
            NavigationTarget::Source {
                file_id,
                full_range,
                focus_range,
            } => {
                let Some(target_uri) = self.file_urls.get(&file_id).cloned() else {
                    return Ok(None);
                };
                let target_text = self.analysis.file_text(file_id)?;
                let target_index = self.line_index(file_id, &target_text);
                let lsp_full = text_range_to_range_with_index(
                    &target_index,
                    &target_text,
                    full_range.start().into(),
                    full_range.end().into(),
                );
                let lsp_focus = text_range_to_range_with_index(
                    &target_index,
                    &target_text,
                    focus_range.start().into(),
                    focus_range.end().into(),
                );
                Ok(Some((target_uri, lsp_full, lsp_focus)))
            }
            NavigationTarget::Binary(bin_target) => {
                let Some((path, source, range_opt)) = materialize_binary_location(
                    &self.classpath_index,
                    self.resolved_jdk.as_deref().map(PathBuf::as_path),
                    &self.jar_companions,
                    &bin_target,
                ) else {
                    return Ok(None);
                };
                let Some(target_uri) = path_to_uri(&path) else {
                    return Ok(None);
                };
                let range = match range_opt {
                    Some(text_range) => {
                        let target_index = LineIndex::new(&source);
                        text_range_to_range_with_index(
                            &target_index,
                            &source,
                            text_range.start().into(),
                            text_range.end().into(),
                        )
                    }
                    None => Range::default(),
                };
                Ok(Some((target_uri, range, range)))
            }
        }
    }

    fn resolve_navigation_target_to_location(
        &self,
        target: NavigationTarget,
    ) -> Cancellable<Option<Location>> {
        Ok(self
            .resolve_navigation_target(target)?
            .map(|(uri, _full_range, focus_range)| Location {
                uri,
                range: focus_range,
            }))
    }

    fn type_hierarchy_node_to_item(
        &self,
        node: TypeHierarchyNode,
    ) -> Cancellable<Option<TypeHierarchyItem>> {
        let Some((uri, full_range, focus_range)) = self.resolve_navigation_target(node.target)?
        else {
            return Ok(None);
        };
        Ok(Some(TypeHierarchyItem {
            name: node.name.to_string(),
            kind: to_lsp_symbol_kind(node.kind),
            tags: None,
            detail: Some(node.qualified_name.clone()),
            uri,
            range: full_range,
            selection_range: focus_range,
            data: Some(serde_json::Value::String(node.qualified_name)),
        }))
    }

    fn type_hierarchy_nodes_to_items(
        &self,
        nodes: Vec<TypeHierarchyNode>,
    ) -> Cancellable<Vec<TypeHierarchyItem>> {
        let mut items = Vec::with_capacity(nodes.len());
        for node in nodes {
            if let Some(item) = self.type_hierarchy_node_to_item(node)? {
                items.push(item);
            }
        }
        Ok(items)
    }

    pub(super) fn document_symbols(
        &self,
        params: DocumentSymbolParams,
    ) -> Cancellable<Option<DocumentSymbolResponse>> {
        let Some(&file_id) = self.files.get(&params.text_document.uri) else {
            return Ok(None);
        };
        let text = self.analysis.file_text(file_id)?;
        let index = self.line_index(file_id, &text);
        let symbols = self
            .analysis
            .document_symbols(file_id)?
            .iter()
            .map(|node| to_document_symbol(&index, &text, node))
            .collect();
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    pub(super) fn hover(&self, params: HoverParams) -> Cancellable<Option<Hover>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let Some(mut result) = self.analysis.hover(file_id, offset)? else {
            return Ok(None);
        };
        if let Some(target) = &result.binary_target
            && let Some(javadoc) = lookup_binary_javadoc(
                self.resolved_jdk.as_deref().map(PathBuf::as_path),
                &self.jar_companions,
                target,
            )
        {
            result.content = ide::append_javadoc_to_hover(&result.content, &javadoc);
        }
        Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: result.content,
            }),
            range: None,
        }))
    }

    pub(super) fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Cancellable<Option<GotoDefinitionResponse>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let Some(target) = self.analysis.goto_definition(file_id, offset)? else {
            return Ok(None);
        };
        Ok(self
            .resolve_navigation_target_to_location(target)?
            .map(GotoDefinitionResponse::Scalar))
    }

    pub(super) fn goto_implementation(
        &self,
        params: GotoImplementationParams,
    ) -> Cancellable<Option<GotoImplementationResponse>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let targets = self.analysis.goto_implementation(file_id, offset)?;
        let mut locations = Vec::with_capacity(targets.len());
        for target in targets {
            if let Some(loc) = self.resolve_navigation_target_to_location(target)? {
                locations.push(loc);
            }
        }
        if locations.is_empty() {
            Ok(None)
        } else {
            Ok(Some(GotoImplementationResponse::Array(locations)))
        }
    }

    pub(super) fn goto_type_definition(
        &self,
        params: GotoTypeDefinitionParams,
    ) -> Cancellable<Option<GotoTypeDefinitionResponse>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let Some(target) = self.analysis.goto_type_definition(file_id, offset)? else {
            return Ok(None);
        };
        Ok(self
            .resolve_navigation_target_to_location(target)?
            .map(GotoTypeDefinitionResponse::Scalar))
    }

    pub(super) fn prepare_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Cancellable<Option<Vec<TypeHierarchyItem>>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let Some(node) = self.analysis.prepare_type_hierarchy(file_id, offset)? else {
            return Ok(None);
        };
        Ok(self
            .type_hierarchy_node_to_item(node)?
            .map(|item| vec![item]))
    }

    pub(super) fn type_hierarchy_supertypes(
        &self,
        params: TypeHierarchySupertypesParams,
    ) -> Cancellable<Option<Vec<TypeHierarchyItem>>> {
        let Some(fqn) = params
            .item
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
        else {
            return Ok(None);
        };
        let nodes = self.analysis.type_hierarchy_supertypes(fqn)?;
        Ok(Some(self.type_hierarchy_nodes_to_items(nodes)?))
    }

    pub(super) fn type_hierarchy_subtypes(
        &self,
        params: TypeHierarchySubtypesParams,
    ) -> Cancellable<Option<Vec<TypeHierarchyItem>>> {
        let Some(fqn) = params
            .item
            .data
            .as_ref()
            .and_then(serde_json::Value::as_str)
        else {
            return Ok(None);
        };
        let nodes = self.analysis.type_hierarchy_subtypes(fqn)?;
        Ok(Some(self.type_hierarchy_nodes_to_items(nodes)?))
    }

    pub(super) fn completion(
        &self,
        params: CompletionParams,
    ) -> Cancellable<Option<CompletionResponse>> {
        let Some((file_id, offset)) = self.position_offset(&params.text_document_position)? else {
            return Ok(None);
        };
        let Some(list) = self.analysis.completions(file_id, offset)? else {
            return Ok(None);
        };
        let text = self.analysis.file_text(file_id)?;
        let index = self.line_index(file_id, &text);
        let items = list
            .items
            .into_iter()
            .map(|item| to_lsp_completion_item(&index, &text, self.completion_caps, item))
            .collect();
        Ok(Some(CompletionResponse::List(lsp_types::CompletionList {
            is_incomplete: list.is_incomplete,
            items,
        })))
    }

    pub(super) fn resolve_completion_item(
        &self,
        mut item: lsp_types::CompletionItem,
    ) -> Cancellable<lsp_types::CompletionItem> {
        let Some(data) = item.data.clone() else {
            return Ok(item);
        };
        let Ok(payload) = serde_json::from_value::<CompletionResolveData>(data) else {
            return Ok(item);
        };

        let mut doc = match payload.workspace {
            Some((file_id, ast_id)) => self
                .analysis
                .resolve_completion_doc(FileId(file_id), ast_id_from_u32(ast_id))?,
            None => None,
        };
        if doc.is_none()
            && let Some(binary) = payload.binary
        {
            let target = binary.into_binary_target();
            doc = lookup_binary_javadoc(
                self.resolved_jdk.as_deref().map(PathBuf::as_path),
                &self.jar_companions,
                &target,
            );
        }

        if let Some(doc) = doc
            && !doc.trim().is_empty()
        {
            item.documentation = Some(Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value: doc,
            }));
        }
        Ok(item)
    }
}
