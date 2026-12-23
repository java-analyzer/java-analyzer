//! Three-tier workspace configuration probing, manifest introspection, conflict detection,
//! external version reconciliation, JDK discovery, and minimal-overlay TOML generation.
//!
//! See `docs/specs/0004-lightweight-project-and-workspace-model.md`.

mod ant_ivy;
mod bazel;
mod elide;
mod gradle;
mod jbang;
mod jdk;
mod manifests;
mod maven;
mod mill;
mod sbt;
mod scala_lex;
mod scan;
mod toml_config;
mod versions;
pub(crate) mod xml;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tier2_tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use ide::{
    FileId, LanguageLevel, ModuleDelta, ModuleId, Release, RootScope, WorkspaceDelta,
    WorkspaceLayout, infer_workspace_layout_from_sources, is_path_within, normalize_rel_path,
};

pub use jdk::{discover_jdks, is_valid_jdk_home, probe_jdk_release};
pub use toml_config::{
    ResolvedWorkspaceConfig, TomlConfigLayer, WorkspaceSettings, find_config_file,
    parse_config_toml, render_minimal_toml, resolve_workspace_config,
};
pub(crate) use toml_config::render_explicit_toml;
pub use versions::{
    PlannedVersionFileEdit, is_reconcilable_version_source, parse_version_string,
    plan_version_reconciliation, reconcile_version_conflict,
};

use ide::parse_jbang_directives;
use jbang::collect_jbang_source_directives;
use manifests::{
    ManifestMetadata, attach_resolved_dependencies, detect_build_specs, introspect_manifests,
    resolve_pending_workspace_deps,
};
use maven::{
    MavenParentSeed, MavenPomMetadata, MavenResolver, default_m2_repo,
    parse_maven_pom_with_resolver,
};
use scan::scan_workspace_fs;
use versions::detect_version_specs;

/// Supported build tool / project specification kinds (Tier 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BuildToolKind {
    None,
    Maven,
    Gradle,
    /// Apache Ant (`build.xml`) optionally paired with Apache Ivy (`ivy.xml` / `ivysettings.xml`).
    Ant,
    Bazel,
    Mill,
    Sbt,
    Elide,
    JBang,
    Custom,
}

/// A build manifest discovered in the workspace (Tier 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedBuildSpec {
    pub kind: BuildToolKind,
    pub manifest_path: PathBuf,
}

/// A Java release/version declaration discovered in a manifest or version pin file (Tier 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedVersionSpec {
    pub source: String,
    pub path: PathBuf,
    pub release: Release,
    pub preview: bool,
}

/// An ambiguity across multiple external Tier 2 project specifications that has not been
/// disambiguated by `.java-analyzer.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conflict {
    BuildTool(Vec<DetectedBuildSpec>),
    Release(Vec<DetectedVersionSpec>),
}

impl Conflict {
    pub fn diagnostic_message(&self) -> String {
        match self {
            Conflict::BuildTool(specs) => {
                let mut parts: Vec<String> = specs
                    .iter()
                    .map(|s| {
                        let name = s
                            .manifest_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("manifest");
                        format!("{} ({})", name, build_tool_name(s.kind))
                    })
                    .collect();
                parts.sort();
                parts.dedup();
                format!(
                    "Conflicting build tool manifests detected: {}. Run `java-analyzer configure` to disambiguate.",
                    parts.join(", ")
                )
            }
            Conflict::Release(specs) => {
                let parts: Vec<String> = specs
                    .iter()
                    .map(|s| format!("{} (Java {})", s.source, s.release.number()))
                    .collect();
                format!(
                    "Conflicting Java release specifications detected: {}. Run `java-analyzer configure` to reconcile or disambiguate.",
                    parts.join(", ")
                )
            }
        }
    }
}

