use std::{collections::BTreeMap, fs, path::Path};

use ide::{ModuleDependency, ModuleId, ModuleTarget, Release, RootScope, normalize_rel_path};

use super::{
    BuildToolKind, DetectedBuildSpec, DetectedVersionSpec,
    ant_ivy::{introspect_ant_build_xml, introspect_ivy_xml},
    bazel::introspect_bazel_workspace,
    elide::introspect_elide_manifest,
    gradle::introspect_gradle_build,
    jbang::introspect_jbang_properties,
    maven::{MavenResolver, introspect_maven_pom},
    mill::introspect_mill_build,
    sbt::introspect_sbt_build,
};

pub(super) fn detect_build_specs(workspace_dir: &Path) -> Vec<DetectedBuildSpec> {
    let candidates: &[(&str, BuildToolKind)] = &[
        ("pom.xml", BuildToolKind::Maven),
        ("build.gradle", BuildToolKind::Gradle),
        ("build.gradle.kts", BuildToolKind::Gradle),
        ("settings.gradle", BuildToolKind::Gradle),
        ("settings.gradle.kts", BuildToolKind::Gradle),
        // Ant and Apache Ivy pair together as BuildToolKind::Ant
        ("build.xml", BuildToolKind::Ant),
        ("ivy.xml", BuildToolKind::Ant),
        ("ivysettings.xml", BuildToolKind::Ant),
        ("MODULE.bazel", BuildToolKind::Bazel),
        ("WORKSPACE", BuildToolKind::Bazel),
        ("WORKSPACE.bazel", BuildToolKind::Bazel),
        ("BUILD.bazel", BuildToolKind::Bazel),
        ("build.mill", BuildToolKind::Mill),
        ("build.mill.scala", BuildToolKind::Mill),
        ("build.sc", BuildToolKind::Mill),
        ("build.sbt", BuildToolKind::Sbt),
        ("elide.pkl", BuildToolKind::Elide),
        ("elide.yaml", BuildToolKind::Elide),
        ("elide.yml", BuildToolKind::Elide),
        ("elide.json", BuildToolKind::Elide),
        ("jbang.properties", BuildToolKind::JBang),
    ];

    let mut specs = Vec::new();
    for (file_name, kind) in candidates {
        let path = workspace_dir.join(file_name);
        if path.is_file() {
            specs.push(DetectedBuildSpec {
                kind: *kind,
                manifest_path: path,
            });
        }
    }
    specs
}

#[derive(Default)]
pub(super) struct ManifestMetadata {
    pub(super) extra_source_dirs: Vec<(String, RootScope)>,
    pub(super) extra_resource_dirs: Vec<String>,
    pub(super) dependencies: Vec<ModuleDependency>,
    pub(super) per_module_source_dirs: BTreeMap<String, Vec<(String, RootScope)>>,
    pub(super) per_module_resource_dirs: BTreeMap<String, Vec<String>>,
    pub(super) per_module_dependencies: BTreeMap<String, Vec<ModuleDependency>>,
    pub(super) pending_workspace_deps: BTreeMap<String, Vec<(String, RootScope, bool)>>,
    pub(super) maven_group_id: Option<String>,
    pub(super) maven_artifact_id: Option<String>,
    pub(super) maven_properties: BTreeMap<String, String>,
    pub(super) maven_managed_versions: BTreeMap<(String, String), String>,
    pub(super) maven_release: Option<Release>,
    pub(super) maven_test_release: Option<Release>,
    pub(super) maven_preview: bool,
    pub(super) preview: bool,
}

impl ManifestMetadata {
    pub(super) fn add_source_dir(&mut self, mod_dir: &str, dir: String, scope: RootScope) {
        let norm = normalize_rel_path(&dir);
        if mod_dir == "." {
            if !self.extra_source_dirs.iter().any(|(d, _)| d == &norm) {
                self.extra_source_dirs.push((norm, scope));
            }
        } else {
            let list = self
                .per_module_source_dirs
                .entry(normalize_rel_path(mod_dir))
                .or_default();
            if !list.iter().any(|(d, _)| d == &norm) {
                list.push((norm, scope));
            }
        }
    }

    pub(super) fn add_resource_dir(&mut self, mod_dir: &str, dir: String) {
        let norm = normalize_rel_path(&dir);
        if mod_dir == "." {
            if !self.extra_resource_dirs.contains(&norm) {
                self.extra_resource_dirs.push(norm);
            }
        } else {
            let list = self
                .per_module_resource_dirs
                .entry(normalize_rel_path(mod_dir))
                .or_default();
            if !list.contains(&norm) {
                list.push(norm);
            }
        }
    }

    pub(super) fn add_dependency(&mut self, mod_dir: &str, dep: ModuleDependency) {
        if mod_dir == "." {
            if !self.dependencies.contains(&dep) {
                self.dependencies.push(dep);
            }
        } else {
            let list = self
                .per_module_dependencies
                .entry(normalize_rel_path(mod_dir))
                .or_default();
            if !list.contains(&dep) {
                list.push(dep);
            }
        }
    }

