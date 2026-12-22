use std::{borrow::Cow, path::PathBuf, sync::Arc};

use ide::{Cancellable, FileId, NavigationTarget, TypeHierarchyNode, ast_id_from_u32};
use line_index::LineIndex;
use lsp_types::{
    CompletionParams, CompletionResponse, DocumentHighlight, DocumentHighlightParams,
    DocumentSymbolParams, DocumentSymbolResponse, Documentation, GotoDefinitionParams,
    GotoDefinitionResponse, Hover, HoverContents, HoverParams, Location, MarkupContent,
    MarkupKind, PrepareRenameResponse, Range, ReferenceParams, RenameParams,
    TextDocumentPositionParams, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri, WorkspaceEdit,
    WorkspaceSymbolParams, WorkspaceSymbolResponse,
    request::{
        GotoImplementationParams, GotoImplementationResponse, GotoTypeDefinitionParams,
        GotoTypeDefinitionResponse,
    },
};
use rustc_hash::FxHashMap;

use crate::{
    classpath_loader::{lookup_binary_javadoc, materialize_binary_location},
    convert::{path_to_uri, position_to_offset_with_index, text_range_to_range_with_index},
};

use super::{
    HandlerError,
    convert::{
        CompletionResolveData, to_document_symbol, to_lsp_completion_item,
        to_lsp_document_highlight, to_lsp_symbol_kind, to_lsp_workspace_edit,
        to_lsp_workspace_symbol, to_prepare_rename_response,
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

    fn cached_file_text(
        &self,
        cache: &mut FxHashMap<FileId, Arc<String>>,
        file_id: FileId,
    ) -> Cancellable<Arc<String>> {
        if let Some(text) = cache.get(&file_id) {
            return Ok(Arc::clone(text));
        }
        let text = self.analysis.file_text(file_id)?;
        cache.insert(file_id, Arc::clone(&text));
        Ok(text)
    }

    pub(super) fn references(
        &self,
        params: ReferenceParams,
    ) -> Cancellable<Option<Vec<Location>>> {
        let Some((file_id, offset)) = self.position_offset(&params.text_document_position)? else {
            return Ok(None);
        };
        let refs = self.analysis.find_references(
            file_id,
            offset,
            params.context.include_declaration,
        )?;
        if refs.is_empty() {
            return Ok(None);
        }

        let mut text_cache = FxHashMap::default();
        let mut locations = Vec::with_capacity(refs.len());
        for loc in refs {
            let Some(uri) = self.file_urls.get(&loc.file_id).cloned() else {
                continue;
            };
            let text = self.cached_file_text(&mut text_cache, loc.file_id)?;
            let index = self.line_index(loc.file_id, &text);
            let range = text_range_to_range_with_index(
                &index,
                &text,
                loc.range.start().into(),
                loc.range.end().into(),
            );
            locations.push(Location { uri, range });
        }

        if locations.is_empty() {
            Ok(None)
        } else {
            Ok(Some(locations))
        }
    }

    pub(super) fn document_highlight(
        &self,
        params: DocumentHighlightParams,
    ) -> Cancellable<Option<Vec<DocumentHighlight>>> {
        let Some((file_id, offset)) =
            self.position_offset(&params.text_document_position_params)?
        else {
            return Ok(None);
        };
        let highlights = self.analysis.document_highlights(file_id, offset)?;
        if highlights.is_empty() {
            return Ok(None);
        }
        let text = self.analysis.file_text(file_id)?;
        let index = self.line_index(file_id, &text);
        Ok(Some(
            highlights
                .into_iter()
                .map(|h| to_lsp_document_highlight(&index, &text, h))
                .collect(),
        ))
    }

    pub(super) fn workspace_symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Cancellable<Option<WorkspaceSymbolResponse>> {
        const WORKSPACE_SYMBOL_LIMIT: usize = 200;
        let symbols = self
            .analysis
            .workspace_symbols(&params.query, WORKSPACE_SYMBOL_LIMIT)?;
        let mut text_cache = FxHashMap::default();
        let mut items = Vec::with_capacity(symbols.len());
        for sym in symbols {
            let Some(uri) = self.file_urls.get(&sym.file_id).cloned() else {
                continue;
            };
            let text = self.cached_file_text(&mut text_cache, sym.file_id)?;
            let index = self.line_index(sym.file_id, &text);
            items.push(to_lsp_workspace_symbol(uri, &index, &text, sym));
        }
        Ok(Some(WorkspaceSymbolResponse::Nested(items)))
    }

    pub(super) fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>, HandlerError> {
        let Some((file_id, offset)) = self.position_offset(&params)? else {
            return Ok(None);
        };
        match self.analysis.prepare_rename(file_id, offset)? {
            Ok(prep) => {
                let text = self.analysis.file_text(file_id)?;
                let index = self.line_index(file_id, &text);
                Ok(Some(to_prepare_rename_response(&index, &text, prep)))
            }
            Err(err) => Err(HandlerError::RequestFailed(err.message)),
        }
    }

    pub(super) fn rename(
        &self,
        params: RenameParams,
    ) -> Result<Option<WorkspaceEdit>, HandlerError> {
        let Some((file_id, offset)) = self.position_offset(&params.text_document_position)? else {
            return Ok(None);
        };
        match self.analysis.rename(file_id, offset, &params.new_name)? {
            Ok(change) => Ok(Some(to_lsp_workspace_edit(self, change)?)),
            Err(err) => Err(HandlerError::RequestFailed(err.message)),
        }
    }
}
