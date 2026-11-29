use std::{
    any::Any,
    borrow::Cow,
    collections::BTreeMap,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::Arc,
    thread::{self, JoinHandle},
};

use ide::{
    Analysis, AnalysisHost, BinaryOrigin, BinaryTarget, Cancellable, Cancelled, ClasspathIndex,
    CompletionItem, CompletionItemKind, CompletionResolveTarget, FileId, FileOrigin, LanguageLevel,
    ModuleGraphData, ModuleId, NavigationTarget, RootScope, SmolStr, TypeHierarchyNode,
    ast_id_from_u32, ast_id_to_u32, is_path_within, normalize_rel_path,
};
use line_index::LineIndex;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::{
    CompletionItemLabelDetails, CompletionItemTag, CompletionOptions, CompletionParams,
    CompletionResponse, CompletionTextEdit, DiagnosticSeverity, DocumentSymbol,
    DocumentSymbolParams, DocumentSymbolResponse, Documentation, GotoDefinitionParams,
    GotoDefinitionResponse, Hover, HoverContents, HoverParams, HoverProviderCapability,
    ImplementationProviderCapability, InitializeParams, InsertTextFormat, Location, MarkupContent,
    MarkupKind, OneOf, PublishDiagnosticsParams, Range, ServerCapabilities, SymbolKind,
    TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind,
    TypeDefinitionProviderCapability, TypeHierarchyItem, TypeHierarchyPrepareParams,
    TypeHierarchySubtypesParams, TypeHierarchySupertypesParams, Uri,
    notification::{
        DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
        PublishDiagnostics,
    },
    request::{
        Completion, DocumentSymbolRequest, GotoDefinition, GotoImplementation,
        GotoImplementationParams, GotoImplementationResponse, GotoTypeDefinition,
        GotoTypeDefinitionParams, GotoTypeDefinitionResponse, HoverRequest, Request as _,
        ResolveCompletionItem, TypeHierarchyPrepare, TypeHierarchySubtypes,
        TypeHierarchySupertypes,
    },
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::{
    classpath_loader::{
        JarCompanions, load_classpath, lookup_binary_javadoc, materialize_binary_location,
    },
    convert::{
        path_to_uri, position_to_offset_with_index, text_range_to_range_with_index, uri_to_path,
    },
    workspace_config::{WorkspaceProbe, parse_shebang_level, probe_workspace},
};

/// Maximum number of concurrent read-only LSP request worker threads.
const MAX_INFLIGHT_WORKERS: usize = 16;

/// Client-advertised completion formatting capabilities captured during `initialize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompletionClientCaps {
    pub snippet_support: bool,
    pub label_details_support: bool,
}

impl CompletionClientCaps {
    fn from_initialize_params(params: &InitializeParams) -> Self {
        let item = params
            .capabilities
            .text_document
            .as_ref()
            .and_then(|td| td.completion.as_ref())
            .and_then(|c| c.completion_item.as_ref());
        Self {
            snippet_support: item.and_then(|c| c.snippet_support).unwrap_or(false),
            label_details_support: item.and_then(|c| c.label_details_support).unwrap_or(false),
        }
    }
}

/// All mutable server state. Lives on the main loop thread only.
pub struct GlobalState {
    host: AnalysisHost,
    files: Arc<FxHashMap<Uri, FileId>>,
    file_urls: Arc<FxHashMap<FileId, Uri>>,
    line_indexes: Arc<FxHashMap<FileId, Arc<LineIndex>>>,
    classpath_index: Arc<ClasspathIndex>,
    jar_companions: Arc<JarCompanions>,
    resolved_jdk: Option<Arc<PathBuf>>,
    open_files: FxHashSet<Uri>,
    next_file_id: u32,
    workspace_probe: Option<WorkspaceProbe>,
    completion_caps: CompletionClientCaps,
}

/// Immutable snapshot of [`GlobalState`] sent to background request workers.
struct GlobalStateSnapshot {
    analysis: Analysis,
    files: Arc<FxHashMap<Uri, FileId>>,
    file_urls: Arc<FxHashMap<FileId, Uri>>,
    line_indexes: Arc<FxHashMap<FileId, Arc<LineIndex>>>,
    classpath_index: Arc<ClasspathIndex>,
    jar_companions: Arc<JarCompanions>,
    resolved_jdk: Option<Arc<PathBuf>>,
    completion_caps: CompletionClientCaps,
}

impl Default for GlobalState {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalState {
    pub fn new() -> Self {
        Self {
            host: AnalysisHost::new(),
            files: Arc::new(FxHashMap::default()),
            file_urls: Arc::new(FxHashMap::default()),
            line_indexes: Arc::new(FxHashMap::default()),
            classpath_index: Arc::new(ClasspathIndex::default()),
            jar_companions: Arc::new(JarCompanions::default()),
            resolved_jdk: None,
            open_files: FxHashSet::default(),
            next_file_id: 0,
            workspace_probe: None,
            completion_caps: CompletionClientCaps::default(),
        }
    }