/// Explicit workspace configuration parsed from `.java-analyzer.toml` / `java-analyzer.toml` (Tier 1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplicitConfig {
    pub build: Option<BuildToolKind>,
    pub jdk: Option<PathBuf>,
    pub release: Option<Release>,
    pub preview: Option<bool>,
    pub classpath_command: Vec<String>,
    pub delta: WorkspaceDelta,
}

impl ExplicitConfig {
    pub fn is_empty(&self) -> bool {
        self.build.is_none()
            && self.jdk.is_none()
            && self.release.is_none()
            && self.preview.is_none()
            && self.classpath_command.is_empty()
            && self.delta.include.is_empty()
            && self.delta.exclude.is_empty()
            && self.delta.modules.values().all(ModuleDelta::is_empty)
    }
}

/// A discovered local JDK installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JdkCandidate {
    pub home: PathBuf,
    pub release: Option<Release>,
    pub source: String,
}

/// Complete result of probing a workspace directory across Tiers 1, 2, and 3.
#[derive(Debug, Clone)]
pub struct WorkspaceProbe {
    pub workspace_dir: PathBuf,
    pub config_file: Option<PathBuf>,
    pub explicit_config: Option<ExplicitConfig>,
    pub build_specs: Vec<DetectedBuildSpec>,
    pub version_specs: Vec<DetectedVersionSpec>,
    /// Uniquely inferred build tool from Tier 2 (if exactly 1 distinct tool was found).
    pub inferred_build: Option<BuildToolKind>,
    /// Uniquely inferred language level from Tier 2 / Tier 3 (if unconflicted).
    pub inferred_level: Option<LanguageLevel>,
    pub conflicts: Vec<Conflict>,
    pub resolved_build: BuildToolKind,
    pub resolved_level: LanguageLevel,
    pub resolved_jdk: Option<PathBuf>,
    pub layout: WorkspaceLayout,
    /// Mapping from normalized workspace-relative file path to its assigned `FileId`.
    pub file_paths: BTreeMap<String, FileId>,
    /// Retained file contents from the workspace scan, keyed by normalized relative path.
    pub file_contents: BTreeMap<String, Arc<String>>,
}

pub fn build_tool_name(kind: BuildToolKind) -> &'static str {
    match kind {
        BuildToolKind::None => "none",
        BuildToolKind::Maven => "maven",
        BuildToolKind::Gradle => "gradle",
        BuildToolKind::Ant => "ant",
        BuildToolKind::Bazel => "bazel",
        BuildToolKind::Mill => "mill",
        BuildToolKind::Sbt => "sbt",
        BuildToolKind::Elide => "elide",
        BuildToolKind::JBang => "jbang",
        BuildToolKind::Custom => "custom",
    }
}

pub fn parse_build_tool_kind(s: &str) -> Option<BuildToolKind> {
    match s.trim().to_ascii_lowercase().as_str() {
        "none" | "unmanaged" | "zero-config" => Some(BuildToolKind::None),
        "maven" | "mvn" => Some(BuildToolKind::Maven),
        "gradle" => Some(BuildToolKind::Gradle),
        "ant" | "ivy" | "ant+ivy" => Some(BuildToolKind::Ant),
        "bazel" => Some(BuildToolKind::Bazel),
        "mill" => Some(BuildToolKind::Mill),
        "sbt" => Some(BuildToolKind::Sbt),
        "elide" => Some(BuildToolKind::Elide),
        "jbang" => Some(BuildToolKind::JBang),
        "custom" => Some(BuildToolKind::Custom),
        _ => None,
    }
}

impl std::str::FromStr for BuildToolKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_build_tool_kind(s).ok_or_else(|| {
            format!(
                "Unknown build tool kind '{s}' (expected: none, maven, gradle, ant, bazel, mill, sbt, elide, jbang, custom)"
            )
        })
    }
}

pub use ide::parse_shebang_level;

