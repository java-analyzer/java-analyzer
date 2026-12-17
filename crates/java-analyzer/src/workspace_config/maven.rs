use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

use ide::{ModuleDependency, Release, RootScope, normalize_rel_path};
use roxmltree::{Document, Node};

use super::{
    DetectedVersionSpec, ManifestMetadata, parse_version_string,
    xml::{child_text, direct_child_text, expand_props, has_any_ancestor, is_tag, parse_xml},
};

const MAX_PARENT_DEPTH: usize = 16;

#[derive(Default)]
pub(super) struct MavenPomMetadata {
    pub(super) group_id: Option<String>,
    pub(super) artifact_id: Option<String>,
    pub(super) release: Option<Release>,
    pub(super) test_release: Option<Release>,
    pub(super) preview: bool,
    pub(super) extra_source_dirs: Vec<(String, RootScope)>,
    pub(super) dependencies: Vec<ModuleDependency>,
    pub(super) properties: BTreeMap<String, String>,
    pub(super) managed_versions: BTreeMap<(String, String), String>,
}

/// Parent metadata inherited from an already-parsed workspace root `pom.xml`.
#[derive(Clone, Default)]
pub(super) struct MavenParentSeed {
    pub(super) group_id: Option<String>,
    pub(super) artifact_id: Option<String>,
    pub(super) properties: BTreeMap<String, String>,
    pub(super) managed_versions: BTreeMap<(String, String), String>,
    pub(super) release: Option<Release>,
    pub(super) test_release: Option<Release>,
    pub(super) preview: bool,
}

#[derive(Clone, Default)]
struct ResolvedExternalPom {
    release: Option<Release>,
    test_release: Option<Release>,
    preview: bool,
    properties: BTreeMap<String, String>,
    managed_versions: BTreeMap<(String, String), String>,
}

/// Resolves external Maven parent POMs and `<scope>import</scope>` BOMs from a local repository
/// (defaulting to `~/.m2/repository`) and evaluates `<activation><jdk>` profiles.
pub(super) struct MavenResolver {
    m2_repo: Option<PathBuf>,
    active_jdk: Option<Release>,
    cache: BTreeMap<(String, String, String), Option<ResolvedExternalPom>>,
}

impl MavenResolver {
    pub(super) fn new(m2_repo: Option<PathBuf>, active_jdk: Option<Release>) -> Self {
        Self {
            m2_repo,
            active_jdk,
            cache: BTreeMap::new(),
        }
    }

    fn resolve_external_pom(
        &mut self,
        group: &str,
        artifact: &str,
        version: &str,
        visited: &mut BTreeSet<(String, String, String)>,
    ) -> Option<ResolvedExternalPom> {
        let key = (group.to_string(), artifact.to_string(), version.to_string());
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        if visited.len() >= MAX_PARENT_DEPTH || visited.contains(&key) {
            return None;
        }
        let m2_repo = self.m2_repo.as_deref()?;
        let pom_path = m2_pom_path(m2_repo, group, artifact, version)?;
        let Ok(content) = fs::read_to_string(&pom_path) else {
            self.cache.insert(key, None);
            return None;
        };

        visited.insert(key.clone());
        let parsed = parse_maven_pom_with_resolver(&content, None, self, visited);
        visited.remove(&key);

        let resolved = ResolvedExternalPom {
            release: parsed.release,
            test_release: parsed.test_release,
            preview: parsed.preview,
            properties: parsed.properties,
            managed_versions: parsed.managed_versions,
        };
        self.cache.insert(key, Some(resolved.clone()));
        Some(resolved)
    }
}

pub(super) fn default_m2_repo() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".m2").join("repository"))
}

fn is_safe_coord_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("${")
        && !s.contains('/')
        && !s.contains('\\')
        && !s.contains("..")
}

fn m2_pom_path(m2_repo: &Path, group: &str, artifact: &str, version: &str) -> Option<PathBuf> {
    if !is_safe_coord_segment(group)
        || !is_safe_coord_segment(artifact)
        || !is_safe_coord_segment(version)
    {
        return None;
    }
    let mut path = m2_repo.to_path_buf();
    for seg in group.split('.') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        path.push(seg);
    }
    path.push(artifact);
    path.push(version);
    path.push(format!("{artifact}-{version}.pom"));
    Some(path)
}