    pub fn set_completion_caps(&mut self, caps: CompletionClientCaps) {
        self.completion_caps = caps;
    }

    pub fn with_workspace(workspace_dir: &Path) -> Self {
        let mut state = Self::new();
        state.set_workspace_root(workspace_dir);
        state
    }

    pub fn set_workspace_root(&mut self, workspace_dir: &Path) {
        let probe = probe_workspace(workspace_dir);
        self.apply_workspace_probe(probe);
    }

    pub fn apply_workspace_probe(&mut self, mut probe: WorkspaceProbe) {
        for rel_path in probe.file_paths.keys() {
            let abs_path = probe.workspace_dir.join(rel_path);
            let Some(uri) = path_to_uri(&abs_path) else {
                continue;
            };
            if !self.open_files.contains(&uri) {
                let text = probe
                    .file_contents
                    .get(rel_path)
                    .map(Arc::clone)
                    .or_else(|| fs::read_to_string(&abs_path).ok().map(Arc::new));
                if let Some(text) = text {
                    let (file_id, _) = self.ensure_file_id(&uri);
                    let level = parse_shebang_level(&text)
                        .unwrap_or_else(|| probe.language_level_for_path(&abs_path));
                    self.host.set_file_language_level(file_id, level);
                    self.set_file_text(file_id, text);
                }
            }
        }
        probe.file_contents.clear();
        let (classpath, companions) = load_classpath(&probe);
        let classpath = Arc::new(classpath);
        self.classpath_index = Arc::clone(&classpath);
        self.jar_companions = Arc::new(companions);
        self.resolved_jdk = probe.resolved_jdk.as_ref().map(|p| Arc::new(p.clone()));
        self.host.set_classpath_index(classpath);
        self.workspace_probe = Some(probe);
        self.sync_workspace_files();
    }

    pub fn workspace_probe(&self) -> Option<&WorkspaceProbe> {
        self.workspace_probe.as_ref()
    }

    fn snapshot(&self) -> GlobalStateSnapshot {
        GlobalStateSnapshot {
            analysis: self.host.analysis(),
            files: Arc::clone(&self.files),
            file_urls: Arc::clone(&self.file_urls),
            line_indexes: Arc::clone(&self.line_indexes),
            classpath_index: Arc::clone(&self.classpath_index),
            jar_companions: Arc::clone(&self.jar_companions),
            resolved_jdk: self.resolved_jdk.as_ref().map(Arc::clone),
            completion_caps: self.completion_caps,
        }
    }

    fn set_file_text(&mut self, file_id: FileId, text: Arc<String>) {
        Arc::make_mut(&mut self.line_indexes).insert(file_id, Arc::new(LineIndex::new(&text)));
        self.host.set_file_text(file_id, text);
    }

    fn line_index(&self, file_id: FileId, text: &str) -> Cow<'_, LineIndex> {
        match self.line_indexes.get(&file_id) {
            Some(index) => Cow::Borrowed(index.as_ref()),
            None => Cow::Owned(LineIndex::new(text)),
        }
    }

    fn ensure_file_id(&mut self, uri: &Uri) -> (FileId, bool) {
        if let Some(&id) = self.files.get(uri) {
            return (id, false);
        }
        let id = FileId(self.next_file_id);
        self.next_file_id += 1;
        Arc::make_mut(&mut self.files).insert(uri.clone(), id);
        Arc::make_mut(&mut self.file_urls).insert(id, uri.clone());
        (id, true)
    }

    fn sync_workspace_files(&mut self) {
        let mut ids: Vec<FileId> = self.file_urls.keys().copied().collect();
        ids.sort();

        let Some(probe) = &self.workspace_probe else {
            self.host.set_workspace_files(Arc::new(ids));
            self.host
                .set_workspace_module_graph(Arc::new(ModuleGraphData::default()));
            return;
        };

        if probe.layout.modules.is_empty() {
            self.host.set_workspace_files(Arc::new(ids));
            self.host
                .set_workspace_module_graph(Arc::new(ModuleGraphData::default()));
            return;
        }

        let fallback_module = probe
            .layout
            .modules
            .iter()
            .find(|m| m.rel_path == ".")
            .unwrap_or(&probe.layout.modules[0])
            .id;

        let mut by_module: BTreeMap<ModuleId, Vec<FileId>> = probe
            .layout
            .modules
            .iter()
            .map(|m| (m.id, Vec::new()))
            .collect();

        let mut graph = probe.layout.to_module_graph_data();
        // Rebuild `file_origins` keyed by `GlobalState`'s live `FileId`s so newly opened
        // buffers, closed/deleted files, and pre-probe files stay synchronized.
        graph.file_origins.clear();

        for file_id in ids {
            let origin = self
                .file_urls
                .get(&file_id)
                .and_then(uri_to_path)
                .and_then(|file_path| {
                    let rel = file_path.strip_prefix(&probe.workspace_dir).ok()?;
                    let norm = normalize_rel_path(&rel.to_string_lossy());
                    if let Some((module, src)) = probe.layout.enclosing_source_root(&norm) {
                        return Some(FileOrigin {
                            module_id: module.id,
                            scope: src.scope,
                            release_override: src.release_override,
                        });
                    }
                    let mod_id = probe
                        .layout
                        .modules
                        .iter()
                        .filter(|module| is_path_within(&norm, &module.rel_path))
                        .max_by_key(|module| {
                            if module.rel_path == "." {
                                0
                            } else {
                                module.rel_path.len()
                            }
                        })
                        .map(|module| module.id)
                        .unwrap_or(fallback_module);
                    Some(FileOrigin {
                        module_id: mod_id,
                        scope: RootScope::from_path(&norm),
                        release_override: None,
                    })
                })
                .unwrap_or(FileOrigin {
                    module_id: fallback_module,
                    scope: RootScope::Main,
                    release_override: None,
                });

            by_module.entry(origin.module_id).or_default().push(file_id);
            graph.file_origins.insert(file_id, origin);
        }

        let modules = by_module
            .into_iter()
            .map(|(id, file_ids)| (id, Arc::new(file_ids)))
            .collect();
        self.host.set_workspace_modules(modules);
        self.host.set_workspace_module_graph(Arc::new(graph));
    }

