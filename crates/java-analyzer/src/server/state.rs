use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use ide::{
    Analysis, AnalysisHost, Cancelled, ClasspathIndex, FileId, FileOrigin, LanguageLevel,
    ModuleGraphData, ModuleId, RootScope, is_path_within, normalize_rel_path,
};
use line_index::LineIndex;
#[cfg(test)]
use lsp_types::{
    DocumentSymbolParams, DocumentSymbolResponse, GotoDefinitionParams, GotoDefinitionResponse,
    Hover, HoverParams,
};
use lsp_types::{
    DiagnosticSeverity, FileRename as LspFileRename, InitializeParams, PublishDiagnosticsParams,
    ResourceOperationKind, Uri,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    classpath_loader::{JarCompanions, load_classpath},
    convert::{path_to_uri, text_range_to_range_with_index, uri_to_path},
    workspace_config::{
        Conflict, WorkspaceProbe, build_tool_name, parse_shebang_level, probe_workspace,
    },
};

use super::convert::to_lsp_diagnostic;

/// Client-advertised completion formatting capabilities captured during `initialize`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompletionClientCaps {
    pub snippet_support: bool,
    pub label_details_support: bool,
}

impl CompletionClientCaps {
    pub(super) fn from_initialize_params(params: &InitializeParams) -> Self {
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

pub(super) fn supports_rename_resource_op(params: &InitializeParams) -> bool {
    let Some(edit) = params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|w| w.workspace_edit.as_ref())
    else {
        return false;
    };
    edit.document_changes == Some(true)
        && edit
            .resource_operations
            .as_ref()
            .is_some_and(|ops| ops.contains(&ResourceOperationKind::Rename))
}

pub(super) const CODE_PACKAGE_MISMATCH: &str = "workspace/package-mismatch";
pub(super) const CODE_RELEASE_CONFLICT: &str = "workspace/release-conflict";
pub(super) const CODE_BUILD_TOOL_CONFLICT: &str = "workspace/build-tool-conflict";

/// All mutable server state. Lives on the main loop thread only.
pub struct GlobalState {
    pub(super) host: AnalysisHost,
    pub(super) files: Arc<FxHashMap<Uri, FileId>>,
    pub(super) file_urls: Arc<FxHashMap<FileId, Uri>>,
    pub(super) file_versions: Arc<FxHashMap<FileId, i32>>,
    pub(super) line_indexes: Arc<FxHashMap<FileId, Arc<LineIndex>>>,
    pub(super) classpath_index: Arc<ClasspathIndex>,
    pub(super) jar_companions: Arc<JarCompanions>,
    resolved_jdk: Option<Arc<PathBuf>>,
    open_files: FxHashSet<Uri>,
    next_file_id: u32,
    pub(super) workspace_probe: Option<Arc<WorkspaceProbe>>,
    completion_caps: CompletionClientCaps,
    supports_rename_resource_op: bool,
}

/// Immutable snapshot of [`GlobalState`] sent to background request workers.
pub(super) struct GlobalStateSnapshot {
    pub(super) analysis: Analysis,
    pub(super) files: Arc<FxHashMap<Uri, FileId>>,
    pub(super) file_urls: Arc<FxHashMap<FileId, Uri>>,
    pub(super) file_versions: Arc<FxHashMap<FileId, i32>>,
    pub(super) line_indexes: Arc<FxHashMap<FileId, Arc<LineIndex>>>,
    pub(super) classpath_index: Arc<ClasspathIndex>,
    pub(super) jar_companions: Arc<JarCompanions>,
    pub(super) resolved_jdk: Option<Arc<PathBuf>>,
    pub(super) workspace_probe: Option<Arc<WorkspaceProbe>>,
    pub(super) completion_caps: CompletionClientCaps,
    pub(super) supports_rename_resource_op: bool,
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
            file_versions: Arc::new(FxHashMap::default()),
            line_indexes: Arc::new(FxHashMap::default()),
            classpath_index: Arc::new(ClasspathIndex::default()),
            jar_companions: Arc::new(JarCompanions::default()),
            resolved_jdk: None,
            open_files: FxHashSet::default(),
            next_file_id: 0,
            workspace_probe: None,
            completion_caps: CompletionClientCaps::default(),
            supports_rename_resource_op: false,
        }
    }

    pub fn set_completion_caps(&mut self, caps: CompletionClientCaps) {
        self.completion_caps = caps;
    }

    pub fn set_supports_rename_resource_op(&mut self, supported: bool) {
        self.supports_rename_resource_op = supported;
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
        let classpath_types = classpath.type_count();
        let classpath_modules = classpath.module_count();
        let classpath = Arc::new(classpath);
        self.classpath_index = Arc::clone(&classpath);
        self.jar_companions = Arc::new(companions);
        self.resolved_jdk = probe.resolved_jdk.as_ref().map(|p| Arc::new(p.clone()));
        self.host.set_classpath_index(classpath);

        let jdk_display = probe
            .resolved_jdk
            .as_ref()
            .map_or_else(|| "none".to_string(), |p| p.display().to_string());
        tracing::info!(
            workspace = %probe.workspace_dir.display(),
            build_tool = build_tool_name(probe.resolved_build),
            release = ?probe.resolved_level.release,
            preview = probe.resolved_level.preview,
            jdk = %jdk_display,
            modules = probe.layout.modules.len(),
            package_mismatches = probe.layout.package_mismatches.len(),
            files = probe.file_paths.len(),
            classpath_types,
            classpath_modules,
            "loaded workspace and classpath"
        );
        for conflict in &probe.conflicts {
            tracing::warn!(
                conflict = %conflict.diagnostic_message(),
                "workspace configuration conflict"
            );
        }

        self.workspace_probe = Some(Arc::new(probe));
        self.sync_workspace_files();
    }

    pub fn workspace_probe(&self) -> Option<&WorkspaceProbe> {
        self.workspace_probe.as_deref()
    }

    pub(super) fn snapshot(&self) -> GlobalStateSnapshot {
        GlobalStateSnapshot {
            analysis: self.host.analysis(),
            files: Arc::clone(&self.files),
            file_urls: Arc::clone(&self.file_urls),
            file_versions: Arc::clone(&self.file_versions),
            line_indexes: Arc::clone(&self.line_indexes),
            classpath_index: Arc::clone(&self.classpath_index),
            jar_companions: Arc::clone(&self.jar_companions),
            resolved_jdk: self.resolved_jdk.as_ref().map(Arc::clone),
            workspace_probe: self.workspace_probe.as_ref().map(Arc::clone),
            completion_caps: self.completion_caps,
            supports_rename_resource_op: self.supports_rename_resource_op,
        }
    }

    fn set_file_text(&mut self, file_id: FileId, text: Arc<String>) {
        Arc::make_mut(&mut self.line_indexes).insert(file_id, Arc::new(LineIndex::new(&text)));
        self.host.set_file_text(file_id, text);
    }

    pub(super) fn line_index(&self, file_id: FileId, text: &str) -> Cow<'_, LineIndex> {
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

    pub fn set_file_version(&mut self, uri: &Uri, version: Option<i32>) {
        let Some(&file_id) = self.files.get(uri) else {
            return;
        };
        match version {
            Some(v) => {
                Arc::make_mut(&mut self.file_versions).insert(file_id, v);
            }
            None => {
                Arc::make_mut(&mut self.file_versions).remove(&file_id);
            }
        }
    }

    pub fn close(&mut self, uri: &Uri) {
        self.open_files.remove(uri);
        let Some(&file_id) = self.files.get(uri) else {
            return;
        };
        Arc::make_mut(&mut self.file_versions).remove(&file_id);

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

    pub fn rename_files(&mut self, renames: &[LspFileRename]) {
        let mut changed = false;
        for entry in renames {
            let Ok(old_uri) = entry.old_uri.parse::<Uri>() else {
                continue;
            };
            let Ok(new_uri) = entry.new_uri.parse::<Uri>() else {
                continue;
            };
            if old_uri == new_uri {
                continue;
            }
            if self.files.contains_key(&old_uri) {
                changed |= self.rename_tracked_file(&old_uri, &new_uri);
                continue;
            }

            if let (Some(old_path), Some(new_path)) = (uri_to_path(&old_uri), uri_to_path(&new_uri))
            {
                let nested: Vec<(Uri, Uri)> = self
                    .files
                    .keys()
                    .filter_map(|tracked_uri| {
                        let tracked_path = uri_to_path(tracked_uri)?;
                        let rel = tracked_path.strip_prefix(&old_path).ok()?;
                        let mapped_uri = path_to_uri(&new_path.join(rel))?;
                        Some((tracked_uri.clone(), mapped_uri))
                    })
                    .collect();
                if !nested.is_empty() {
                    for (src, dst) in nested {
                        changed |= self.rename_tracked_file(&src, &dst);
                    }
                    continue;
                }
            }

            if !self.files.contains_key(&new_uri)
                && is_java_uri(&new_uri)
                && let Some(new_path) = uri_to_path(&new_uri)
                && let Ok(disk_text) = fs::read_to_string(&new_path)
            {
                let (file_id, _) = self.ensure_file_id(&new_uri);
                let level = self.language_level_for(&new_uri, &disk_text);
                self.host.set_file_language_level(file_id, level);
                self.set_file_text(file_id, Arc::new(disk_text));
                changed = true;
            }
        }
        if changed {
            self.sync_workspace_files();
        }
    }

    fn rename_tracked_file(&mut self, old_uri: &Uri, new_uri: &Uri) -> bool {
        let was_open = self.open_files.remove(old_uri);
        let Some(file_id) = Arc::make_mut(&mut self.files).remove(old_uri) else {
            return false;
        };

        if self.files.contains_key(new_uri) || !is_java_uri(new_uri) {
            Arc::make_mut(&mut self.file_urls).remove(&file_id);
            Arc::make_mut(&mut self.file_versions).remove(&file_id);
            Arc::make_mut(&mut self.line_indexes).remove(&file_id);
            self.host.remove_file(file_id);
            return true;
        }

        Arc::make_mut(&mut self.files).insert(new_uri.clone(), file_id);
        Arc::make_mut(&mut self.file_urls).insert(file_id, new_uri.clone());
        if was_open {
            self.open_files.insert(new_uri.clone());
            // Drop the Analysis snapshot before mutating AnalysisHost on the same thread.
            let existing_text = self.host.analysis().file_text(file_id).ok();
            if let Some(text) = existing_text {
                let level = self.language_level_for(new_uri, &text);
                self.host.set_file_language_level(file_id, level);
            }
        } else {
            Arc::make_mut(&mut self.file_versions).remove(&file_id);
            if let Some(new_path) = uri_to_path(new_uri)
                && let Ok(disk_text) = fs::read_to_string(&new_path)
            {
                let level = self.language_level_for(new_uri, &disk_text);
                self.host.set_file_language_level(file_id, level);
                self.set_file_text(file_id, Arc::new(disk_text));
            }
        }
        true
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
                                    to_lsp_diagnostic(
                                        self,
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
                                    let code = match conflict {
                                        Conflict::BuildTool(_) => CODE_BUILD_TOOL_CONFLICT,
                                        Conflict::Release(_) => CODE_RELEASE_CONFLICT,
                                    };
                                    diags.push(lsp_types::Diagnostic {
                                        range: text_range_to_range_with_index(&index, &text, 0, 0),
                                        severity: Some(DiagnosticSeverity::WARNING),
                                        code: Some(lsp_types::NumberOrString::String(
                                            code.to_string(),
                                        )),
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

    #[cfg(test)]
    pub(super) fn to_lsp_diagnostic(
        &self,
        file_id: FileId,
        uri: &Uri,
        text: &str,
        index: &LineIndex,
        analysis: &Analysis,
        diag: ide::Diagnostic,
    ) -> lsp_types::Diagnostic {
        to_lsp_diagnostic(
            self,
            file_id,
            uri,
            text,
            index,
            analysis,
            diag,
        )
    }

    #[cfg(test)]
    pub(super) fn document_symbols(
        &self,
        params: DocumentSymbolParams,
    ) -> Option<DocumentSymbolResponse> {
        self.snapshot().document_symbols(params).unwrap_or(None)
    }

    #[cfg(test)]
    pub(super) fn hover(&self, params: HoverParams) -> Option<Hover> {
        self.snapshot().hover(params).unwrap_or(None)
    }

    #[cfg(test)]
    pub(super) fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Option<GotoDefinitionResponse> {
        self.snapshot().goto_definition(params).unwrap_or(None)
    }
}

impl GlobalStateSnapshot {
    pub(super) fn file_uri_and_version(&self, file_id: FileId) -> Option<(Uri, Option<i32>)> {
        let uri = self.file_urls.get(&file_id)?.clone();
        let version = self.file_versions.get(&file_id).copied();
        Some((uri, version))
    }

    pub(super) fn file_path(&self, file_id: FileId) -> Option<PathBuf> {
        self.file_urls.get(&file_id).and_then(uri_to_path)
    }
}

fn is_java_uri(uri: &Uri) -> bool {
    uri_to_path(uri)
        .and_then(|p| p.extension().map(|e| e == "java"))
        .unwrap_or_else(|| uri.path().as_str().ends_with(".java"))
}