pub(super) fn introspect_maven_pom(
    content: &str,
    path: &Path,
    resolver: &mut MavenResolver,
    version_specs: &mut Vec<DetectedVersionSpec>,
    meta: &mut ManifestMetadata,
) {
    let mut visited = BTreeSet::new();
    let pom = parse_maven_pom_with_resolver(content, None, resolver, &mut visited);

    if let Some(release) = pom.release {
        version_specs.push(DetectedVersionSpec {
            source: "pom.xml".to_string(),
            path: path.to_path_buf(),
            release,
            preview: pom.preview,
        });
    }

    meta.extra_source_dirs.extend(pom.extra_source_dirs);
    for dep in pom.dependencies {
        if !meta.dependencies.contains(&dep) {
            meta.dependencies.push(dep);
        }
    }
    meta.maven_group_id = pom.group_id;
    meta.maven_artifact_id = pom.artifact_id;
    meta.maven_properties = pom.properties;
    meta.maven_managed_versions = pom.managed_versions;
    meta.maven_release = pom.release;
    meta.maven_test_release = pom.test_release;
    meta.maven_preview = pom.preview;
}

pub(super) fn parse_maven_pom_with_resolver(
    content: &str,
    parent_seed: Option<&MavenParentSeed>,
    resolver: &mut MavenResolver,
    visited: &mut BTreeSet<(String, String, String)>,
) -> MavenPomMetadata {
    let Some(doc) = parse_xml(content) else {
        return MavenPomMetadata::default();
    };

    let root = doc.root_element();
    let parent_node = root.children().find(|n| is_tag(*n, "parent"));
    let parent_coords = parent_node.and_then(|p| {
        let g = direct_child_text(p, "groupId").filter(|v| !v.is_empty())?;
        let a = direct_child_text(p, "artifactId").filter(|v| !v.is_empty())?;
        let v = direct_child_text(p, "version").filter(|v| !v.is_empty())?;
        Some((g, a, v))
    });

    let resolved_parent = resolve_parent_pom(
        parent_coords.as_ref(),
        parent_seed,
        resolver,
        visited,
    );

    let mut props = resolved_parent.properties.clone();
    props.extend(parse_maven_properties_doc(&doc));

    // Evaluate `<profile><activation><jdk>...</jdk></activation>` blocks and merge their properties.
    let active_profiles = collect_active_jdk_profiles(&doc, resolver.active_jdk);
    for profile in &active_profiles {
        if let Some(props_el) = profile.children().find(|n| is_tag(*n, "properties")) {
            for child in props_el.children().filter(|n| n.is_element()) {
                let key = child.tag_name().name();
                if !key.is_empty() {
                    props.insert(key.to_string(), child_text(child));
                }
            }
        }
    }

    let group_id = props
        .get("project.groupId")
        .map(|s| expand_props(s, &props).trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("${"));
    let artifact_id = props
        .get("project.artifactId")
        .map(|s| expand_props(s, &props).trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("${"));

    let preview = doc.descendants().any(|n| {
        if has_any_ancestor(n, &["profiles"]) {
            return false;
        }
        (is_tag(n, "enablePreview") && child_text(n) == "true")
            || (n.is_text() && n.text().is_some_and(|t| t.contains("--enable-preview")))
    }) || active_profiles.iter().any(|p| {
        p.descendants().any(|n| {
            (is_tag(n, "enablePreview") && child_text(n) == "true")
                || (n.is_text() && n.text().is_some_and(|t| t.contains("--enable-preview")))
        })
    }) || resolved_parent.preview;

    let release_tags = [
        "maven.compiler.release",
        "maven.compiler.source",
        "java.version",
        "release",
    ];
    let test_release_tags = [
        "maven.compiler.testRelease",
        "maven.compiler.testSource",
        "testRelease",
    ];

    let release = find_release_in_active_profiles(&active_profiles, &release_tags, &props)
        .or_else(|| find_release_by_tags(&doc, &release_tags, &props))
        .or_else(|| find_release_in_props(&release_tags, &props))
        .or(resolved_parent.release);

    let test_release =
        find_release_in_active_profiles(&active_profiles, &test_release_tags, &props)
            .or_else(|| extract_test_release_from_active_profiles(&active_profiles, &props))
            .or_else(|| find_release_by_tags(&doc, &test_release_tags, &props))
            .or_else(|| extract_test_release_from_executions(&doc, false, &props))
            .or_else(|| find_release_in_props(&test_release_tags, &props))
            .or(resolved_parent.test_release)
            .or_else(|| extract_test_release_from_executions(&doc, true, &props));

    let mut extra_source_dirs = Vec::new();
    for (tag, scope) in [
        ("sourceDirectory", RootScope::Main),
        ("testSourceDirectory", RootScope::Test),
    ] {
        if let Some(node) = doc
            .descendants()
            .find(|n| is_tag(*n, tag) && !has_any_ancestor(*n, &["profiles"]))
        {
            let dir = expand_props(&child_text(node), &props);
            if !dir.is_empty() && !dir.contains("${") {
                extra_source_dirs.push((normalize_rel_path(&dir), scope));
            }
        }
    }

    // Parse `<dependencyManagement>` (both non-profile and active JDK profiles), resolving
    // `<scope>import</scope>` BOMs from `m2_repo` before direct `<dependencyManagement>` overrides.
    let mut bom_managed: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut own_managed: BTreeMap<(String, String), String> = BTreeMap::new();

    for dep_node in collect_managed_dependency_nodes(&doc, &active_profiles) {
        let group = dependency_child_prop(dep_node, "groupId", &props);
        let artifact = dependency_child_prop(dep_node, "artifactId", &props);
        let version = dependency_child_prop(dep_node, "version", &props);
        let scope_str = direct_child_text(dep_node, "scope").unwrap_or_default();

        if let (Some(g), Some(a), Some(v)) = (group, artifact, version) {
            if scope_str.trim() == "import" {
                if let Some(bom) = resolver.resolve_external_pom(&g, &a, &v, visited) {
                    for (k, bom_ver) in bom.managed_versions {
                        bom_managed.entry(k).or_insert(bom_ver);
                    }
                }
            } else {
                own_managed.entry((g, a)).or_insert(v);
            }
        }
    }

    let mut managed_versions = resolved_parent.managed_versions;
    managed_versions.extend(bom_managed);
    managed_versions.extend(own_managed);

    // Extract compile-time `<dependency>` blocks (Main: default/compile/provided; Test: test; skip runtime)
    let mut dependencies = Vec::new();
    for dep_node in collect_direct_dependency_nodes(&doc, &active_profiles) {
        let group = dependency_child_prop(dep_node, "groupId", &props);
        let artifact = dependency_child_prop(dep_node, "artifactId", &props);
        let explicit_version = dependency_child_prop(dep_node, "version", &props);
        let classifier = dependency_child_prop(dep_node, "classifier", &props);
        let scope_str = direct_child_text(dep_node, "scope").unwrap_or_default();

        if let (Some(g), Some(a)) = (group, artifact) {
            let version = explicit_version
                .or_else(|| {
                    managed_versions
                        .get(&(g.clone(), a.clone()))
                        .map(|v| expand_props(v, &props).trim().to_string())
                        .filter(|v| !v.is_empty())
                })
                .unwrap_or_else(|| "*".to_string());
            let scope = match scope_str.trim() {
                "" | "compile" | "provided" => Some(RootScope::Main),
                "test" => Some(RootScope::Test),
                // Ignore runtime/import/system deployment-only scopes
                _ => None,
            };
            if let Some(scope) = scope {
                let dep = ModuleDependency::Maven {
                    group: g,
                    artifact: a,
                    version,
                    classifier,
                    scope,
                };
                if !dependencies.contains(&dep) {
                    dependencies.push(dep);
                }
            }
        }
    }

    MavenPomMetadata {
        group_id,
        artifact_id,
        release,
        test_release,
        preview,
        extra_source_dirs,
        dependencies,
        properties: props,
        managed_versions,
    }
}