    fn language_level_for(&self, uri: &Uri, text: &str) -> LanguageLevel {
        parse_shebang_level(text)
            .or_else(|| {
                let probe = self.workspace_probe.as_ref()?;
                let path = uri_to_path(uri)?;
                Some(probe.language_level_for_path(&path))
            })
            .unwrap_or_else(LanguageLevel::latest)
    }

    pub fn set_text(&mut self, uri: &Uri, text: String) {
        let level = self.language_level_for(uri, &text);
        let (file_id, is_new) = self.ensure_file_id(uri);
        self.open_files.insert(uri.clone());
        self.host.set_file_language_level(file_id, level);
        self.set_file_text(file_id, Arc::new(text));
        if is_new {
            self.sync_workspace_files();
        }
    }

    pub fn close(&mut self, uri: &Uri) {
        self.open_files.remove(uri);
        let Some(&file_id) = self.files.get(uri) else {
            return;
        };

        if let Some(path) = uri_to_path(uri)
            && let Ok(disk_text) = fs::read_to_string(&path)
        {
            let level = self.language_level_for(uri, &disk_text);
            self.host.set_file_language_level(file_id, level);
            self.set_file_text(file_id, Arc::new(disk_text));
            return;
        }

        // Non-disk / deleted file: drop it from the workspace index and clean up its database entry.
        Arc::make_mut(&mut self.files).remove(uri);
        Arc::make_mut(&mut self.file_urls).remove(&file_id);
        Arc::make_mut(&mut self.line_indexes).remove(&file_id);
        self.sync_workspace_files();
        self.host.remove_file(file_id);
    }