/// Optional overrides for workspace probing (primarily for deterministic testing).
#[derive(Debug, Clone, Default)]
pub struct ProbeOptions {
    /// Override the local Maven repository directory (defaults to `~/.m2/repository`).
    pub m2_repo: Option<PathBuf>,
    /// Override the active JDK release used for Maven `<activation><jdk>` profile matching.
    pub active_jdk: Option<Release>,
    /// Override environment variables used during workspace config resolution (defaults to process env).
    pub env: Option<BTreeMap<String, String>>,
}

/// Probes `workspace_dir` strictly read-only following the 3-tier precedence rules.
pub fn probe_workspace(workspace_dir: &Path) -> WorkspaceProbe {
    probe_workspace_with_options(workspace_dir, &ProbeOptions::default())
}

/// Probes `workspace_dir` strictly read-only with explicit repository/JDK options.
pub fn probe_workspace_with_options(
    workspace_dir: &Path,
    options: &ProbeOptions,
) -> WorkspaceProbe {
    let config_file = find_config_file(workspace_dir);
    let toml_layer = config_file.as_ref().and_then(|path| {
        match fs::read_to_string(path) {
            Ok(text) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(".java-analyzer.toml");
                Some(TomlConfigLayer::new(name, text))
            }
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "failed to read workspace config file");
                None
            }
        }
    });
    let env_layer = match &options.env {
        Some(vars) => usage::config::EnvLayer::new(vars.clone()),
        None => usage::config::EnvLayer::from_process(),
    };
    let resolved_cfg = resolve_workspace_config(None, Some(&env_layer), toml_layer.as_ref());
    let explicit_config = (config_file.is_some() || !resolved_cfg.explicit.is_empty())
        .then_some(resolved_cfg.explicit);

    let active_jdk = options
        .active_jdk
        .or_else(|| {
            explicit_config
                .as_ref()
                .and_then(|c| c.jdk.as_deref())
                .and_then(probe_jdk_release)
        })
        .or_else(|| discover_jdks(None).into_iter().find_map(|c| c.release));
    let m2_repo = options.m2_repo.clone().or_else(default_m2_repo);
    let mut maven_resolver = MavenResolver::new(m2_repo, active_jdk);

    let build_specs = detect_build_specs(workspace_dir);
    let mut version_specs = detect_version_specs(workspace_dir);
    let mut manifest_meta = introspect_manifests(
        workspace_dir,
        &build_specs,
        &mut maven_resolver,
        &mut version_specs,
    );

    // Distinct build tool kinds in Tier 2 (note: build.xml and ivy.xml both have BuildToolKind::Ant)
    let mut distinct_build_kinds: Vec<BuildToolKind> = Vec::new();
    for spec in &build_specs {
        if !distinct_build_kinds.contains(&spec.kind) {
            distinct_build_kinds.push(spec.kind);
        }
    }

    let inferred_build = if distinct_build_kinds.len() == 1 {
        Some(distinct_build_kinds[0])
    } else if distinct_build_kinds.is_empty() {
        Some(BuildToolKind::None)
    } else {
        None
    };

    // Distinct releases in Tier 2
    let mut distinct_releases: Vec<Release> = Vec::new();
    let mut any_preview = manifest_meta.preview;
    for spec in &version_specs {
        if !distinct_releases.contains(&spec.release) {
            distinct_releases.push(spec.release);
        }
        if spec.preview {
            any_preview = true;
        }
    }

    let mut conflicts = Vec::new();
    let tier1_build = explicit_config.as_ref().and_then(|c| c.build);
    if distinct_build_kinds.len() > 1 && tier1_build.is_none() {
        conflicts.push(Conflict::BuildTool(build_specs.clone()));
    }

    let tier1_release = explicit_config.as_ref().and_then(|c| c.release);
    if distinct_releases.len() > 1 && tier1_release.is_none() {
        conflicts.push(Conflict::Release(version_specs.clone()));
    }

    let resolved_build = tier1_build
        .or(inferred_build)
        .or_else(|| distinct_build_kinds.first().copied())
        .unwrap_or(BuildToolKind::None);

    // Scan workspace files & resource indicators (Tier 3)
    let mut raw_java_files: Vec<(String, String)> = Vec::new();
    let mut detected_resource_dirs: BTreeSet<String> = BTreeSet::new();
    scan_workspace_fs(
        workspace_dir,
        &mut raw_java_files,
        &mut detected_resource_dirs,
    );
    raw_java_files.sort_by(|a, b| a.0.cmp(&b.0));

    // Check shebang and JBang (`//JAVA`, `//JAVAC_OPTIONS`) directives across scanned `.java` files
    let mut shebang_level: Option<LanguageLevel> = None;
    for (_, text) in &raw_java_files {
        if let Some(lvl) = parse_shebang_level(text) {
            shebang_level = Some(lvl);
            break;
        }
    }
    let (jbang_dir_release, jbang_dir_preview) = collect_jbang_source_directives(&raw_java_files);
    let effective_preview =
        any_preview || jbang_dir_preview || shebang_level.is_some_and(|l| l.preview);

    let inferred_level = if distinct_releases.len() == 1 {
        Some(LanguageLevel::new(distinct_releases[0], effective_preview))
    } else if distinct_releases.is_empty() {
        shebang_level
            .map(|l| LanguageLevel::new(l.release, effective_preview))
            .or_else(|| {
                jbang_dir_release.map(|r| LanguageLevel::new(r, effective_preview))
            })
    } else {
        None
    };

    let resolved_release = tier1_release
        .or_else(|| {
            if distinct_releases.len() == 1 {
                Some(distinct_releases[0])
            } else {
                distinct_releases.iter().copied().max()
            }
        })
        .or_else(|| shebang_level.map(|l| l.release))
        .or(jbang_dir_release)
        .unwrap_or(LanguageLevel::latest().release);

    let resolved_preview = explicit_config
        .as_ref()
        .and_then(|c| c.preview)
        .unwrap_or(effective_preview);

    let resolved_level = LanguageLevel::new(resolved_release, resolved_preview);

    // Assign FileIds and collect source texts for layout inference at resolved_level
    let mut file_paths = BTreeMap::new();
    let mut source_files = Vec::with_capacity(raw_java_files.len());
    for (idx, (rel_path, text)) in raw_java_files.iter().enumerate() {
        let file_id = FileId(idx as u32);
        file_paths.insert(rel_path.clone(), file_id);
        source_files.push((file_id, rel_path.as_str(), text.as_str()));
    }

    for res_dir in &manifest_meta.extra_resource_dirs {
        detected_resource_dirs.insert(normalize_rel_path(res_dir));
    }
    for res_dirs in manifest_meta.per_module_resource_dirs.values() {
        for res_dir in res_dirs {
            detected_resource_dirs.insert(normalize_rel_path(res_dir));
        }
    }
    let resource_dirs_owned: Vec<String> = detected_resource_dirs.into_iter().collect();
    let resource_dir_refs: Vec<&str> = resource_dirs_owned.iter().map(String::as_str).collect();

    // Combine Tier 2 manifest metadata with Tier 1 `.java-analyzer.toml` deltas (Tier 1 takes precedence)
    let mut combined_delta = explicit_config
        .as_ref()
        .map(|c| c.delta.clone())
        .unwrap_or_default();

    let mut add_manifest_roots = |mod_key: &str, src_dirs: &[(String, RootScope)], res_dirs: &[String]| {
        let mod_delta = combined_delta.modules.entry(mod_key.to_string()).or_default();
        for (src_dir, _scope) in src_dirs {
            let norm = normalize_rel_path(src_dir);
            if !mod_delta.sources.exclude.contains(&norm)
                && !mod_delta.sources.include.contains(&norm)
            {
                mod_delta.sources.include.push(norm);
            }
        }
        for res_dir in res_dirs {
            let norm = normalize_rel_path(res_dir);
            if !mod_delta.resources.exclude.contains(&norm)
                && !mod_delta.resources.include.contains(&norm)
            {
                mod_delta.resources.include.push(norm);
            }
        }
    };
    add_manifest_roots(
        ".",
        &manifest_meta.extra_source_dirs,
        &manifest_meta.extra_resource_dirs,
    );
    for (mod_key, src_dirs) in &manifest_meta.per_module_source_dirs {
        let res_dirs = manifest_meta
            .per_module_resource_dirs
            .get(mod_key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        add_manifest_roots(mod_key, src_dirs, res_dirs);
    }
    for (mod_key, res_dirs) in &manifest_meta.per_module_resource_dirs {
        if !manifest_meta.per_module_source_dirs.contains_key(mod_key) {
            add_manifest_roots(mod_key, &[], res_dirs);
        }
    }

    let mut layout = infer_workspace_layout_from_sources(
        &source_files,
        &resource_dir_refs,
        resolved_level,
        &combined_delta,
    );

    // Preserve explicit manifest-declared Test source-root scopes (e.g. Bazel `java_test`,
    // Elide `sources.test`, Maven `<testSourceDirectory>`) even for non-conventional directory names.
    let mut declared_src_scopes: BTreeMap<(String, String), RootScope> = BTreeMap::new();
    for (dir, scope) in &manifest_meta.extra_source_dirs {
        let key = (".".to_string(), normalize_rel_path(dir));
        declared_src_scopes
            .entry(key)
            .and_modify(|s| {
                if *scope == RootScope::Main {
                    *s = RootScope::Main;
                }
            })
            .or_insert(*scope);
    }
    for (mod_key, list) in &manifest_meta.per_module_source_dirs {
        for (dir, scope) in list {
            let key = (normalize_rel_path(mod_key), normalize_rel_path(dir));
            declared_src_scopes
                .entry(key)
                .and_modify(|s| {
                    if *scope == RootScope::Main {
                        *s = RootScope::Main;
                    }
                })
                .or_insert(*scope);
        }
    }
    for module in &mut layout.modules {
        for src in &mut module.sources {
            if let Some(&scope) = declared_src_scopes.get(&(module.rel_path.clone(), src.rel_path.clone()))
                && scope == RootScope::Test
            {
                src.scope = RootScope::Test;
            }
        }
    }

    let file_contents: BTreeMap<String, Arc<String>> = raw_java_files
        .into_iter()
        .map(|(rel_path, text)| (rel_path, Arc::new(text)))
        .collect();

    // Pass 1: Parse submodule `<mod.rel_path>/pom.xml` files and build workspace Maven coordinate map.
    let all_modules_snapshot = layout.modules.clone();
    let root_idx = layout
        .modules
        .iter()
        .position(|m| m.rel_path == ".")
        .or_else(|| (layout.modules.len() == 1).then_some(0));

    let parent_seed = MavenParentSeed {
        group_id: manifest_meta.maven_group_id.clone(),
        artifact_id: manifest_meta.maven_artifact_id.clone(),
        properties: manifest_meta.maven_properties.clone(),
        managed_versions: manifest_meta.maven_managed_versions.clone(),
        release: manifest_meta.maven_release,
        test_release: manifest_meta.maven_test_release,
        preview: manifest_meta.maven_preview,
    };

    let mut sub_poms: BTreeMap<usize, MavenPomMetadata> = BTreeMap::new();
    let mut maven_coords_to_module: BTreeMap<(String, String), ModuleId> = BTreeMap::new();

    if let Some(idx) = root_idx
        && layout.modules[idx].rel_path == "."
        && let (Some(g), Some(a)) = (
            manifest_meta.maven_group_id.as_ref(),
            manifest_meta.maven_artifact_id.as_ref(),
        )
    {
        maven_coords_to_module.insert((g.clone(), a.clone()), layout.modules[idx].id);
    }

    for (idx, module) in layout.modules.iter().enumerate() {
        if module.rel_path == "." {
            continue;
        }
        let sub_pom_path = workspace_dir.join(&module.rel_path).join("pom.xml");
        if sub_pom_path.is_file()
            && let Ok(content) = fs::read_to_string(&sub_pom_path)
        {
            let mut visited = BTreeSet::new();
            let sub_pom = parse_maven_pom_with_resolver(
                &content,
                Some(&parent_seed),
                &mut maven_resolver,
                &mut visited,
            );
            if let (Some(g), Some(a)) = (&sub_pom.group_id, &sub_pom.artifact_id) {
                maven_coords_to_module
                    .entry((g.clone(), a.clone()))
                    .or_insert(module.id);
            }
            sub_poms.insert(idx, sub_pom);
        }
    }

    // Pass 2: Merge Tier 2 compile-time manifest dependencies into the root module (respecting
    // Tier 1 excludes and resolving Maven sibling coordinates to `ModuleTarget::Workspace`).
    if let Some(idx) = root_idx {
        let root_mod = &mut layout.modules[idx];
        let tier1_root_excludes: Vec<String> = explicit_config
            .as_ref()
            .and_then(|c| {
                c.delta.modules.get(&root_mod.rel_path).or_else(|| {
                    root_mod
                        .module_name
                        .as_deref()
                        .and_then(|n| c.delta.modules.get(n))
                })
            })
            .map(|m| m.dependencies.exclude.clone())
            .unwrap_or_default();

        let mut root_deps = manifest_meta.dependencies;
        if let Some(extra) = manifest_meta.per_module_dependencies.remove(&root_mod.rel_path) {
            root_deps.extend(extra);
        }
        if let Some(ws_deps) = manifest_meta.pending_workspace_deps.remove(&root_mod.rel_path) {
            root_deps.extend(resolve_pending_workspace_deps(
                ws_deps,
                root_mod.id,
                &all_modules_snapshot,
            ));
        }

        attach_resolved_dependencies(
            root_deps,
            root_mod,
            &maven_coords_to_module,
            &tier1_root_excludes,
            &all_modules_snapshot,
        );

        if root_mod.rel_path == "."
            && let Some(test_rel) = manifest_meta.maven_test_release
        {
            let tier1_preview = explicit_config.as_ref().and_then(|c| {
                c.delta
                    .modules
                    .get(".")
                    .and_then(|m| m.preview)
                    .or(c.preview)
            });
            let preview = tier1_preview
                .unwrap_or(manifest_meta.maven_preview || root_mod.language_level.preview);
            root_mod.test_language_level = Some(LanguageLevel::new(test_rel, preview));
        }
    }

    // Apply parsed submodule `pom.xml` metadata and resolved sibling dependencies.
    for (idx, module) in layout.modules.iter_mut().enumerate() {
        if module.rel_path == "." {
            continue;
        }
        let mod_delta = explicit_config.as_ref().and_then(|c| {
            c.delta.modules.get(&module.rel_path).or_else(|| {
                module
                    .module_name
                    .as_deref()
                    .and_then(|n| c.delta.modules.get(n))
            })
        });
        let tier1_mod_release = mod_delta.and_then(|d| d.release);
        let tier1_preview = mod_delta
            .and_then(|d| d.preview)
            .or_else(|| explicit_config.as_ref().and_then(|c| c.preview));

        let tier1_mod_excludes: Vec<String> = mod_delta
            .map(|m| m.dependencies.exclude.clone())
            .unwrap_or_default();

        if let Some(sub_pom) = sub_poms.remove(&idx) {
            if tier1_release.is_none() && tier1_mod_release.is_none() {
                if let Some(sub_rel) = sub_pom.release {
                    let preview =
                        tier1_preview.unwrap_or(sub_pom.preview || module.language_level.preview);
                    module.language_level = LanguageLevel::new(sub_rel, preview);
                } else if sub_pom.preview && tier1_preview.is_none() {
                    module.language_level.preview = true;
                }
            }

            if let Some(test_rel) = sub_pom.test_release.or(manifest_meta.maven_test_release) {
                let preview =
                    tier1_preview.unwrap_or(sub_pom.preview || module.language_level.preview);
                module.test_language_level = Some(LanguageLevel::new(test_rel, preview));
            }

            attach_resolved_dependencies(
                sub_pom.dependencies,
                module,
                &maven_coords_to_module,
                &tier1_mod_excludes,
                &all_modules_snapshot,
            );
        } else if let Some(test_rel) = manifest_meta.maven_test_release {
            let preview = tier1_preview
                .unwrap_or(manifest_meta.maven_preview || module.language_level.preview);
            module.test_language_level = Some(LanguageLevel::new(test_rel, preview));
        }

        let mut mod_deps = manifest_meta
            .per_module_dependencies
            .remove(&module.rel_path)
            .unwrap_or_default();
        if let Some(ws_deps) = manifest_meta.pending_workspace_deps.remove(&module.rel_path) {
            mod_deps.extend(resolve_pending_workspace_deps(
                ws_deps,
                module.id,
                &all_modules_snapshot,
            ));
        }
        if !mod_deps.is_empty() {
            attach_resolved_dependencies(
                mod_deps,
                module,
                &maven_coords_to_module,
                &tier1_mod_excludes,
                &all_modules_snapshot,
            );
        }
    }

    let resolved_jdk = explicit_config
        .as_ref()
        .and_then(|c| c.jdk.clone())
        .or_else(|| {
            discover_jdks(Some(resolved_release))
                .into_iter()
                .next()
                .map(|c| c.home)
        });

    WorkspaceProbe {
        workspace_dir: workspace_dir.to_path_buf(),
        config_file,
        explicit_config,
        build_specs,
        version_specs,
        inferred_build,
        inferred_level,
        conflicts,
        resolved_build,
        resolved_level,
        resolved_jdk,
        layout,
        file_paths,
        file_contents,
    }
}

