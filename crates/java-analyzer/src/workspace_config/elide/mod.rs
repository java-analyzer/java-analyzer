mod pkl;
mod yaml;

use std::path::Path;

use ide::{
    ModuleDependency, Release, RootScope, normalize_rel_path, parse_javac_options,
    parse_release_str,
};
use serde_json::Value;

use super::{DetectedVersionSpec, ManifestMetadata};

pub(super) fn introspect_elide_manifest(
    content: &str,
    file_name: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let root = match file_name {
        "elide.json" => match serde_json::from_str::<Value>(content) {
            Ok(v) => Some(v),
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "failed to parse elide.json");
                None
            }
        },
        "elide.yaml" | "elide.yml" => yaml::parse_lightweight_yaml(content, path),
        "elide.pkl" => pkl::parse_lightweight_pkl(content, path),
        _ => None,
    };

    let Some(root) = root else {
        return;
    };

    extract_elide_jvm_release(&root, file_name, path, version_specs, meta);
    extract_elide_roots(&root, meta);
    extract_elide_dependencies(&root, meta);
}

fn extract_elide_jvm_release(
    root: &Value,
    file_name: &str,
    path: &Path,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let candidates = [
        root.get("jvm"),
        root.get("java"),
        root.get("build").and_then(|b| b.get("jvm")),
        root.get("build").and_then(|b| b.get("java")),
        Some(root),
    ];

    let mut found_release: Option<Release> = None;
    let mut found_preview = false;

    for cand in candidates.into_iter().flatten() {
        if found_release.is_none() {
            if let Some(s) = cand.as_str() {
                found_release = parse_release_str(s);
            } else if let Some(n) = cand.as_u64() {
                found_release = parse_release_str(&n.to_string());
            } else if let Some(obj) = cand.as_object() {
                for key in [
                    "release",
                    "target",
                    "javaVersion",
                    "java",
                    "source",
                    "toolchain",
                    "version",
                ] {
                    if let Some(val) = obj.get(key) {
                        if let Some(s) = val.as_str() {
                            found_release = parse_release_str(s);
                        } else if let Some(n) = val.as_u64() {
                            found_release = parse_release_str(&n.to_string());
                        }
                        if found_release.is_some() {
                            break;
                        }
                    }
                }
            }
        }

        if let Some(obj) = cand.as_object() {
            if obj.get("preview").and_then(Value::as_bool) == Some(true)
                || obj.get("enablePreview").and_then(Value::as_bool) == Some(true)
            {
                found_preview = true;
            }
            for javac_key in ["javac", "compiler"] {
                if let Some(javac_val) = obj.get(javac_key) {
                    if let Some(r) = javac_val
                        .get("release")
                        .and_then(value_to_release)
                        .or_else(|| javac_val.get("target").and_then(value_to_release))
                        .or_else(|| javac_val.get("source").and_then(value_to_release))
                        && found_release.is_none()
                    {
                        found_release = Some(r);
                    }
                    let mut flags = Vec::new();
                    collect_string_list(javac_val.get("flags"), &mut flags);
                    collect_string_list(javac_val.get("options"), &mut flags);
                    collect_string_list(javac_val.get("args"), &mut flags);
                    let (rel, prev) = parse_javac_options(&flags);
                    if found_release.is_none() {
                        found_release = rel;
                    }
                    found_preview |= prev;
                }
            }
            let mut flags = Vec::new();
            collect_string_list(obj.get("javacOptions"), &mut flags);
            collect_string_list(obj.get("compilerArgs"), &mut flags);
            let (rel, prev) = parse_javac_options(&flags);
            if found_release.is_none() {
                found_release = rel;
            }
            found_preview |= prev;
        }
    }

    if found_preview {
        meta.preview = true;
    }
    if let Some(release) = found_release {
        version_specs.push(DetectedVersionSpec {
            source: file_name.to_string(),
            path: path.to_path_buf(),
            release,
            preview: found_preview,
        });
    }
}

fn value_to_release(v: &Value) -> Option<Release> {
    match v {
        Value::String(s) => parse_release_str(s),
        Value::Number(n) => n.as_u64().and_then(|u| parse_release_str(&u.to_string())),
        _ => None,
    }
}

fn collect_string_list(val: Option<&Value>, out: &mut Vec<String>) {
    let Some(val) = val else {
        return;
    };
    match val {
        Value::String(s) => {
            for tok in s.split_whitespace() {
                out.push(tok.to_string());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                }
            }
        }
        _ => {}
    }
}

fn extract_elide_roots(root: &Value, meta: &mut ManifestMetadata) {
    let containers = [Some(root), root.get("jvm"), root.get("java")];
    for container in containers.into_iter().flatten() {
        if let Some(sources) = container.get("sources") {
            collect_elide_source_value(sources, None, meta);
        }
        if let Some(test_sources) = container.get("testSources") {
            collect_elide_source_value(test_sources, Some(RootScope::Test), meta);
        }
        if let Some(resources) = container.get("resources") {
            collect_elide_resource_value(resources, meta);
        }
    }
}

