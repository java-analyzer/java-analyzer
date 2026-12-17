mod starlark;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use ide::{ModuleDependency, ModuleTarget, RootScope, normalize_rel_path, parse_javac_options};

use super::{DetectedBuildSpec, DetectedVersionSpec, ManifestMetadata};
pub(super) use starlark::{extract_balanced_paren, split_top_level_commas};
use starlark::{
    extract_rule_calls, extract_starlark_src_strings, extract_starlark_strings,
    extract_top_level_list_strings, parse_starlark_kwargs, strip_starlark_comments,
};

#[derive(Debug, Clone)]
struct BazelMavenArtifact {
    group: String,
    artifact: String,
    version: String,
    classifier: Option<String>,
    default_scope: RootScope,
    sanitized_key: String,
    referenced: bool,
}

pub(super) fn introspect_bazel_workspace(
    workspace_dir: &Path,
    bazel_specs: &[&DetectedBuildSpec],
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let mut maven_artifacts: Vec<BazelMavenArtifact> = Vec::new();
    let mut seen_coords: BTreeSet<(String, String, String, Option<String>)> = BTreeSet::new();

    for spec in bazel_specs {
        let name = spec
            .manifest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if matches!(name, "MODULE.bazel" | "WORKSPACE" | "WORKSPACE.bazel")
            && let Ok(content) = fs::read_to_string(&spec.manifest_path)
        {
            extract_maven_install_artifacts(&content, &mut maven_artifacts, &mut seen_coords);
        }
    }

    let build_files = collect_bazel_build_files(workspace_dir);
    for (pkg_dir, build_path) in build_files {
        let Ok(content) = fs::read_to_string(&build_path) else {
            continue;
        };
        let stripped = strip_starlark_comments(&content);
        let local_targets = collect_local_target_names(&stripped);
        let file_label = if pkg_dir == "." {
            build_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("BUILD.bazel")
                .to_string()
        } else {
            format!(
                "{pkg_dir}/{}",
                build_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("BUILD.bazel")
            )
        };

        for (rule_name, args_body) in
            extract_rule_calls(&stripped, &["java_library", "java_binary", "java_test"])
        {
            let kwargs = parse_starlark_kwargs(&args_body);
            let testonly = kwargs
                .get("testonly")
                .is_some_and(|v| v.trim() == "True");
            let scope = if rule_name == "java_test" || testonly {
                RootScope::Test
            } else {
                RootScope::Main
            };

            if let Some(srcs_expr) = kwargs.get("srcs") {
                for src in extract_starlark_src_strings(srcs_expr) {
                    if let Some(src_dir) = resolve_bazel_source_dir(workspace_dir, &pkg_dir, &src) {
                        meta.add_source_dir(&pkg_dir, src_dir, scope);
                    }
                }
            }

            if let Some(res_expr) = kwargs.get("resources") {
                for res in extract_starlark_src_strings(res_expr) {
                    if let Some(res_dir) = resolve_bazel_resource_dir(&pkg_dir, &res) {
                        meta.add_resource_dir(&pkg_dir, res_dir);
                    }
                }
            }

            if let Some(javacopts_expr) = kwargs.get("javacopts") {
                let opts = extract_starlark_strings(javacopts_expr);
                let (rel, prev) = parse_javac_options(&opts);
                if prev {
                    meta.preview = true;
                }
                if let Some(release) = rel {
                    version_specs.push(DetectedVersionSpec {
                        source: file_label.clone(),
                        path: build_path.clone(),
                        release,
                        preview: prev,
                    });
                }
            }

            for (attr, exported) in [("deps", false), ("exports", true)] {
                if let Some(deps_expr) = kwargs.get(attr) {
                    for label in extract_starlark_strings(deps_expr) {
                        process_bazel_dep_label(
                            &pkg_dir,
                            &label,
                            scope,
                            exported,
                            &local_targets,
                            &mut maven_artifacts,
                            meta,
                        );
                    }
                }
            }
        }
    }

    for art in maven_artifacts {
        if !art.referenced {
            meta.add_dependency(
                ".",
                ModuleDependency::Maven {
                    group: art.group,
                    artifact: art.artifact,
                    version: art.version,
                    classifier: art.classifier,
                    scope: art.default_scope,
                },
            );
        }
    }
}