impl WorkspaceProbe {
    pub fn language_level_for_path(&self, file_path: &Path) -> LanguageLevel {
        let rel_path = file_path
            .strip_prefix(&self.workspace_dir)
            .ok()
            .or_else(|| (!file_path.is_absolute()).then_some(file_path));

        if let Some(rel) = rel_path {
            let norm = normalize_rel_path(&rel.to_string_lossy());

            let base_level = if let Some((module, src)) = self.layout.enclosing_source_root(&norm) {
                if let Some(rel) = src.release_override {
                    LanguageLevel::new(rel, module.language_level.preview)
                } else if src.scope == RootScope::Test
                    && let Some(test_lvl) = module.test_language_level
                {
                    test_lvl
                } else {
                    module.language_level
                }
            } else {
                let best_module = self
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
                    });

                if let Some(module) = best_module {
                    if RootScope::from_path(&norm) == RootScope::Test
                        && let Some(test_lvl) = module.test_language_level
                    {
                        test_lvl
                    } else {
                        module.language_level
                    }
                } else {
                    self.resolved_level
                }
            };

            if let Some(text) = self.file_contents.get(&norm) {
                let shebang = parse_shebang_level(text);
                let (jbang_rel, jbang_prev) = parse_jbang_directives(text);
                if shebang.is_some() || jbang_rel.is_some() || jbang_prev {
                    let release = shebang
                        .map(|l| l.release)
                        .or(jbang_rel)
                        .unwrap_or(base_level.release);
                    let preview =
                        shebang.is_some_and(|l| l.preview) || jbang_prev || base_level.preview;
                    return LanguageLevel::new(release, preview);
                }
            }
            return base_level;
        }
        self.resolved_level
    }
}