fn resolve_parent_pom(
    parent_coords: Option<&(String, String, String)>,
    parent_seed: Option<&MavenParentSeed>,
    resolver: &mut MavenResolver,
    visited: &mut BTreeSet<(String, String, String)>,
) -> ResolvedExternalPom {
    if let Some((pg, pa, pv)) = parent_coords {
        if let Some(seed) = parent_seed
            && seed.group_id.as_deref() == Some(pg.as_str())
            && seed.artifact_id.as_deref() == Some(pa.as_str())
        {
            return ResolvedExternalPom {
                release: seed.release,
                test_release: seed.test_release,
                preview: seed.preview,
                properties: seed.properties.clone(),
                managed_versions: seed.managed_versions.clone(),
            };
        }
        if let Some(ext) = resolver.resolve_external_pom(pg, pa, pv, visited) {
            return ext;
        }
    }
    if let Some(seed) = parent_seed
        && parent_coords.is_none()
    {
        return ResolvedExternalPom {
            release: seed.release,
            test_release: seed.test_release,
            preview: seed.preview,
            properties: seed.properties.clone(),
            managed_versions: seed.managed_versions.clone(),
        };
    }
    ResolvedExternalPom::default()
}

fn collect_active_jdk_profiles<'a, 'input>(
    doc: &'a Document<'input>,
    active_jdk: Option<Release>,
) -> Vec<Node<'a, 'input>> {
    let root = doc.root_element();
    let Some(profiles_node) = root.children().find(|n| is_tag(*n, "profiles")) else {
        return Vec::new();
    };
    profiles_node
        .children()
        .filter(|n| is_tag(*n, "profile") && is_profile_active_for_jdk(*n, active_jdk))
        .collect()
}