    pub fn diagnostics(&self, uri: &Uri, version: Option<i32>) -> PublishDiagnosticsParams {
        let mut diagnostics: Vec<lsp_types::Diagnostic> = if self.open_files.contains(uri) {
            match self.files.get(uri) {
                Some(&file_id) => {
                    let analysis = self.host.analysis();
                    match analysis.file_text(file_id) {
                        Ok(text) => {
                            let index = self.line_index(file_id, &text);
                            let rel_path = self.workspace_probe.as_ref().and_then(|probe| {
                                let file_path = uri_to_path(uri)?;
                                let rel = file_path.strip_prefix(&probe.workspace_dir).ok()?;
                                Some(normalize_rel_path(&rel.to_string_lossy()))
                            });
                            let layout_ctx = match (&self.workspace_probe, &rel_path) {
                                (Some(probe), Some(norm)) => Some((&probe.layout, norm.as_str())),
                                _ => None,
                            };

                            let mut diags: Vec<lsp_types::Diagnostic> = analysis
                                .diagnostics_with_layout(file_id, layout_ctx)
                                .unwrap_or_default()
                                .into_iter()
                                .map(|d| {
                                    self.to_lsp_diagnostic(
                                        file_id,
                                        uri,
                                        &text,
                                        &index,
                                        &analysis,
                                        d,
                                    )
                                })
                                .collect();

                            // Surface workspace-level conflicts
                            if let Some(probe) = &self.workspace_probe {
                                for conflict in &probe.conflicts {
                                    diags.push(lsp_types::Diagnostic {
                                        range: text_range_to_range_with_index(&index, &text, 0, 0),
                                        severity: Some(DiagnosticSeverity::WARNING),
                                        source: Some("java-analyzer".to_string()),
                                        message: conflict.diagnostic_message(),
                                        ..Default::default()
                                    });
                                }
                            }

                            diags
                        }
                        Err(Cancelled) => Vec::new(),
                    }
                }
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        diagnostics.sort_by(|a, b| {
            (
                a.range.start.line,
                a.range.start.character,
                a.range.end.line,
                a.range.end.character,
                a.message.as_str(),
            )
                .cmp(&(
                    b.range.start.line,
                    b.range.start.character,
                    b.range.end.line,
                    b.range.end.character,
                    b.message.as_str(),
                ))
        });
        diagnostics.dedup_by(|a, b| a.range == b.range && a.message == b.message);
        PublishDiagnosticsParams {
            uri: uri.clone(),
            diagnostics,
            version,
        }
    }

    fn to_lsp_diagnostic(
        &self,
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
                    self.file_urls.get(&rel.file_id)?.clone()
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
                    let rel_index = self.line_index(rel.file_id, &rel_text);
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

    #[cfg(test)]
    fn document_symbols(&self, params: DocumentSymbolParams) -> Option<DocumentSymbolResponse> {
        self.snapshot().document_symbols(params).unwrap_or(None)
    }

    #[cfg(test)]
    fn hover(&self, params: HoverParams) -> Option<Hover> {
        self.snapshot().hover(params).unwrap_or(None)
    }

    #[cfg(test)]
    fn goto_definition(&self, params: GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        self.snapshot().goto_definition(params).unwrap_or(None)
    }
}

impl GlobalStateSnapshot {
    fn line_index(&self, file_id: FileId, text: &str) -> Cow<'_, LineIndex> {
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

    fn document_symbols(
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

    fn hover(&self, params: HoverParams) -> Cancellable<Option<Hover>> {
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

    fn goto_definition(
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

    fn goto_implementation(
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

    fn goto_type_definition(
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

    fn prepare_type_hierarchy(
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

    fn type_hierarchy_supertypes(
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

    fn type_hierarchy_subtypes(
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

    fn completion(&self, params: CompletionParams) -> Cancellable<Option<CompletionResponse>> {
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

    fn resolve_completion_item(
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

pub fn capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
        type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(true),
            trigger_characters: Some(vec![".".to_string(), ":".to_string(), "@".to_string()]),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn capabilities_json() -> serde_json::Result<serde_json::Value> {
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
struct CompletionResolveData {
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<(u32, u32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binary: Option<BinaryTargetPayload>,
}

#[derive(Serialize, Deserialize)]
enum BinaryOriginPayload {
    Jdk { module_name: Option<String> },
    Jar { label: String },
}

#[derive(Serialize, Deserialize)]
struct BinaryTargetPayload {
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

    fn into_binary_target(self) -> BinaryTarget {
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

fn to_lsp_completion_item(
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

fn to_lsp_symbol_kind(kind: ide::SymbolKind) -> SymbolKind {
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
fn to_document_symbol(index: &LineIndex, text: &str, node: &ide::StructureNode) -> DocumentSymbol {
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

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

fn prune_finished_workers(workers: &mut Vec<JoinHandle<()>>) {
    let mut i = 0;
    while i < workers.len() {
        if workers[i].is_finished() {
            let handle = workers.swap_remove(i);
            let _ = handle.join();
        } else {
            i += 1;
        }
    }
}

fn join_all_workers(workers: &mut Vec<JoinHandle<()>>) {
    for handle in workers.drain(..) {
        let _ = handle.join();
    }
}

fn finish_pending_probe(
    pending_probe: &mut Option<JoinHandle<WorkspaceProbe>>,
    state: &mut GlobalState,
) {
    if let Some(handle) = pending_probe.take() {
        match handle.join() {
            Ok(probe) => state.apply_workspace_probe(probe),
            Err(payload) => {
                let msg = panic_message(&*payload);
                tracing::error!(panic = %msg, "panic while probing workspace");
            }
        }
    }
}

fn notification_needs_workspace(method: &str) -> bool {
    matches!(
        method,
        DidOpenTextDocument::METHOD | DidChangeTextDocument::METHOD | DidCloseTextDocument::METHOD
    )
}

/// Starts the LSP server over stdio, initializing stderr tracing.
pub fn run_stdio() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_ansi(false)
        .try_init();
    tracing::info!("Starting java-analyzer LSP server...");
    let (connection, io_threads) = Connection::stdio();
    run(connection)?;
    io_threads.join()?;
    tracing::info!("java-analyzer LSP server shut down");
    Ok(())
}

/// Runs the server main loop until the client requests shutdown/exit.
pub fn run(connection: Connection) -> anyhow::Result<()> {
    let init_params_val = connection.initialize(capabilities_json()?)?;

    let mut state = GlobalState::new();
    let mut pending_probe: Option<JoinHandle<WorkspaceProbe>> = None;
    match serde_json::from_value::<InitializeParams>(init_params_val) {
        Ok(init_params) => {
            state.set_completion_caps(CompletionClientCaps::from_initialize_params(&init_params));
            #[allow(deprecated)]
            let workspace_url = init_params
                .workspace_folders
                .as_ref()
                .and_then(|folders| folders.first())
                .map(|f| &f.uri)
                .or(init_params.root_uri.as_ref());
            if let Some(uri) = workspace_url
                && let Some(dir) = uri_to_path(uri)
            {
                pending_probe = Some(thread::spawn(move || probe_workspace(&dir)));
            }
        }
        Err(err) => {
            tracing::warn!(%err, "failed to parse InitializeParams");
        }
    }

    let mut workers: Vec<JoinHandle<()>> = Vec::new();

    for msg in &connection.receiver {
        prune_finished_workers(&mut workers);
        if pending_probe.as_ref().is_some_and(JoinHandle::is_finished) {
            finish_pending_probe(&mut pending_probe, &mut state);
        }

        match msg {
            Message::Request(req) => {
                if connection.handle_shutdown(&req)? {
                    join_all_workers(&mut workers);
                    if let Some(handle) = pending_probe.take() {
                        let _ = handle.join();
                    }
                    return Ok(());
                }
                finish_pending_probe(&mut pending_probe, &mut state);
                dispatch_request(&state, &connection, &mut workers, req)?;
            }
            Message::Notification(not) => {
                if notification_needs_workspace(&not.method) {
                    finish_pending_probe(&mut pending_probe, &mut state);
                }
                let method = not.method.clone();
                match catch_unwind(AssertUnwindSafe(|| handle_notification(&mut state, not))) {
                    Ok(Ok(outgoing_list)) => {
                        for outgoing in outgoing_list {
                            connection.sender.send(Message::Notification(outgoing))?;
                        }
                    }
                    Ok(Err(err)) => {
                        tracing::error!(method = %method, %err, "error while handling LSP notification");
                    }
                    Err(payload) => {
                        let msg = panic_message(&*payload);
                        tracing::error!(method = %method, panic = %msg, "panic while handling LSP notification");
                    }
                }
            }
            Message::Response(_) => {}
        }
    }

    join_all_workers(&mut workers);
    if let Some(handle) = pending_probe.take() {
        let _ = handle.join();
    }
    Ok(())
}

fn spawn_request_worker<F, S>(
    workers: &mut Vec<JoinHandle<()>>,
    id: RequestId,
    method: &'static str,
    work: F,
    send: S,
) where
    F: FnOnce() -> Cancellable<serde_json::Result<serde_json::Value>> + Send + 'static,
    S: FnOnce(Response) + Send + 'static,
{
    prune_finished_workers(workers);
    if workers.len() >= MAX_INFLIGHT_WORKERS {
        let oldest = workers.remove(0);
        let _ = oldest.join();
    }
    let handle = thread::spawn(move || {
        let response = match catch_unwind(AssertUnwindSafe(work)) {
            Ok(Ok(Ok(value))) => Response::new_ok(id, value),
            Ok(Ok(Err(err))) => {
                tracing::error!(method = %method, %err, "failed to serialize LSP response");
                Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    format!("failed to serialize {method} response: {err}"),
                )
            }
            Ok(Err(Cancelled)) => Response::new_err(
                id,
                ErrorCode::ContentModified as i32,
                "content modified".to_string(),
            ),
            Err(payload) => {
                let msg = panic_message(&*payload);
                tracing::error!(method = %method, panic = %msg, "panic while handling LSP request");
                Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    format!("internal error handling {method}: {msg}"),
                )
            }
        };
        send(response);
    });
    workers.push(handle);
}

fn dispatch_snapshot_request<R, F>(
    state: &GlobalState,
    connection: &Connection,
    workers: &mut Vec<JoinHandle<()>>,
    req: Request,
    handler: F,
) -> anyhow::Result<()>
where
    R: lsp_types::request::Request,
    R::Params: Send + 'static,
    R::Result: serde::Serialize,
    F: FnOnce(GlobalStateSnapshot, R::Params) -> Cancellable<R::Result> + Send + 'static,
{
    match cast_request::<R>(req) {
        Ok((id, params)) => {
            let snap = state.snapshot();
            let sender = connection.sender.clone();
            spawn_request_worker(
                workers,
                id,
                R::METHOD,
                move || Ok(serde_json::to_value(handler(snap, params)?)),
                move |resp| {
                    let _ = sender.send(Message::Response(resp));
                },
            );
        }
        Err(response) => connection.sender.send(Message::Response(response))?,
    }
    Ok(())
}

fn dispatch_request(
    state: &GlobalState,
    connection: &Connection,
    workers: &mut Vec<JoinHandle<()>>,
    req: Request,
) -> anyhow::Result<()> {
    match req.method.as_str() {
        HoverRequest::METHOD => {
            dispatch_snapshot_request::<HoverRequest, _>(state, connection, workers, req, |s, p| {
                s.hover(p)
            })?;
        }
        GotoDefinition::METHOD => {
            dispatch_snapshot_request::<GotoDefinition, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_definition(p),
            )?;
        }
        GotoImplementation::METHOD => {
            dispatch_snapshot_request::<GotoImplementation, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_implementation(p),
            )?;
        }
        GotoTypeDefinition::METHOD => {
            dispatch_snapshot_request::<GotoTypeDefinition, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.goto_type_definition(p),
            )?;
        }
        TypeHierarchyPrepare::METHOD => {
            dispatch_snapshot_request::<TypeHierarchyPrepare, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.prepare_type_hierarchy(p),
            )?;
        }
        TypeHierarchySupertypes::METHOD => {
            dispatch_snapshot_request::<TypeHierarchySupertypes, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.type_hierarchy_supertypes(p),
            )?;
        }
        TypeHierarchySubtypes::METHOD => {
            dispatch_snapshot_request::<TypeHierarchySubtypes, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.type_hierarchy_subtypes(p),
            )?;
        }
        DocumentSymbolRequest::METHOD => {
            dispatch_snapshot_request::<DocumentSymbolRequest, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.document_symbols(p),
            )?;
        }
        Completion::METHOD => {
            dispatch_snapshot_request::<Completion, _>(state, connection, workers, req, |s, p| {
                s.completion(p)
            })?;
        }
        ResolveCompletionItem::METHOD => {
            dispatch_snapshot_request::<ResolveCompletionItem, _>(
                state,
                connection,
                workers,
                req,
                |s, p| s.resolve_completion_item(p),
            )?;
        }
        _ => {
            let response = Response::new_err(
                req.id,
                ErrorCode::MethodNotFound as i32,
                format!("unsupported request: {}", req.method),
            );
            connection.sender.send(Message::Response(response))?;
        }
    }
    Ok(())
}

fn cast_request<R>(req: Request) -> Result<(RequestId, R::Params), Response>
where
    R: lsp_types::request::Request,
{
    let id = req.id.clone();
    req.extract(R::METHOD)
        .map_err(|e| Response::new_err(id, ErrorCode::InvalidParams as i32, e.to_string()))
}

fn publish(params: PublishDiagnosticsParams) -> anyhow::Result<Notification> {
    Ok(Notification::new(
        PublishDiagnostics::METHOD.to_string(),
        serde_json::to_value(params)?,
    ))
}

/// Applies a notification to `state` and returns the notifications to send in response.
fn handle_notification(
    state: &mut GlobalState,
    not: Notification,
) -> anyhow::Result<Vec<Notification>> {
    let mut outgoing = Vec::new();
    match not.method.as_str() {
        DidOpenTextDocument::METHOD => {
            let params: lsp_types::DidOpenTextDocumentParams = serde_json::from_value(not.params)?;
            let doc = params.text_document;
            state.set_text(&doc.uri, doc.text);
            outgoing.push(publish(state.diagnostics(&doc.uri, Some(doc.version)))?);
        }
        DidChangeTextDocument::METHOD => {
            let params: lsp_types::DidChangeTextDocumentParams =
                serde_json::from_value(not.params)?;
            let doc = params.text_document;
            // We advertise FULL sync, so the last change holds the whole document.
            if let Some(change) = params.content_changes.into_iter().last() {
                state.set_text(&doc.uri, change.text);
                outgoing.push(publish(state.diagnostics(&doc.uri, Some(doc.version)))?);
            }
        }
        DidCloseTextDocument::METHOD => {
            let params: lsp_types::DidCloseTextDocumentParams = serde_json::from_value(not.params)?;
            let uri = params.text_document.uri;
            state.close(&uri);
            // A closed file has no diagnostics from us: clear whatever the client shows.
            outgoing.push(publish(state.diagnostics(&uri, None))?);
        }
        _ => {}
    }
    Ok(outgoing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TestDir;
    use std::fs;

    #[test]
    fn surfaces_package_mismatch_and_conflict_diagnostics_in_lsp() {
        let dir = TestDir::new();
        dir.write(".java-version", "17\n");
        dir.write(".sdkmanrc", "java=21.0.2-tem\n");
        dir.write(
            "src/com/example/package-info.java",
            "package com.example;\n",
        );
        let bad_text = "package wrong.pkg;\npublic class Broken {}\n";
        let bad_file = dir.write("src/com/example/Broken.java", bad_text);

        let mut state = GlobalState::with_workspace(dir.path());
        let uri = path_to_uri(&bad_file).unwrap();
        state.set_text(&uri, bad_text.to_string());

        let pub_diags = state.diagnostics(&uri, Some(1));
        assert!(
            pub_diags
                .diagnostics
                .iter()
                .any(|d| d.severity == Some(DiagnosticSeverity::WARNING)
                    && d.message
                        .contains("Conflicting Java release specifications")),
            "Expected release conflict warning diagnostic, got: {:?}",
            pub_diags.diagnostics
        );
        assert!(
            pub_diags
                .diagnostics
                .iter()
                .any(|d| d.severity == Some(DiagnosticSeverity::ERROR)
                    && d.code
                        == Some(lsp_types::NumberOrString::String(
                            "workspace/package-mismatch".to_string()
                        ))
                    && d.message.contains("declared package 'wrong.pkg' does not match package-info.java package 'com.example'")
                    && d.message.contains("\nhelp: ")),
            "Expected package mismatch error diagnostic, got: {:?}",
            pub_diags.diagnostics
        );
    }

    #[test]
    fn package_mismatch_updates_live_without_disk_writes_or_reprobing() {
        let dir = TestDir::new();
        let pkg_info = dir.write(
            "src/com/example/package-info.java",
            "package com.example;\n",
        );
        let bad_text = "package wrong.pkg;\npublic class Live {}\n";
        let file_path = dir.write("src/com/example/Live.java", bad_text);

        let mut state = GlobalState::with_workspace(dir.path());
        let uri = path_to_uri(&file_path).unwrap();

        // Remove package-info.java on disk after initial probe: if `set_text` re-probed disk,
        // it would lose the authoritative package-info knowledge.
        fs::remove_file(&pkg_info).unwrap();

        // 1. Open with mismatched package -> error diagnostic reported.
        state.set_text(&uri, bad_text.to_string());
        let diags = state.diagnostics(&uri, Some(1));
        assert!(
            diags.diagnostics.iter().any(|d| {
                d.severity == Some(DiagnosticSeverity::ERROR)
                    && d.message.contains("declared package 'wrong.pkg' does not match package-info.java package 'com.example'")
            }),
            "Expected package-info mismatch without re-probing disk, got: {:?}",
            diags.diagnostics
        );

        // 2. Fix package in memory (disk still has `wrong.pkg`) -> diagnostic clears immediately.
        state.set_text(
            &uri,
            "package com.example;\npublic class Live {}\n".to_string(),
        );
        let diags = state.diagnostics(&uri, Some(2));
        assert!(
            diags.diagnostics.is_empty(),
            "Expected diagnostics to clear on in-memory fix, got: {:?}",
            diags.diagnostics
        );

        // 3. Introduce a new mismatch in memory -> diagnostic reflects the live buffer.
        state.set_text(
            &uri,
            "package other.bad;\npublic class Live {}\n".to_string(),
        );
        let diags = state.diagnostics(&uri, Some(3));
        assert!(
            diags.diagnostics.iter().any(|d| {
                d.severity == Some(DiagnosticSeverity::ERROR)
                    && d.message.contains("declared package 'other.bad' does not match package-info.java package 'com.example'")
            }),
            "Expected live mismatch for 'other.bad', got: {:?}",
            diags.diagnostics
        );
    }

    #[test]
    fn line_index_cache_tracks_workspace_edits_closes_and_fallback() {
        let dir = TestDir::new();
        let disk_path = dir.write("src/Disk.java", "class Disk {\n    int x;\n}\n");
        let temp_path = dir.write("src/Temp.java", "class Temp {}\n");
        let disk_uri = path_to_uri(&disk_path).unwrap();
        let temp_uri = path_to_uri(&temp_path).unwrap();

        let mut state = GlobalState::with_workspace(dir.path());
        let disk_id = state.files[&disk_uri];
        let temp_id = state.files[&temp_uri];
        assert!(state.line_indexes.contains_key(&disk_id));
        assert!(state.line_indexes.contains_key(&temp_id));

        // Editing updates cached LineIndex.
        state.set_text(
            &disk_uri,
            "class Disk {\n    int x;\n    int y;\n}\n".to_string(),
        );
        assert_eq!(
            *state.line_indexes[&disk_id],
            LineIndex::new("class Disk {\n    int x;\n    int y;\n}\n")
        );

        // Closing an on-disk file reloads disk text and updates cached LineIndex.
        state.close(&disk_uri);
        assert_eq!(
            *state.line_indexes[&disk_id],
            LineIndex::new("class Disk {\n    int x;\n}\n")
        );

        // Closing a deleted file removes its cached LineIndex.
        fs::remove_file(&temp_path).unwrap();
        state.close(&temp_uri);
        assert!(!state.line_indexes.contains_key(&temp_id));

        // Even if a LineIndex entry is absent, queries fall back cleanly without panicking.
        state.set_text(&disk_uri, "class Disk { int x = ; }\n".to_string());
        Arc::make_mut(&mut state.line_indexes).remove(&disk_id);
        let diags = state.diagnostics(&disk_uri, Some(1));
        assert!(!diags.diagnostics.is_empty());
        let syms = state.document_symbols(DocumentSymbolParams {
            text_document: lsp_types::TextDocumentIdentifier {
                uri: disk_uri.clone(),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert!(syms.is_some());
        let _ = state.hover(HoverParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams {
                text_document: lsp_types::TextDocumentIdentifier {
                    uri: disk_uri.clone(),
                },
                position: lsp_types::Position::new(0, 6),
            },
            work_done_progress_params: Default::default(),
        });
        let _ = state.goto_definition(GotoDefinitionParams {
            text_document_position_params: lsp_types::TextDocumentPositionParams {
                text_document: lsp_types::TextDocumentIdentifier { uri: disk_uri },
                position: lsp_types::Position::new(0, 6),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
    }

    #[test]
    fn diagnostics_deduplicates_non_adjacent_duplicates() {
        let dir = TestDir::new();
        dir.write(".java-version", "17\n");
        dir.write(".sdkmanrc", "java=21.0.2-tem\n");
        dir.write("pom.xml", "<project/>\n");
        dir.write("build.gradle", "");
        let java_path = dir.write("src/Main.java", "class Main {}\n");

        let mut state = GlobalState::with_workspace(dir.path());
        let uri = path_to_uri(&java_path).unwrap();
        state.set_text(&uri, "class Main {}\n".to_string());

        let probe = state.workspace_probe.as_mut().unwrap();
        assert!(probe.conflicts.len() >= 2);
        let first_conflict = probe.conflicts[0].clone();
        let dup_msg = first_conflict.diagnostic_message();
        // Push a duplicate after a different conflict so duplicates are non-adjacent.
        probe.conflicts.push(first_conflict);

        let pub_diags = state.diagnostics(&uri, Some(1));
        assert_eq!(
            pub_diags
                .diagnostics
                .iter()
                .filter(|d| d.message == dup_msg)
                .count(),
            1,
            "Expected non-adjacent duplicate diagnostic to be deduplicated, got: {:?}",
            pub_diags.diagnostics
        );
        assert_eq!(pub_diags.diagnostics.len(), 2);
    }

    #[test]
    fn apply_workspace_probe_clears_file_contents_and_snapshots_share_maps() {
        let dir = TestDir::new();
        dir.write("src/Main.java", "class Main {}\n");

        let state = GlobalState::with_workspace(dir.path());
        assert!(
            state
                .workspace_probe()
                .expect("probe stored")
                .file_contents
                .is_empty(),
            "probe.file_contents should be cleared after loading into AnalysisHost"
        );

        let snap = state.snapshot();
        assert!(Arc::ptr_eq(&state.files, &snap.files));
        assert!(Arc::ptr_eq(&state.file_urls, &snap.file_urls));
        assert!(Arc::ptr_eq(&state.line_indexes, &snap.line_indexes));
        assert!(Arc::ptr_eq(&state.classpath_index, &snap.classpath_index));
        assert!(Arc::ptr_eq(&state.jar_companions, &snap.jar_companions));
    }

    #[test]
    fn to_lsp_diagnostic_maps_code_severities_related_info_and_help() {
        let dir = TestDir::new();
        let main_path = dir.write("src/Main.java", "class Main { int x = 1; }\n");
        let helper_path = dir.write("src/Helper.java", "class Helper { /*😀*/ String s; }\n");

        let state = GlobalState::with_workspace(dir.path());
        let main_uri = path_to_uri(&main_path).unwrap();
        let helper_uri = path_to_uri(&helper_path).unwrap();
        let main_id = state.files[&main_uri];
        let helper_id = state.files[&helper_uri];
        let analysis = state.host.analysis();
        let main_text = analysis.file_text(main_id).unwrap();
        let main_index = state.line_index(main_id, &main_text);

        let lsp_warn = state.to_lsp_diagnostic(
            main_id,
            &main_uri,
            &main_text,
            &main_index,
            &analysis,
            ide::Diagnostic {
                code: "type/incompatible-types",
                range: ide::TextRange::new(13.into(), 22.into()),
                severity: ide::Severity::Warning,
                message: "incompatible types".to_string(),
                related: vec![ide::RelatedInformation {
                    file_id: helper_id,
                    range: ide::TextRange::new(23.into(), 29.into()),
                    message: "declared here".to_string(),
                }],
                help: Some("cast the value".to_string()),
            },
        );
        assert_eq!(lsp_warn.severity, Some(DiagnosticSeverity::WARNING));
        assert_eq!(
            lsp_warn.code,
            Some(lsp_types::NumberOrString::String(
                "type/incompatible-types".to_string()
            ))
        );
        assert_eq!(lsp_warn.message, "incompatible types\nhelp: cast the value");
        let rel = lsp_warn.related_information.unwrap();
        assert_eq!(rel.len(), 1);
        assert_eq!(rel[0].location.uri, helper_uri);
        assert_eq!(rel[0].message, "declared here");

        let lsp_info = state.to_lsp_diagnostic(
            main_id,
            &main_uri,
            &main_text,
            &main_index,
            &analysis,
            ide::Diagnostic {
                code: "inspect/unused-local",
                range: ide::TextRange::new(17.into(), 18.into()),
                severity: ide::Severity::Info,
                message: "unused local `x`".to_string(),
                related: vec![],
                help: None,
            },
        );
        assert_eq!(lsp_info.severity, Some(DiagnosticSeverity::INFORMATION));
        assert!(lsp_info.related_information.is_none());
    }
}