    pub(super) fn add_workspace_dep(
        &mut self,
        mod_dir: &str,
        target: String,
        scope: RootScope,
        exported: bool,
    ) {
        let key = normalize_rel_path(mod_dir);
        let entry = self.pending_workspace_deps.entry(key).or_default();
        let item = (normalize_rel_path(&target), scope, exported);
        if !entry.contains(&item) {
            entry.push(item);
        }
    }
}

pub(super) fn resolve_pending_workspace_deps(
    pending: Vec<(String, RootScope, bool)>,
    self_id: ModuleId,
    all_modules: &[ide::ModuleData],
) -> Vec<ModuleDependency> {
    let mut resolved = Vec::new();
    for (target, scope, exported) in pending {
        let matched = all_modules
            .iter()
            .find(|m| m.rel_path == target || m.module_name.as_deref() == Some(target.as_str()))
            .or_else(|| {
                let mut by_leaf = all_modules
                    .iter()
                    .filter(|m| m.rel_path.rsplit('/').next() == Some(target.as_str()));
                let first = by_leaf.next()?;
                by_leaf.next().is_none().then_some(first)
            });

        if let Some(target_mod) = matched {
            if target_mod.id != self_id {
                resolved.push(ModuleDependency::Module {
                    target: ModuleTarget::Workspace(target_mod.id),
                    scope,
                    exported,
                });
            }
        } else {
            resolved.push(ModuleDependency::Path {
                path: target,
                scope,
            });
        }
    }
    resolved
}

pub(super) fn attach_resolved_dependencies(
    deps: Vec<ModuleDependency>,
    module: &mut ide::ModuleData,
    maven_coords_to_module: &BTreeMap<(String, String), ModuleId>,
    tier1_excludes: &[String],
    all_modules_snapshot: &[ide::ModuleData],
) {
    for dep in deps {
        let resolved = match &dep {
            ModuleDependency::Maven {
                group,
                artifact,
                scope,
                ..
            } => {
                if let Some(&target_id) =
                    maven_coords_to_module.get(&(group.clone(), artifact.clone()))
                    && target_id != module.id
                {
                    ModuleDependency::Module {
                        target: ModuleTarget::Workspace(target_id),
                        scope: *scope,
                        exported: false,
                    }
                } else {
                    dep.clone()
                }
            }
            _ => dep.clone(),
        };
        let excluded = tier1_excludes.iter().any(|f| {
            dep.matches_filter(f, all_modules_snapshot)
                || resolved.matches_filter(f, all_modules_snapshot)
        });
        if !excluded && !module.dependencies.contains(&resolved) {
            module.dependencies.push(resolved);
        }
    }
}

pub(super) fn introspect_manifests(
    workspace_dir: &Path,
    build_specs: &[DetectedBuildSpec],
    maven_resolver: &mut MavenResolver,
    version_specs: &mut Vec<DetectedVersionSpec>,
) -> ManifestMetadata {
    let mut meta = ManifestMetadata::default();
    let mut ant_props: BTreeMap<String, String> = BTreeMap::new();
    let mut ivy_contents: Vec<String> = Vec::new();
    let mut bazel_specs: Vec<&DetectedBuildSpec> = Vec::new();

    for spec in build_specs {
        if spec.kind == BuildToolKind::Bazel {
            bazel_specs.push(spec);
            continue;
        }
        let file_name = spec
            .manifest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let Ok(content) = fs::read_to_string(&spec.manifest_path) else {
            continue;
        };

        match file_name {
            "pom.xml" => {
                introspect_maven_pom(
                    &content,
                    &spec.manifest_path,
                    maven_resolver,
                    version_specs,
                    &mut meta,
                );
            }
            "build.gradle" | "build.gradle.kts" => {
                introspect_gradle_build(
                    &content,
                    file_name,
                    &spec.manifest_path,
                    version_specs,
                    &mut meta,
                );
            }
            "build.xml" => {
                let props = introspect_ant_build_xml(
                    workspace_dir,
                    &content,
                    &spec.manifest_path,
                    version_specs,
                    &mut meta,
                );
                for (k, v) in props {
                    ant_props.entry(k).or_insert(v);
                }
            }
            "ivy.xml" => {
                ivy_contents.push(content);
            }
            "build.mill" | "build.mill.scala" | "build.sc" => {
                introspect_mill_build(
                    workspace_dir,
                    &content,
                    file_name,
                    &spec.manifest_path,
                    version_specs,
                    &mut meta,
                );
            }
            "build.sbt" => {
                introspect_sbt_build(&content, &spec.manifest_path, version_specs, &mut meta);
            }
            "elide.pkl" | "elide.yaml" | "elide.yml" | "elide.json" => {
                introspect_elide_manifest(
                    &content,
                    file_name,
                    &spec.manifest_path,
                    version_specs,
                    &mut meta,
                );
            }
            "jbang.properties" => {
                introspect_jbang_properties(
                    &content,
                    &spec.manifest_path,
                    version_specs,
                    &mut meta,
                );
            }
            _ => {}
        }
    }

    if !bazel_specs.is_empty() {
        introspect_bazel_workspace(workspace_dir, &bazel_specs, version_specs, &mut meta);
    }

    // Process ivy.xml after build.xml so Ant properties (including <property file="..."/>) are shared.
    for ivy_content in ivy_contents {
        introspect_ivy_xml(&ivy_content, &ant_props, &mut meta);
    }

    meta
}