fn is_profile_active_for_jdk(profile_node: Node<'_, '_>, active_jdk: Option<Release>) -> bool {
    let Some(activation) = profile_node.children().find(|n| is_tag(*n, "activation")) else {
        return false;
    };
    let Some(jdk_node) = activation.children().find(|n| is_tag(*n, "jdk")) else {
        return false;
    };
    matches_jdk_activation(&child_text(jdk_node), active_jdk)
}

/// Evaluates Maven `<activation><jdk>...</jdk></activation>` expressions (`17`, `1.8`, `!1.8`,
/// `[17,)`, `[11,17)`, `(,1.8]`, `[17]`, or comma-separated range unions).
pub(super) fn matches_jdk_activation(spec: &str, active_jdk: Option<Release>) -> bool {
    let Some(jdk) = active_jdk else {
        return false;
    };
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(negated) = trimmed.strip_prefix('!') {
        return !matches_jdk_activation(negated, Some(jdk));
    }

    let jdk_major = jdk.number();
    if trimmed.contains('[') || trimmed.contains('(') {
        let mut matched_any_range = false;
        let mut cursor = trimmed;
        while let Some(open_idx) = cursor.find(['[', '(']) {
            let after_open = &cursor[open_idx..];
            let Some(close_idx) = after_open.find([']', ')']) else {
                break;
            };
            let range_str = &after_open[..=close_idx];
            if matches_single_jdk_range(range_str, jdk_major) {
                matched_any_range = true;
                break;
            }
            cursor = &after_open[close_idx + 1..];
        }
        return matched_any_range;
    }

    parse_jdk_major(trimmed).is_some_and(|spec_major| jdk_major == spec_major)
}

fn matches_single_jdk_range(range: &str, jdk_major: u16) -> bool {
    let mut chars = range.chars();
    let Some(open) = chars.next() else {
        return false;
    };
    let Some(close) = chars.next_back() else {
        return false;
    };
    let inclusive_lo = match open {
        '[' => true,
        '(' => false,
        _ => return false,
    };
    let inclusive_hi = match close {
        ']' => true,
        ')' => false,
        _ => return false,
    };
    let inner = chars.as_str();
    if let Some((lo_raw, hi_raw)) = inner.split_once(',') {
        let lo_ok = if lo_raw.trim().is_empty() {
            true
        } else if let Some(lo) = parse_jdk_major(lo_raw) {
            if inclusive_lo {
                jdk_major >= lo
            } else {
                jdk_major > lo
            }
        } else {
            return false;
        };
        let hi_ok = if hi_raw.trim().is_empty() {
            true
        } else if let Some(hi) = parse_jdk_major(hi_raw) {
            if inclusive_hi {
                jdk_major <= hi
            } else {
                jdk_major < hi
            }
        } else {
            return false;
        };
        lo_ok && hi_ok
    } else if inclusive_lo && inclusive_hi {
        parse_jdk_major(inner).is_some_and(|exact| jdk_major == exact)
    } else {
        false
    }
}

fn parse_jdk_major(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("1.") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse::<u16>().ok();
    }
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u16>().ok()
}