fn collect_elide_source_value(
    val: &Value,
    forced_scope: Option<RootScope>,
    meta: &mut ManifestMetadata,
) {
    match val {
        Value::String(s) => {
            if let Some(norm) = clean_elide_path(s) {
                let scope = forced_scope.unwrap_or_else(|| RootScope::from_path(&norm));
                meta.add_source_dir(".", norm, scope);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_elide_source_value(item, forced_scope, meta);
            }
        }
        Value::Object(obj) => {
            let obj_scope = forced_scope.or_else(|| {
                obj.get("type")
                    .and_then(Value::as_str)
                    .map(|t| {
                        if t.eq_ignore_ascii_case("test") {
                            RootScope::Test
                        } else {
                            RootScope::Main
                        }
                    })
            });
            if let Some(paths) = obj
                .get("paths")
                .or_else(|| obj.get("dirs"))
                .or_else(|| obj.get("src"))
            {
                collect_elide_source_value(paths, obj_scope, meta);
            }
            if let Some(res) = obj.get("resources") {
                collect_elide_resource_value(res, meta);
            }
            for (k, v) in obj {
                if matches!(
                    k.as_str(),
                    "paths" | "dirs" | "src" | "resources" | "type"
                ) {
                    continue;
                }
                let key_scope = obj_scope.or_else(|| {
                    if k.eq_ignore_ascii_case("test") || k.eq_ignore_ascii_case("tests") {
                        Some(RootScope::Test)
                    } else if k.eq_ignore_ascii_case("main") {
                        Some(RootScope::Main)
                    } else {
                        None
                    }
                });
                collect_elide_source_value(v, key_scope, meta);
            }
        }
        _ => {}
    }
}

fn collect_elide_resource_value(val: &Value, meta: &mut ManifestMetadata) {
    match val {
        Value::String(s) => {
            if let Some(norm) = clean_elide_path(s) {
                meta.add_resource_dir(".", norm);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_elide_resource_value(item, meta);
            }
        }
        Value::Object(obj) => {
            for v in obj.values() {
                collect_elide_resource_value(v, meta);
            }
        }
        _ => {}
    }
}

fn clean_elide_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut kept = Vec::new();
    for seg in trimmed.split('/') {
        if seg.contains('*') {
            break;
        }
        kept.push(seg);
    }
    if kept.is_empty() {
        return None;
    }
    let norm = normalize_rel_path(&kept.join("/"));
    (norm != ".").then_some(norm)
}

fn extract_elide_dependencies(root: &Value, meta: &mut ManifestMetadata) {
    let dep_roots = [
        root.get("dependencies"),
        root.get("jvm").and_then(|j| j.get("dependencies")),
    ];
    for dep_root in dep_roots.into_iter().flatten() {
        if let Some(maven) = dep_root.get("maven") {
            extract_elide_dep_container(maven, RootScope::Main, meta);
        } else {
            extract_elide_dep_container(dep_root, RootScope::Main, meta);
        }
    }
}

fn extract_elide_dep_container(
    val: &Value,
    default_scope: RootScope,
    meta: &mut ManifestMetadata,
) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                if let Some(dep) = parse_elide_dep_item(item, default_scope) {
                    meta.add_dependency(".", dep);
                }
            }
        }
        Value::Object(obj) => {
            for (k, v) in obj {
                let scope = match k.as_str() {
                    "packages" | "compile" | "implementation" | "api" | "compileOnly"
                    | "provided" | "deps" => Some(RootScope::Main),
                    "testPackages" | "test" | "testImplementation" | "testCompileOnly"
                    | "testCompile" | "testDeps" => Some(RootScope::Test),
                    "runtime" | "runtimeOnly" | "runtimePackages" => None,
                    _ => continue,
                };
                if let Some(scope) = scope {
                    extract_elide_dep_container(v, scope, meta);
                }
            }
        }
        _ => {}
    }
}

fn parse_elide_dep_item(item: &Value, default_scope: RootScope) -> Option<ModuleDependency> {
    match item {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(ModuleDependency::parse(trimmed, default_scope, &[]))
            }
        }
        Value::Object(obj) => {
            if let Some(scope_str) = obj.get("scope").and_then(Value::as_str) {
                let lower = scope_str.trim().to_ascii_lowercase();
                if lower == "runtime" {
                    return None;
                }
            }
            let scope = obj
                .get("scope")
                .and_then(Value::as_str)
                .map(|s| {
                    if s.eq_ignore_ascii_case("test") {
                        RootScope::Test
                    } else {
                        default_scope
                    }
                })
                .unwrap_or(default_scope);

            if let Some(coord) = obj
                .get("coordinate")
                .or_else(|| obj.get("coords"))
                .and_then(Value::as_str)
            {
                return Some(ModuleDependency::parse(coord, scope, &[]));
            }

            let group = obj.get("group").and_then(Value::as_str)?.trim();
            let artifact = obj
                .get("name")
                .or_else(|| obj.get("artifact"))
                .and_then(Value::as_str)?
                .trim();
            if group.is_empty() || artifact.is_empty() {
                return None;
            }
            let version = obj
                .get("version")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("*")
                .to_string();
            let classifier = obj
                .get("classifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            Some(ModuleDependency::Maven {
                group: group.to_string(),
                artifact: artifact.to_string(),
                version,
                classifier,
                scope,
            })
        }
        _ => None,
    }
}