fn collect_bazel_build_files(workspace_dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut result = BTreeMap::new();
    let mut dirs = vec![workspace_dir.to_path_buf()];

    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut build_bazel: Option<PathBuf> = None;
        let mut plain_build: Option<PathBuf> = None;
        let mut subdirs: Vec<PathBuf> = Vec::new();

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                if !should_skip_bazel_dir(&name) {
                    subdirs.push(path);
                }
            } else if name == "BUILD.bazel" {
                build_bazel = Some(path);
            } else if name == "BUILD" {
                plain_build = Some(path);
            }
        }

        if let Some(chosen) = build_bazel.or(plain_build)
            && let Ok(rel_dir) = dir.strip_prefix(workspace_dir)
        {
            let pkg_dir = if rel_dir.as_os_str().is_empty() {
                ".".to_string()
            } else {
                normalize_rel_path(&rel_dir.to_string_lossy())
            };
            result.insert(pkg_dir, chosen);
        }

        subdirs.sort();
        dirs.extend(subdirs);
    }

    result
}

fn should_skip_bazel_dir(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with("bazel-")
        || matches!(
            name,
            "target" | "build" | "out" | "dist" | "bin" | "node_modules"
        )
}

fn extract_maven_install_artifacts(
    content: &str,
    out: &mut Vec<BazelMavenArtifact>,
    seen: &mut BTreeSet<(String, String, String, Option<String>)>,
) {
    let stripped = strip_starlark_comments(content);

    for (_, body) in extract_rule_calls(&stripped, &["maven.install", "maven_install"]) {
        let kwargs = parse_starlark_kwargs(&body);
        if let Some(artifacts_expr) = kwargs.get("artifacts") {
            for (_, art_body) in
                extract_rule_calls(artifacts_expr, &["maven.artifact", "maven_artifact"])
            {
                if let Some(art) = parse_maven_artifact_call(&art_body) {
                    push_bazel_maven_artifact(art, out, seen);
                }
            }
            for coord in extract_top_level_list_strings(artifacts_expr) {
                if let Some(art) = parse_bazel_maven_coord(&coord) {
                    push_bazel_maven_artifact(art, out, seen);
                }
            }
        }
    }

    // Also pick up standalone `maven.artifact(...)` / `maven_artifact(...)` calls.
    for (_, art_body) in extract_rule_calls(&stripped, &["maven.artifact", "maven_artifact"]) {
        if let Some(art) = parse_maven_artifact_call(&art_body) {
            push_bazel_maven_artifact(art, out, seen);
        }
    }
}

fn push_bazel_maven_artifact(
    art: BazelMavenArtifact,
    out: &mut Vec<BazelMavenArtifact>,
    seen: &mut BTreeSet<(String, String, String, Option<String>)>,
) {
    let key = (
        art.group.clone(),
        art.artifact.clone(),
        art.version.clone(),
        art.classifier.clone(),
    );
    if seen.insert(key) {
        out.push(art);
    }
}