fn collect_managed_dependency_nodes<'a, 'input>(
    doc: &'a Document<'input>,
    active_profiles: &[Node<'a, 'input>],
) -> Vec<Node<'a, 'input>> {
    let mut nodes: Vec<Node<'a, 'input>> = doc
        .descendants()
        .filter(|n| {
            is_tag(*n, "dependency")
                && has_any_ancestor(*n, &["dependencyManagement"])
                && !has_any_ancestor(
                    *n,
                    &[
                        "profiles",
                        "build",
                        "reporting",
                        "plugins",
                        "pluginManagement",
                        "exclusions",
                    ],
                )
        })
        .collect();

    for profile in active_profiles {
        for n in profile.descendants().filter(|n| {
            is_tag(*n, "dependency")
                && has_any_ancestor(*n, &["dependencyManagement"])
                && !has_any_ancestor(
                    *n,
                    &[
                        "build",
                        "reporting",
                        "plugins",
                        "pluginManagement",
                        "exclusions",
                    ],
                )
        }) {
            nodes.push(n);
        }
    }
    nodes
}

fn collect_direct_dependency_nodes<'a, 'input>(
    doc: &'a Document<'input>,
    active_profiles: &[Node<'a, 'input>],
) -> Vec<Node<'a, 'input>> {
    let mut nodes: Vec<Node<'a, 'input>> = doc
        .descendants()
        .filter(|n| {
            is_tag(*n, "dependency")
                && !has_any_ancestor(
                    *n,
                    &[
                        "profiles",
                        "build",
                        "reporting",
                        "plugins",
                        "pluginManagement",
                        "dependencyManagement",
                        "exclusions",
                    ],
                )
        })
        .collect();

    for profile in active_profiles {
        for n in profile.descendants().filter(|n| {
            is_tag(*n, "dependency")
                && !has_any_ancestor(
                    *n,
                    &[
                        "build",
                        "reporting",
                        "plugins",
                        "pluginManagement",
                        "dependencyManagement",
                        "exclusions",
                    ],
                )
        }) {
            nodes.push(n);
        }
    }
    nodes
}

