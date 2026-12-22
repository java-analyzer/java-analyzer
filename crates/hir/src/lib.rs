pub(crate) mod classfile;
pub(crate) mod classpath;
pub(crate) mod completion;
pub(crate) mod hierarchy;
pub(crate) mod infer;
pub(crate) mod item_tree;
pub(crate) mod resolve;
pub(crate) mod scope;
pub(crate) mod search;
pub(crate) mod symbols;
#[cfg(any(test, feature = "test-utils"))]
pub mod test_fixture;
#[cfg(test)]
mod tests;
pub(crate) mod ty;
pub(crate) mod workspace;

use std::{collections::BTreeMap, sync::Arc};

use rustc_hash::FxHashMap;
use salsa::Setter as _;

pub use classfile::{ClassfileError, ParsedClassfile, parse_class_bytes};
pub use classpath::{
    BinaryMemberSymbol, BinaryModuleInfo, BinaryOrigin, BinaryTarget, BinaryTypeSymbol,
    ClasspathIndex, parse_manifest_multi_release, select_mrjar_entries,
};
pub use completion::{
    AccessCtx, CompletionMemberCandidate, CompletionMemberKind, CompletionParam,
    DotCompletionResult, DotReceiverKind, EnclosingAndStaticMembers, InScopeTypeCandidate,
    InScopeTypeOrigin, LexicalLocalCandidate, MatchScore, MethodRefCompletionResult,
    OverrideCandidate, StaticImportPathResult, TypeMatchScore, collect_dot_candidates,
    collect_enclosing_and_static_import_members, collect_in_scope_types, collect_lexical_locals,
    collect_method_ref_candidates, collect_override_candidates,
    collect_static_import_path_candidates, expected_type_at_offset, expected_type_for_node,
    match_identifier, score_expected_type,
};
pub use hierarchy::{
    DirectSupertypes, WorkspaceHierarchyIndex, all_subtypes, direct_subtypes, direct_supertypes,
    find_overridden_method, find_overriding_methods, linearized_supertypes,
};
pub use infer::{
    SamSignature, find_functional_interface_sam, infer_expr_ty, infer_local_ty,
};
pub use item_tree::{
    AstId, AstIdMap, AstRange, FileItemTree, ImportId, ImportTree, JpmsExports, JpmsModuleSummary,
    JpmsRequires, MemberId, MemberItem, TypeId, TypeItem, ast_id_from_u32, ast_id_to_u32,
};
pub use resolve::{
    LocalKind, ResolvedSymbol, ResolvedSymbolKind, SymbolDetail, resolve_at_offset,
    resolve_type_of_symbol_at_offset,
};
pub use scope::{VisibleScope, VisibleTypeOrigin};
pub use search::{
    ReferenceAccess, ReferenceMatch, SearchTarget, WorkspaceSymbolMatch, check_rename_collision,
    document_highlights, find_references, is_top_level_public_type, method_override_root_is_binary,
    search_target_at_offset, type_constructor_focus_ranges, workspace_symbols,
};
pub use smol_str::SmolStr;
pub use symbols::{
    FileOrigin, FileSymbols, ImportDecl, ImportKind, MemberKind, MemberSymbol, ModuleGraphData,
    ModuleIndex, ModuleScopeConfig, NullabilitySource, NullnessScope, ParamSummary, SymbolSlice,
    TypeIdentity, TypeKind, TypeSymbol, Visibility, WorkspaceIndex,
    classify_nullability_annotation, classify_nullness_scope_annotation,
    is_type_use_nullability_annotation,
};
pub use syntax::{
    LanguageLevel, LexErrorKind, Parse, Release, SyntaxError, SyntaxErrorKind, SyntaxNode,
    TextRange, TextSize, parse_javac_options, parse_jbang_comment_directive,
    parse_jbang_directives, parse_release_str, parse_shebang_level,
};
pub use ty::{
    Nullability, PrimitiveType, Substitution, Ty, TypeArg, WildcardBound, apply_nullness_scope,
    effective_nullness_scope_for_file, effective_nullness_scope_for_member,
    effective_nullness_scope_for_type,
};
pub use workspace::{
    DeltaSet, FileHeader, ModuleData, ModuleDelta, ModuleDependency, ModuleHeader, ModuleId,
    ModuleTarget, PackageMismatch, ResourceRoot, ResourceRootId, RootScope, SourceRoot,
    SourceRootId, WorkspaceDelta, WorkspaceLayout, extract_file_header, infer_workspace_layout,
    infer_workspace_layout_from_sources, is_path_within, mrjar_release_from_path,
    normalize_rel_path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

#[salsa::input]
pub(crate) struct SourceFile {
    pub(crate) file_id: FileId,
    pub(crate) text: Arc<String>,
    pub(crate) language_level: LanguageLevel,
}

#[salsa::input]
pub(crate) struct ModuleFiles {
    pub(crate) module_id: ModuleId,
    pub(crate) files: Arc<Vec<SourceFile>>,
}

#[salsa::input]
pub(crate) struct WorkspaceModules {
    pub(crate) modules: Arc<Vec<ModuleFiles>>,
}

#[salsa::input]
pub(crate) struct ClasspathInput {
    pub(crate) index: Arc<ClasspathIndex>,
}

#[salsa::input]
pub(crate) struct WorkspaceModuleGraph {
    pub(crate) data: Arc<ModuleGraphData>,
}

#[salsa::tracked]
fn parse_file(db: &dyn salsa::Database, file: SourceFile) -> Parse {
    syntax::parse_with_level(file.text(db), *file.language_level(db))
}

#[salsa::tracked]
fn file_syntax_errors(db: &dyn salsa::Database, file: SourceFile) -> Arc<Vec<SyntaxError>> {
    Arc::new(parse_file(db, file).errors().to_vec())
}

#[salsa::tracked]
fn file_item_tree(db: &dyn salsa::Database, file: SourceFile) -> Arc<FileItemTree> {
    let root = parse_file(db, file).syntax_node();
    let (tree, _map) = item_tree::lower_file_item_tree(*file.file_id(db), &root);
    Arc::new(tree)
}

#[salsa::tracked]
fn file_ast_id_map(db: &dyn salsa::Database, file: SourceFile) -> Arc<AstIdMap> {
    let root = parse_file(db, file).syntax_node();
    let (_tree, map) = item_tree::lower_file_item_tree(*file.file_id(db), &root);
    Arc::new(map)
}

#[salsa::tracked]
fn extract_symbols(db: &dyn salsa::Database, file: SourceFile) -> Arc<FileSymbols> {
    let tree = file_item_tree(db, file);
    let map = file_ast_id_map(db, file);
    Arc::new(item_tree::file_symbols_from_item_tree(tree, map))
}

#[salsa::tracked]
fn module_file_origins(
    db: &dyn salsa::Database,
    module: ModuleFiles,
    graph: WorkspaceModuleGraph,
) -> Arc<BTreeMap<FileId, FileOrigin>> {
    let data = graph.data(db);
    let mut out = BTreeMap::new();
    for &file in module.files(db).iter() {
        let fid = *file.file_id(db);
        if let Some(&origin) = data.file_origins.get(&fid) {
            out.insert(fid, origin);
        }
    }
    Arc::new(out)
}

#[salsa::tracked]
fn build_module_index_query(
    db: &dyn salsa::Database,
    module: ModuleFiles,
    graph: Option<WorkspaceModuleGraph>,
) -> Arc<ModuleIndex> {
    let files = module.files(db);
    let per_file: Vec<Arc<FileItemTree>> = files
        .iter()
        .map(|&f| file_item_tree(db, f).clone())
        .collect();
    let empty_origins = BTreeMap::new();
    let origins_arc;
    let origins = match graph {
        Some(g) => {
            origins_arc = module_file_origins(db, module, g);
            origins_arc.as_ref()
        }
        None => &empty_origins,
    };
    Arc::new(symbols::build_module_index(&per_file, origins))
}

#[salsa::tracked]
fn build_workspace_index_query(
    db: &dyn salsa::Database,
    workspace: WorkspaceModules,
    graph: Option<WorkspaceModuleGraph>,
) -> Arc<WorkspaceIndex> {
    let modules = workspace.modules(db);
    let per_module: Vec<Arc<ModuleIndex>> = modules
        .iter()
        .map(|&m| build_module_index_query(db, m, graph).clone())
        .collect();
    Arc::new(symbols::merge_module_indexes(&per_module))
}

#[salsa::tracked]
fn build_workspace_hierarchy_query(
    db: &dyn salsa::Database,
    workspace: WorkspaceModules,
    classpath: Option<ClasspathInput>,
    graph: Option<WorkspaceModuleGraph>,
) -> Arc<WorkspaceHierarchyIndex> {
    let workspace_index = build_workspace_index_query(db, workspace, graph);
    let modules = workspace.modules(db);
    let mut per_file = Vec::new();
    for &module in modules.iter() {
        for &file in module.files(db).iter() {
            per_file.push(file_item_tree(db, file).clone());
        }
    }
    let empty_cp = ClasspathIndex::default();
    let cp_ref = match classpath {
        Some(cp) => cp.index(db).as_ref(),
        None => &empty_cp,
    };
    Arc::new(hierarchy::build_workspace_hierarchy_index(
        &per_file,
        workspace_index,
        cp_ref,
    ))
}

pub trait SourceDatabase: salsa::Database {
    fn file_text(&self, file_id: FileId) -> Arc<String>;

    fn file_language_level(&self, file_id: FileId) -> LanguageLevel;

    /// The parse result of a file. Cheap to clone; recomputed only when the file text or language
    /// level changes.
    fn parse(&self, file_id: FileId) -> Parse;

    /// Root of the syntax tree of a file.
    fn syntax_tree(&self, file_id: FileId) -> SyntaxNode;

    /// Lexical and syntax errors of a file, ordered by position.
    fn syntax_errors(&self, file_id: FileId) -> Arc<Vec<SyntaxError>>;
}

pub trait DefDatabase: SourceDatabase {
    /// Ordered list of all `.java` files currently in the workspace.
    fn workspace_files(&self) -> Arc<Vec<FileId>>;

    /// Position-independent structural item tree for a single file.
    fn file_item_tree(&self, file_id: FileId) -> Arc<FileItemTree>;

    /// Source byte ranges keyed by [`AstId`] for a single file.
    fn ast_id_map(&self, file_id: FileId) -> Arc<AstIdMap>;

    /// Declared package, imports, types, and members extracted from a single file.
    fn file_symbols(&self, file_id: FileId) -> Arc<FileSymbols>;

    /// Position-independent lookup index for a single workspace module.
    fn module_index(&self, module_id: ModuleId) -> Arc<ModuleIndex>;

    /// Aggregated workspace-wide lookup index over `workspace_files`.
    fn workspace_index(&self) -> Arc<WorkspaceIndex>;

    /// Position-independent workspace type hierarchy index.
    fn workspace_hierarchy_index(&self) -> Arc<WorkspaceHierarchyIndex>;

    /// Indexed JDK and external JAR binary symbols.
    fn classpath_index(&self) -> Arc<ClasspathIndex>;

    /// Workspace module dependency graph, per-file scopes, and MR-JAR release origins.
    fn workspace_module_graph(&self) -> Arc<ModuleGraphData>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("query cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub type Cancellable<T> = Result<T, Cancelled>;

pub fn catch_cancelled<F, T>(f: F) -> Cancellable<T>
where
    F: FnOnce() -> T,
{
    salsa::Cancelled::catch(std::panic::AssertUnwindSafe(f)).map_err(|_| Cancelled)
}

#[salsa::db]
#[derive(Clone, Default)]
pub struct RootDatabase {
    storage: salsa::Storage<Self>,
    files: FxHashMap<FileId, SourceFile>,
    module_files: FxHashMap<ModuleId, ModuleFiles>,
    workspace_modules: Option<WorkspaceModules>,
    classpath_input: Option<ClasspathInput>,
    workspace_module_graph: Option<WorkspaceModuleGraph>,
}

#[salsa::db]
impl salsa::Database for RootDatabase {}

impl RootDatabase {
    fn source_file(&self, file_id: FileId) -> SourceFile {
        *self
            .files
            .get(&file_id)
            .unwrap_or_else(|| panic!("unknown file id: {file_id:?}"))
    }

    fn ensure_source_file(&mut self, file_id: FileId) -> SourceFile {
        if let Some(&file) = self.files.get(&file_id) {
            return file;
        }
        let file = SourceFile::new(
            self,
            file_id,
            Arc::new(String::new()),
            LanguageLevel::latest(),
        );
        self.files.insert(file_id, file);
        file
    }

    pub fn set_file_text(&mut self, file_id: FileId, text: Arc<String>) {
        if let Some(&file) = self.files.get(&file_id) {
            file.set_text(self).to(text);
        } else {
            let file = SourceFile::new(self, file_id, text, LanguageLevel::latest());
            self.files.insert(file_id, file);
        }
    }

    pub fn set_file_language_level(&mut self, file_id: FileId, level: LanguageLevel) {
        if let Some(&file) = self.files.get(&file_id) {
            file.set_language_level(self).to(level);
        } else {
            let file = SourceFile::new(self, file_id, Arc::new(String::new()), level);
            self.files.insert(file_id, file);
        }
    }

    pub fn set_workspace_files(&mut self, file_ids: Arc<Vec<FileId>>) {
        self.set_workspace_modules(vec![(ModuleId(0), file_ids)]);
    }

    pub fn set_workspace_modules(&mut self, modules: Vec<(ModuleId, Arc<Vec<FileId>>)>) {
        let mut active_ids = Vec::with_capacity(modules.len());
        let mut mod_inputs = Vec::with_capacity(modules.len());

        for (module_id, file_ids) in modules {
            active_ids.push(module_id);
            let files: Vec<SourceFile> = file_ids
                .iter()
                .map(|&id| self.ensure_source_file(id))
                .collect();

            let mod_files = if let Some(&existing) = self.module_files.get(&module_id) {
                if existing.files(self).as_slice() != files.as_slice() {
                    existing.set_files(self).to(Arc::new(files));
                }
                existing
            } else {
                let created = ModuleFiles::new(self, module_id, Arc::new(files));
                self.module_files.insert(module_id, created);
                created
            };
            mod_inputs.push(mod_files);
        }

        self.module_files.retain(|id, _| active_ids.contains(id));

        if let Some(ws) = self.workspace_modules {
            if ws.modules(self).as_slice() != mod_inputs.as_slice() {
                ws.set_modules(self).to(Arc::new(mod_inputs));
            }
        } else {
            self.workspace_modules = Some(WorkspaceModules::new(self, Arc::new(mod_inputs)));
        }
    }

    /// Replaces the indexed binary JDK and JAR classpath symbols, preserving Salsa early-cutoff
    /// when the new [`ClasspathIndex`] equals the existing one.
    pub fn set_classpath_index(&mut self, index: Arc<ClasspathIndex>) {
        if let Some(existing) = self.classpath_input {
            if existing.index(self).as_ref() != index.as_ref() {
                existing.set_index(self).to(index);
            }
        } else {
            self.classpath_input = Some(ClasspathInput::new(self, index));
        }
    }

    /// Replaces the workspace module dependency graph and per-file origins, preserving Salsa
    /// early-cutoff when the new [`ModuleGraphData`] equals the existing one.
    pub fn set_workspace_module_graph(&mut self, graph: Arc<ModuleGraphData>) {
        if let Some(existing) = self.workspace_module_graph {
            if existing.data(self).as_ref() != graph.as_ref() {
                existing.set_data(self).to(graph);
            }
        } else {
            self.workspace_module_graph = Some(WorkspaceModuleGraph::new(self, graph));
        }
    }

    /// Removes `file_id` from the tracked file map and prunes it from any module file lists.
    /// Does nothing if `file_id` is absent.
    pub fn remove_file(&mut self, file_id: FileId) {
        let Some(removed) = self.files.remove(&file_id) else {
            return;
        };
        let module_inputs: Vec<ModuleFiles> = self.module_files.values().copied().collect();
        for module in module_inputs {
            let current = module.files(self);
            if current.contains(&removed) {
                let filtered: Vec<SourceFile> =
                    current.iter().copied().filter(|&f| f != removed).collect();
                module.set_files(self).to(Arc::new(filtered));
            }
        }
    }
}

impl SourceDatabase for RootDatabase {
    fn file_text(&self, file_id: FileId) -> Arc<String> {
        self.source_file(file_id).text(self).clone()
    }

    fn file_language_level(&self, file_id: FileId) -> LanguageLevel {
        *self.source_file(file_id).language_level(self)
    }

    fn parse(&self, file_id: FileId) -> Parse {
        parse_file(self, self.source_file(file_id)).clone()
    }

    fn syntax_tree(&self, file_id: FileId) -> SyntaxNode {
        self.parse(file_id).syntax_node()
    }

    fn syntax_errors(&self, file_id: FileId) -> Arc<Vec<SyntaxError>> {
        file_syntax_errors(self, self.source_file(file_id)).clone()
    }
}

impl DefDatabase for RootDatabase {
    fn workspace_files(&self) -> Arc<Vec<FileId>> {
        match self.workspace_modules {
            Some(ws) => {
                let mut ids = Vec::new();
                for &module in ws.modules(self).iter() {
                    for &file in module.files(self).iter() {
                        ids.push(*file.file_id(self));
                    }
                }
                Arc::new(ids)
            }
            None => Arc::new(Vec::new()),
        }
    }

    fn file_item_tree(&self, file_id: FileId) -> Arc<FileItemTree> {
        file_item_tree(self, self.source_file(file_id)).clone()
    }

    fn ast_id_map(&self, file_id: FileId) -> Arc<AstIdMap> {
        file_ast_id_map(self, self.source_file(file_id)).clone()
    }

    fn file_symbols(&self, file_id: FileId) -> Arc<FileSymbols> {
        extract_symbols(self, self.source_file(file_id)).clone()
    }

    fn module_index(&self, module_id: ModuleId) -> Arc<ModuleIndex> {
        match self.module_files.get(&module_id) {
            Some(&module) => {
                build_module_index_query(self, module, self.workspace_module_graph).clone()
            }
            None => Arc::new(ModuleIndex::default()),
        }
    }

    fn workspace_index(&self) -> Arc<WorkspaceIndex> {
        match self.workspace_modules {
            Some(ws) => build_workspace_index_query(self, ws, self.workspace_module_graph).clone(),
            None => Arc::new(WorkspaceIndex::default()),
        }
    }

    fn workspace_hierarchy_index(&self) -> Arc<WorkspaceHierarchyIndex> {
        match self.workspace_modules {
            Some(ws) => build_workspace_hierarchy_query(
                self,
                ws,
                self.classpath_input,
                self.workspace_module_graph,
            )
            .clone(),
            None => Arc::new(WorkspaceHierarchyIndex::default()),
        }
    }

    fn classpath_index(&self) -> Arc<ClasspathIndex> {
        match self.classpath_input {
            Some(input) => input.index(self).clone(),
            None => Arc::new(ClasspathIndex::default()),
        }
    }

    fn workspace_module_graph(&self) -> Arc<ModuleGraphData> {
        match self.workspace_module_graph {
            Some(input) => input.data(self).clone(),
            None => Arc::new(ModuleGraphData::default()),
        }
    }
}