fn parse_maven_artifact_call(body: &str) -> Option<BazelMavenArtifact> {
    let kwargs = parse_starlark_kwargs(body);
    let (group, artifact, version) =
        if let (Some(g), Some(a)) = (kwargs.get("group"), kwargs.get("artifact")) {
            let g = extract_starlark_strings(g).into_iter().next()?;
            let a = extract_starlark_strings(a).into_iter().next()?;
            let v = kwargs
                .get("version")
                .and_then(|expr| extract_starlark_strings(expr).into_iter().next())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "*".to_string());
            (g, a, v)
        } else {
            let positional = extract_starlark_strings(body);
            if positional.len() < 2 {
                return None;
            }
            let g = positional.first()?.clone();
            let a = positional.get(1)?.clone();
            let v = positional
                .get(2)
                .cloned()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "*".to_string());
            (g, a, v)
        };

    let classifier = kwargs
        .get("classifier")
        .and_then(|expr| extract_starlark_strings(expr).into_iter().next())
        .filter(|s| !s.is_empty());
    let testonly = kwargs
        .get("testonly")
        .is_some_and(|v| v.trim() == "True");

    Some(BazelMavenArtifact {
        sanitized_key: sanitize_bazel_maven_target(&group, &artifact),
        group,
        artifact,
        version,
        classifier,
        default_scope: if testonly {
            RootScope::Test
        } else {
            RootScope::Main
        },
        referenced: false,
    })
}

fn parse_bazel_maven_coord(coord: &str) -> Option<BazelMavenArtifact> {
    let parts: Vec<&str> = coord.trim().split(':').collect();
    let (group, artifact, version, classifier) = match parts.as_slice() {
        [g, a] if !g.is_empty() && !a.is_empty() => {
            ((*g).to_string(), (*a).to_string(), "*".to_string(), None)
        }
        [g, a, v] if !g.is_empty() && !a.is_empty() => (
            (*g).to_string(),
            (*a).to_string(),
            if v.is_empty() {
                "*".to_string()
            } else {
                (*v).to_string()
            },
            None,
        ),
        [g, a, p3, p4] if !g.is_empty() && !a.is_empty() => {
            if matches!(*p3, "jar" | "aar" | "pom" | "test-jar" | "war" | "bundle") {
                ((*g).to_string(), (*a).to_string(), (*p4).to_string(), None)
            } else {
                (
                    (*g).to_string(),
                    (*a).to_string(),
                    (*p3).to_string(),
                    Some((*p4).to_string()),
                )
            }
        }
        [g, a, _pkg, cls, v] if !g.is_empty() && !a.is_empty() => (
            (*g).to_string(),
            (*a).to_string(),
            (*v).to_string(),
            (!cls.is_empty()).then(|| (*cls).to_string()),
        ),
        _ => return None,
    };

    Some(BazelMavenArtifact {
        sanitized_key: sanitize_bazel_maven_target(&group, &artifact),
        group,
        artifact,
        version,
        classifier,
        default_scope: RootScope::Main,
        referenced: false,
    })
}

fn sanitize_bazel_maven_target(group: &str, artifact: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect()
    };
    format!("{}_{}", clean(group), clean(artifact))
}

fn process_bazel_dep_label(
    pkg_dir: &str,
    label: &str,
    scope: RootScope,
    exported: bool,
    local_targets: &BTreeSet<String>,
    maven_artifacts: &mut [BazelMavenArtifact],
    meta: &mut ManifestMetadata,
) {
    let trimmed = label.trim();
    if trimmed.is_empty() || trimmed.starts_with("//visibility:") {
        return;
    }

    if trimmed.starts_with('@') {
        let target_name = trimmed
            .rsplit_once(':')
            .map(|(_, t)| t)
            .or_else(|| trimmed.rsplit_once('/').map(|(_, t)| t))
            .unwrap_or(trimmed);
        let mut matched = false;
        for art in maven_artifacts.iter_mut() {
            if art.sanitized_key == target_name {
                art.referenced = true;
                matched = true;
                meta.add_dependency(
                    pkg_dir,
                    ModuleDependency::Maven {
                        group: art.group.clone(),
                        artifact: art.artifact.clone(),
                        version: art.version.clone(),
                        classifier: art.classifier.clone(),
                        scope,
                    },
                );
            }
        }
        if !matched {
            meta.add_dependency(
                pkg_dir,
                ModuleDependency::Module {
                    target: ModuleTarget::External(trimmed.to_string()),
                    scope,
                    exported,
                },
            );
        }
        return;
    }

    if trimmed.starts_with(':') {
        return;
    }

    if let Some(rest) = trimmed.strip_prefix("//") {
        let pkg_part = rest.split(':').next().unwrap_or(rest);
        let target_pkg = if pkg_part.is_empty() {
            ".".to_string()
        } else {
            normalize_rel_path(pkg_part)
        };
        if target_pkg != pkg_dir {
            meta.add_workspace_dep(pkg_dir, target_pkg, scope, exported);
        }
        return;
    }

    if !trimmed.contains('/') && local_targets.contains(trimmed) {
        return;
    }

    meta.add_dependency(
        pkg_dir,
        ModuleDependency::Module {
            target: ModuleTarget::External(trimmed.to_string()),
            scope,
            exported,
        },
    );
}