fn dependency_child_prop(
    dep_node: Node<'_, '_>,
    tag: &str,
    props: &BTreeMap<String, String>,
) -> Option<String> {
    direct_child_text(dep_node, tag)
        .map(|s| expand_props(&s, props).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn find_release_in_active_profiles(
    active_profiles: &[Node<'_, '_>],
    tags: &[&str],
    props: &BTreeMap<String, String>,
) -> Option<Release> {
    for &tag in tags {
        for profile in active_profiles {
            for node in profile.descendants().filter(|n| is_tag(*n, tag)) {
                let raw_val = child_text(node);
                let val = expand_props(&raw_val, props);
                if let Some(rel) = parse_version_string(&val) {
                    return Some(rel);
                }
            }
        }
    }
    None
}

fn find_release_in_props(tags: &[&str], props: &BTreeMap<String, String>) -> Option<Release> {
    for &tag in tags {
        if let Some(raw_val) = props.get(tag) {
            let val = expand_props(raw_val, props);
            if let Some(rel) = parse_version_string(&val) {
                return Some(rel);
            }
        }
    }
    None
}

fn find_release_by_tags(
    doc: &Document<'_>,
    tags: &[&str],
    props: &BTreeMap<String, String>,
) -> Option<Release> {
    for &tag in tags {
        for node in doc
            .descendants()
            .filter(|n| is_tag(*n, tag) && !has_any_ancestor(*n, &["profiles"]))
        {
            let raw_val = child_text(node);
            let val = expand_props(&raw_val, props);
            if let Some(rel) = parse_version_string(&val) {
                return Some(rel);
            }
        }
    }
    None
}

fn execution_mentions_test_compile(exec: Node<'_, '_>) -> bool {
    exec.descendants().any(|n| {
        (n.is_text()
            && n.text().is_some_and(|t| {
                let lower = t.to_ascii_lowercase();
                lower.contains("testcompile") || lower.contains("test-compile")
            }))
            || (n.is_element()
                && n.attributes().any(|a| {
                    let lower = a.value().to_ascii_lowercase();
                    lower.contains("testcompile") || lower.contains("test-compile")
                }))
    })
}

fn extract_test_release_from_exec(
    exec: Node<'_, '_>,
    props: &BTreeMap<String, String>,
) -> Option<Release> {
    if !execution_mentions_test_compile(exec) {
        return None;
    }
    for tag in ["testRelease", "release"] {
        if let Some(node) = exec.descendants().find(|n| is_tag(*n, tag)) {
            let raw_val = child_text(node);
            let val = expand_props(&raw_val, props);
            if let Some(rel) = parse_version_string(&val) {
                return Some(rel);
            }
        }
    }
    None
}

fn extract_test_release_from_active_profiles(
    active_profiles: &[Node<'_, '_>],
    props: &BTreeMap<String, String>,
) -> Option<Release> {
    active_profiles
        .iter()
        .flat_map(|profile| profile.descendants().filter(|n| is_tag(*n, "execution")))
        .filter_map(|exec| extract_test_release_from_exec(exec, props))
        .max()
}

fn extract_test_release_from_executions(
    doc: &Document<'_>,
    in_profiles: bool,
    props: &BTreeMap<String, String>,
) -> Option<Release> {
    doc.descendants()
        .filter(|n| is_tag(*n, "execution") && has_any_ancestor(*n, &["profiles"]) == in_profiles)
        .filter_map(|exec| extract_test_release_from_exec(exec, props))
        .max()
}

#[cfg(test)]
pub(super) fn parse_maven_pom_metadata(
    content: &str,
    inherited_props: &BTreeMap<String, String>,
    inherited_managed: &BTreeMap<(String, String), String>,
) -> MavenPomMetadata {
    let seed = MavenParentSeed {
        properties: inherited_props.clone(),
        managed_versions: inherited_managed.clone(),
        ..MavenParentSeed::default()
    };
    let mut resolver = MavenResolver::new(None, None);
    let mut visited = BTreeSet::new();
    parse_maven_pom_with_resolver(content, Some(&seed), &mut resolver, &mut visited)
}

#[cfg(test)]
pub(super) fn parse_maven_properties(content: &str) -> BTreeMap<String, String> {
    let Some(doc) = parse_xml(content) else {
        return BTreeMap::new();
    };
    parse_maven_properties_doc(&doc)
}

fn parse_maven_properties_doc(doc: &Document<'_>) -> BTreeMap<String, String> {
    let mut props = BTreeMap::new();
    let root = doc.root_element();
    let parent_node = root.children().find(|n| is_tag(*n, "parent"));

    let parent_group = parent_node
        .and_then(|p| direct_child_text(p, "groupId"))
        .filter(|v| !v.is_empty());
    let parent_artifact = parent_node
        .and_then(|p| direct_child_text(p, "artifactId"))
        .filter(|v| !v.is_empty());
    let parent_version = parent_node
        .and_then(|p| direct_child_text(p, "version"))
        .filter(|v| !v.is_empty());

    let proj_group = direct_child_text(root, "groupId")
        .filter(|v| !v.is_empty())
        .or_else(|| parent_group.clone());
    let proj_artifact = direct_child_text(root, "artifactId").filter(|v| !v.is_empty());
    let proj_ver = direct_child_text(root, "version")
        .filter(|v| !v.is_empty())
        .or_else(|| parent_version.clone());

    if let Some(g) = proj_group {
        props.insert("project.groupId".to_string(), g);
    }
    if let Some(a) = proj_artifact {
        props.insert("project.artifactId".to_string(), a);
    }
    if let Some(v) = proj_ver {
        props.insert("project.version".to_string(), v);
    }

    if let Some(g) = parent_group {
        props.insert("project.parent.groupId".to_string(), g);
    }
    if let Some(a) = parent_artifact {
        props.insert("project.parent.artifactId".to_string(), a);
    }
    if let Some(v) = parent_version {
        props.insert("project.parent.version".to_string(), v);
    }

    let props_node = root
        .children()
        .find(|n| is_tag(*n, "properties"))
        .or_else(|| {
            doc.descendants()
                .find(|n| is_tag(*n, "properties") && !has_any_ancestor(*n, &["profiles"]))
        });

    if let Some(props_el) = props_node {
        for child in props_el.children().filter(|n| n.is_element()) {
            let key = child.tag_name().name();
            if !key.is_empty() {
                props.insert(key.to_string(), child_text(child));
            }
        }
    }

    props
}