fn collect_local_target_names(stripped: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in stripped.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name")
            && let Some(rhs) = rest.trim_start().strip_prefix('=')
            && let Some(name) = extract_starlark_strings(rhs).into_iter().next()
        {
            names.insert(name);
        }
    }
    names
}

fn resolve_bazel_source_dir(workspace_dir: &Path, pkg_dir: &str, raw: &str) -> Option<String> {
    let rel = join_pkg_rel(pkg_dir, raw)?;
    if rel.contains('*') {
        return Some(strip_glob_suffix(&rel, pkg_dir));
    }
    if rel.ends_with(".java") {
        for marker in ["/src/main/java/", "/src/test/java/"] {
            if let Some((prefix, _)) = rel.split_once(marker) {
                let marker_no_trailing = marker.trim_end_matches('/');
                return Some(normalize_rel_path(&format!("{prefix}{marker_no_trailing}")));
            }
        }
        for marker in ["src/main/java/", "src/test/java/"] {
            if rel.starts_with(marker) {
                return Some(marker.trim_end_matches('/').to_string());
            }
        }
        let parent = rel
            .rsplit_once('/')
            .map(|(p, _)| normalize_rel_path(p))
            .unwrap_or_else(|| pkg_dir.to_string());
        let abs = workspace_dir.join(&rel);
        if let Ok(src_text) = fs::read_to_string(&abs)
            && let Some(pkg_name) = extract_java_package_decl(&src_text)
        {
            let pkg_suffix = pkg_name.replace('.', "/");
            if parent == pkg_suffix {
                return Some(".".to_string());
            }
            if let Some(stripped) = parent.strip_suffix(&format!("/{pkg_suffix}")) {
                return Some(normalize_rel_path(stripped));
            }
        }
        return Some(parent);
    }
    Some(rel)
}

fn resolve_bazel_resource_dir(pkg_dir: &str, raw: &str) -> Option<String> {
    let rel = join_pkg_rel(pkg_dir, raw)?;
    if rel.contains('*') {
        return Some(strip_glob_suffix(&rel, pkg_dir));
    }
    if rel.contains('.') {
        return Some(
            rel.rsplit_once('/')
                .map(|(p, _)| normalize_rel_path(p))
                .unwrap_or_else(|| pkg_dir.to_string()),
        );
    }
    Some(rel)
}

fn join_pkg_rel(pkg_dir: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('@') {
        return None;
    }
    let combined = if pkg_dir == "." {
        trimmed.to_string()
    } else {
        format!("{pkg_dir}/{trimmed}")
    };
    Some(normalize_rel_path(&combined))
}

fn strip_glob_suffix(rel: &str, fallback_dir: &str) -> String {
    let mut kept = Vec::new();
    for seg in rel.split('/') {
        if seg.contains('*') || seg.contains('?') {
            break;
        }
        kept.push(seg);
    }
    if kept.is_empty() {
        fallback_dir.to_string()
    } else {
        normalize_rel_path(&kept.join("/"))
    }
}

fn extract_java_package_decl(src: &str) -> Option<String> {
    for line in src.lines().take(40) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("package ") {
            let pkg = rest.split(';').next()?.trim();
            if !pkg.is_empty() {
                return Some(pkg.to_string());
            }
        }
    }
    None
}
