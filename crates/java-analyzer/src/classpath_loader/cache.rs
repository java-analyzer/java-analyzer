//! Local dependency cache resolution (`~/.m2`, `~/.gradle`, Coursier, `~/.ivy2`),
//! transitive `.pom` closure traversal, and `classpath_command` execution.
//!
//! See `docs/specs/0015-dependency-resolution-and-file-watching.md` (Phase 1).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    env, fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use roxmltree::Node;

use crate::workspace_config::xml::{
    child_text, direct_child_text, expand_props, is_tag, parse_xml,
};

pub(crate) const DEFAULT_MAX_DEPTH: usize = 16;
pub(crate) const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_COURSIER_PREFIX_DEPTH: usize = 6;
const MAX_PARENT_DEPTH: usize = 16;

/// Local filesystem roots for Maven, Gradle, Coursier, and Ivy dependency caches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DependencyCacheRoots {
    pub m2_repo: Option<PathBuf>,
    pub gradle_cache: Option<PathBuf>,
    pub coursier_cache: Option<PathBuf>,
    pub ivy_cache: Option<PathBuf>,
}

impl DependencyCacheRoots {
    /// Discovers local cache roots from standard environment variables and OS defaults.
    #[must_use]
    pub(crate) fn from_env() -> Self {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .or_else(|| env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
            .map(PathBuf::from);

        let m2_repo = env::var_os("M2_REPO")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".m2").join("repository")));

        let gradle_cache = env::var_os("GRADLE_USER_HOME")
            .filter(|v| !v.is_empty())
            .map(|g| PathBuf::from(g).join("caches/modules-2/files-2.1"))
            .or_else(|| {
                home.as_ref()
                    .map(|h| h.join(".gradle/caches/modules-2/files-2.1"))
            });

        let coursier_cache = env::var_os("COURSIER_CACHE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| default_coursier_cache(home.as_deref()));

        let ivy_cache = home.map(|h| h.join(".ivy2").join("cache"));

        Self {
            m2_repo,
            gradle_cache,
            coursier_cache,
            ivy_cache,
        }
    }
}

fn default_coursier_cache(home: Option<&Path>) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        home.map(|h| h.join("Library/Caches/Coursier/v1"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("coursier/v1"));
        }
        home.map(|h| h.join(".cache/coursier/v1"))
    }
    #[cfg(windows)]
    {
        let _ = home;
        env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|local| PathBuf::from(local).join("Coursier/Cache/v1"))
    }
}

/// Maven/Ivy artifact coordinate for local cache lookup and transitive closure traversal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct MavenCoord {
    pub group: String,
    pub artifact: String,
    pub version: String,
    pub classifier: Option<String>,
}

/// Resolved local `.jar` and optional `.pom` metadata from a dependency cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedArtifact {
    pub jar_path: PathBuf,
    pub pom_path: Option<PathBuf>,
    pub label: String,
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '$'])
        && !s.contains("..")
}

fn is_valid_group(group: &str) -> bool {
    !group.is_empty() && group.split('.').all(is_safe_segment)
}

fn group_rel_path(group: &str) -> Option<PathBuf> {
    if !is_valid_group(group) {
        return None;
    }
    let mut path = PathBuf::new();
    for seg in group.split('.') {
        path.push(seg);
    }
    Some(path)
}

fn jar_file_name(artifact: &str, version: &str, classifier: Option<&str>) -> String {
    match classifier.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cls) => format!("{artifact}-{version}-{cls}.jar"),
        None => format!("{artifact}-{version}.jar"),
    }
}

fn format_coord_label(group: &str, artifact: &str, version: &str, classifier: Option<&str>) -> String {
    match classifier.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cls) => format!("{group}:{artifact}:{version}:{cls}"),
        None => format!("{group}:{artifact}:{version}"),
    }
}

fn is_versionless(version: &str) -> bool {
    let trimmed = version.trim();
    trimmed.is_empty() || trimmed == "*"
}

/// Compares two Maven/Gradle version strings numerically by `.`-separated segments,
/// treating release versions (`1.2.3`) as newer than qualified pre-releases (`1.2.3-alpha`).
fn compare_versions(a: &str, b: &str) -> Ordering {
    let (a_core, a_qual) = a.split_once('-').map_or((a, None), |(c, q)| (c, Some(q)));
    let (b_core, b_qual) = b.split_once('-').map_or((b, None), |(c, q)| (c, Some(q)));

    let a_parts: Vec<&str> = a_core.split('.').collect();
    let b_parts: Vec<&str> = b_core.split('.').collect();
    let max_len = a_parts.len().max(b_parts.len());

    for idx in 0..max_len {
        let pa = a_parts.get(idx).copied().unwrap_or("0");
        let pb = b_parts.get(idx).copied().unwrap_or("0");
        let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
            (Ok(na), Ok(nb)) => na.cmp(&nb),
            _ => pa.cmp(pb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }

    match (a_qual, b_qual) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(qa), Some(qb)) => qa.cmp(qb),
    }
}

fn sorted_child_dirs_desc_by_version(artifact_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(artifact_dir) else {
        return Vec::new();
    };
    let mut versions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && is_safe_segment(name)
        {
            versions.push((name.to_string(), path));
        }
    }
    versions.sort_by(|(va, _), (vb, _)| compare_versions(vb, va));
    versions
}

fn sorted_child_dirs(dir: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.insert(path);
        }
    }
    out
}

fn resolve_in_maven_layout(
    repo_root: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) -> Option<ResolvedArtifact> {
    let group_rel = group_rel_path(group)?;
    let artifact_dir = repo_root.join(group_rel).join(artifact);
    if !artifact_dir.is_dir() {
        return None;
    }

    if is_versionless(version) {
        for (ver, ver_dir) in sorted_child_dirs_desc_by_version(&artifact_dir) {
            let jar_path = ver_dir.join(jar_file_name(artifact, &ver, classifier));
            if jar_path.is_file() {
                let pom_candidate = ver_dir.join(format!("{artifact}-{ver}.pom"));
                return Some(ResolvedArtifact {
                    jar_path,
                    pom_path: pom_candidate.is_file().then_some(pom_candidate),
                    label: format_coord_label(group, artifact, &ver, classifier),
                });
            }
        }
        return None;
    }

    if !is_safe_segment(version) {
        return None;
    }
    let ver_dir = artifact_dir.join(version);
    let jar_path = ver_dir.join(jar_file_name(artifact, version, classifier));
    if !jar_path.is_file() {
        return None;
    }
    let pom_candidate = ver_dir.join(format!("{artifact}-{version}.pom"));
    Some(ResolvedArtifact {
        jar_path,
        pom_path: pom_candidate.is_file().then_some(pom_candidate),
        label: format_coord_label(group, artifact, version, classifier),
    })
}

fn resolve_in_gradle_layout(
    gradle_root: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) -> Option<ResolvedArtifact> {
    if !is_valid_group(group) {
        return None;
    }
    let artifact_dir = gradle_root.join(group).join(artifact);
    if !artifact_dir.is_dir() {
        return None;
    }

    let find_in_version_dir = |ver: &str, ver_dir: &Path| -> Option<ResolvedArtifact> {
        let jar_name = jar_file_name(artifact, ver, classifier);
        let pom_name = format!("{artifact}-{ver}.pom");
        let mut jar_path = None;
        let mut pom_path = None;

        for hash_dir in sorted_child_dirs(ver_dir) {
            if jar_path.is_none() {
                let candidate = hash_dir.join(&jar_name);
                if candidate.is_file() {
                    jar_path = Some(candidate);
                }
            }
            if pom_path.is_none() {
                let candidate = hash_dir.join(&pom_name);
                if candidate.is_file() {
                    pom_path = Some(candidate);
                }
            }
            if jar_path.is_some() && pom_path.is_some() {
                break;
            }
        }

        jar_path.map(|jar_path| ResolvedArtifact {
            jar_path,
            pom_path,
            label: format_coord_label(group, artifact, ver, classifier),
        })
    };

    if is_versionless(version) {
        for (ver, ver_dir) in sorted_child_dirs_desc_by_version(&artifact_dir) {
            if let Some(found) = find_in_version_dir(&ver, &ver_dir) {
                return Some(found);
            }
        }
        return None;
    }

    if !is_safe_segment(version) {
        return None;
    }
    let ver_dir = artifact_dir.join(version);
    ver_dir
        .is_dir()
        .then(|| find_in_version_dir(version, &ver_dir))
        .flatten()
}

fn resolve_in_coursier_layout(
    coursier_root: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) -> Option<ResolvedArtifact> {
    let group_rel = group_rel_path(group)?;
    for scheme in ["https", "http"] {
        let scheme_dir = coursier_root.join(scheme);
        if !scheme_dir.is_dir() {
            continue;
        }
        if let Some(found) = search_coursier_repo_roots(
            &scheme_dir,
            &group_rel,
            group,
            artifact,
            version,
            classifier,
            0,
        ) {
            return Some(found);
        }
    }
    None
}

fn search_coursier_repo_roots(
    dir: &Path,
    group_rel: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
    depth: usize,
) -> Option<ResolvedArtifact> {
    if depth > MAX_COURSIER_PREFIX_DEPTH {
        return None;
    }
    if depth > 0
        && dir.join(group_rel).join(artifact).is_dir()
        && let Some(found) = resolve_in_maven_layout(dir, group, artifact, version, classifier)
    {
        return Some(found);
    }
    if depth == MAX_COURSIER_PREFIX_DEPTH {
        return None;
    }
    for child in sorted_child_dirs(dir) {
        if let Some(found) = search_coursier_repo_roots(
            &child,
            group_rel,
            group,
            artifact,
            version,
            classifier,
            depth + 1,
        ) {
            return Some(found);
        }
    }
    None
}

fn resolve_in_ivy_layout(
    ivy_root: &Path,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) -> Option<ResolvedArtifact> {
    if !is_valid_group(group) {
        return None;
    }
    let jars_dir = ivy_root.join(group).join(artifact).join("jars");
    if !jars_dir.is_dir() {
        return None;
    }

    if is_versionless(version) {
        let prefix = format!("{artifact}-");
        let suffix = match classifier.map(str::trim).filter(|c| !c.is_empty()) {
            Some(cls) => format!("-{cls}.jar"),
            None => ".jar".to_string(),
        };
        let Ok(entries) = fs::read_dir(&jars_dir) else {
            return None;
        };
        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(rest) = name.strip_prefix(&prefix)
                && let Some(ver) = rest.strip_suffix(&suffix)
                && is_safe_segment(ver)
            {
                candidates.push((ver.to_string(), path));
            }
        }
        candidates.sort_by(|(va, _), (vb, _)| compare_versions(vb, va));
        return candidates
            .into_iter()
            .next()
            .map(|(ver, jar_path)| ResolvedArtifact {
                jar_path,
                pom_path: None,
                label: format_coord_label(group, artifact, &ver, classifier),
            });
    }

    if !is_safe_segment(version) {
        return None;
    }
    let jar_path = jars_dir.join(jar_file_name(artifact, version, classifier));
    jar_path.is_file().then(|| ResolvedArtifact {
        jar_path,
        pom_path: None,
        label: format_coord_label(group, artifact, version, classifier),
    })
}

/// Resolves a single Maven/Ivy artifact coordinate from local caches without network calls.
#[must_use]
pub(crate) fn resolve_maven_artifact(
    roots: &DependencyCacheRoots,
    group: &str,
    artifact: &str,
    version: &str,
    classifier: Option<&str>,
) -> Option<ResolvedArtifact> {
    if !is_valid_group(group) || !is_safe_segment(artifact) {
        return None;
    }
    if let Some(cls) = classifier.map(str::trim).filter(|c| !c.is_empty())
        && !is_safe_segment(cls)
    {
        return None;
    }

    if let Some(m2) = roots.m2_repo.as_deref()
        && let Some(found) = resolve_in_maven_layout(m2, group, artifact, version, classifier)
    {
        return Some(found);
    }
    if let Some(gradle) = roots.gradle_cache.as_deref()
        && let Some(found) = resolve_in_gradle_layout(gradle, group, artifact, version, classifier)
    {
        return Some(found);
    }
    if let Some(coursier) = roots.coursier_cache.as_deref()
        && let Some(found) =
            resolve_in_coursier_layout(coursier, group, artifact, version, classifier)
    {
        return Some(found);
    }
    if let Some(ivy) = roots.ivy_cache.as_deref()
        && let Some(found) = resolve_in_ivy_layout(ivy, group, artifact, version, classifier)
    {
        return Some(found);
    }
    None
}

fn resolve_pom_file(
    roots: &DependencyCacheRoots,
    group: &str,
    artifact: &str,
    version: &str,
) -> Option<PathBuf> {
    if !is_valid_group(group) || !is_safe_segment(artifact) || !is_safe_segment(version) {
        return None;
    }
    let pom_name = format!("{artifact}-{version}.pom");
    if let Some(m2) = roots.m2_repo.as_deref()
        && let Some(group_rel) = group_rel_path(group)
    {
        let candidate = m2.join(group_rel).join(artifact).join(version).join(&pom_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(gradle) = roots.gradle_cache.as_deref() {
        let ver_dir = gradle.join(group).join(artifact).join(version);
        for hash_dir in sorted_child_dirs(&ver_dir) {
            let candidate = hash_dir.join(&pom_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(coursier) = roots.coursier_cache.as_deref()
        && let Some(group_rel) = group_rel_path(group)
    {
        for scheme in ["https", "http"] {
            let scheme_dir = coursier.join(scheme);
            if scheme_dir.is_dir()
                && let Some(found) =
                    search_coursier_pom(&scheme_dir, &group_rel, artifact, version, &pom_name, 0)
            {
                return Some(found);
            }
        }
    }
    None
}

fn search_coursier_pom(
    dir: &Path,
    group_rel: &Path,
    artifact: &str,
    version: &str,
    pom_name: &str,
    depth: usize,
) -> Option<PathBuf> {
    if depth > MAX_COURSIER_PREFIX_DEPTH {
        return None;
    }
    if depth > 0 {
        let candidate = dir
            .join(group_rel)
            .join(artifact)
            .join(version)
            .join(pom_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if depth == MAX_COURSIER_PREFIX_DEPTH {
        return None;
    }
    for child in sorted_child_dirs(dir) {
        if let Some(found) =
            search_coursier_pom(&child, group_rel, artifact, version, pom_name, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

#[derive(Clone, Default)]
struct ParsedPom {
    properties: BTreeMap<String, String>,
    managed_versions: BTreeMap<(String, String), String>,
    dependencies: Vec<PomDependency>,
}

#[derive(Clone)]
struct PomDependency {
    coord: MavenCoord,
    exclusions: BTreeSet<(String, String)>,
}

fn load_and_parse_pom(
    roots: &DependencyCacheRoots,
    pom_path: &Path,
    visited_poms: &mut BTreeSet<PathBuf>,
) -> ParsedPom {
    if visited_poms.len() >= MAX_PARENT_DEPTH || !visited_poms.insert(pom_path.to_path_buf()) {
        return ParsedPom::default();
    }
    let content = match fs::read_to_string(pom_path) {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(path = %pom_path.display(), error = %err, "failed to read cached POM");
            visited_poms.remove(pom_path);
            return ParsedPom::default();
        }
    };
    let parsed = parse_pom_content(roots, &content, visited_poms);
    visited_poms.remove(pom_path);
    parsed
}

fn parse_pom_content(
    roots: &DependencyCacheRoots,
    content: &str,
    visited_poms: &mut BTreeSet<PathBuf>,
) -> ParsedPom {
    let Some(doc) = parse_xml(content) else {
        return ParsedPom::default();
    };
    let project = doc.root_element();
    if !is_tag(project, "project") {
        return ParsedPom::default();
    }

    let mut properties = BTreeMap::new();
    let mut managed_versions = BTreeMap::new();

    let parent_node = project.children().find(|c| is_tag(*c, "parent"));
    let parent_group = parent_node.and_then(|p| direct_child_text(p, "groupId"));
    let parent_artifact = parent_node.and_then(|p| direct_child_text(p, "artifactId"));
    let parent_version = parent_node.and_then(|p| direct_child_text(p, "version"));

    if let (Some(pg), Some(pa), Some(pv)) = (&parent_group, &parent_artifact, &parent_version)
        && let Some(parent_pom) = resolve_pom_file(roots, pg, pa, pv)
    {
        let parent = load_and_parse_pom(roots, &parent_pom, visited_poms);
        properties.extend(parent.properties);
        managed_versions.extend(parent.managed_versions);
    }

    let group_id = direct_child_text(project, "groupId").or_else(|| parent_group.clone());
    let artifact_id = direct_child_text(project, "artifactId");
    let version = direct_child_text(project, "version").or_else(|| parent_version.clone());

    if let Some(props_node) = project.children().find(|c| is_tag(*c, "properties")) {
        for prop in props_node.children().filter(|c| c.is_element()) {
            let key = prop.tag_name().name().to_string();
            let val = child_text(prop);
            properties.insert(key, val);
        }
    }

    if let Some(g) = &group_id {
        properties.insert("project.groupId".to_string(), g.clone());
        properties.insert("pom.groupId".to_string(), g.clone());
    }
    if let Some(a) = &artifact_id {
        properties.insert("project.artifactId".to_string(), a.clone());
        properties.insert("pom.artifactId".to_string(), a.clone());
    }
    if let Some(v) = &version {
        properties.insert("project.version".to_string(), v.clone());
        properties.insert("pom.version".to_string(), v.clone());
    }
    if let Some(pg) = &parent_group {
        properties.insert("project.parent.groupId".to_string(), pg.clone());
    }
    if let Some(pv) = &parent_version {
        properties.insert("project.parent.version".to_string(), pv.clone());
    }

    if let Some(dep_mgmt) = project
        .children()
        .find(|c| is_tag(*c, "dependencyManagement"))
        && let Some(deps) = dep_mgmt.children().find(|c| is_tag(*c, "dependencies"))
    {
        for dep in deps.children().filter(|c| is_tag(*c, "dependency")) {
            let Some(g) = direct_child_text(dep, "groupId").map(|s| expand_props(&s, &properties))
            else {
                continue;
            };
            let Some(a) =
                direct_child_text(dep, "artifactId").map(|s| expand_props(&s, &properties))
            else {
                continue;
            };
            let Some(v) = direct_child_text(dep, "version").map(|s| expand_props(&s, &properties))
            else {
                continue;
            };
            let scope = direct_child_text(dep, "scope")
                .map(|s| expand_props(&s, &properties))
                .unwrap_or_default();
            let dep_type = direct_child_text(dep, "type")
                .map(|s| expand_props(&s, &properties))
                .unwrap_or_default();

            if scope.eq_ignore_ascii_case("import")
                && dep_type.eq_ignore_ascii_case("pom")
                && let Some(bom_pom) = resolve_pom_file(roots, &g, &a, &v)
            {
                let bom = load_and_parse_pom(roots, &bom_pom, visited_poms);
                for (k, mv) in bom.managed_versions {
                    managed_versions.entry(k).or_insert(mv);
                }
            } else {
                managed_versions.insert((g, a), v);
            }
        }
    }

    let mut dependencies = Vec::new();
    if let Some(deps_node) = project.children().find(|c| is_tag(*c, "dependencies")) {
        for dep in deps_node.children().filter(|c| is_tag(*c, "dependency")) {
            if let Some(parsed_dep) = parse_pom_dep_node(dep, &properties, &managed_versions) {
                dependencies.push(parsed_dep);
            }
        }
    }

    ParsedPom {
        properties,
        managed_versions,
        dependencies,
    }
}

fn parse_pom_dep_node(
    dep: Node<'_, '_>,
    properties: &BTreeMap<String, String>,
    managed_versions: &BTreeMap<(String, String), String>,
) -> Option<PomDependency> {
    let optional = direct_child_text(dep, "optional")
        .map(|s| expand_props(&s, properties))
        .is_some_and(|s| s.eq_ignore_ascii_case("true"));
    if optional {
        return None;
    }

    let scope = direct_child_text(dep, "scope")
        .map(|s| expand_props(&s, properties))
        .unwrap_or_default();
    let scope_lower = scope.trim().to_ascii_lowercase();
    if matches!(
        scope_lower.as_str(),
        "test" | "provided" | "system" | "import"
    ) {
        return None;
    }

    let group = direct_child_text(dep, "groupId")
        .map(|s| expand_props(&s, properties))
        .filter(|s| !s.is_empty())?;
    let artifact = direct_child_text(dep, "artifactId")
        .map(|s| expand_props(&s, properties))
        .filter(|s| !s.is_empty())?;
    let version = direct_child_text(dep, "version")
        .map(|s| expand_props(&s, properties))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            managed_versions
                .get(&(group.clone(), artifact.clone()))
                .cloned()
        })
        .unwrap_or_else(|| "*".to_string());
    let classifier = direct_child_text(dep, "classifier")
        .map(|s| expand_props(&s, properties))
        .filter(|s| !s.is_empty());

    let mut exclusions = BTreeSet::new();
    if let Some(excls_node) = dep.children().find(|c| is_tag(*c, "exclusions")) {
        for excl in excls_node.children().filter(|c| is_tag(*c, "exclusion")) {
            let eg = direct_child_text(excl, "groupId")
                .map(|s| expand_props(&s, properties))
                .unwrap_or_default();
            let ea = direct_child_text(excl, "artifactId")
                .map(|s| expand_props(&s, properties))
                .unwrap_or_default();
            if !eg.is_empty() && !ea.is_empty() {
                exclusions.insert((eg, ea));
            }
        }
    }

    Some(PomDependency {
        coord: MavenCoord {
            group,
            artifact,
            version,
            classifier,
        },
        exclusions,
    })
}

fn is_excluded(group: &str, artifact: &str, exclusions: &BTreeSet<(String, String)>) -> bool {
    exclusions.iter().any(|(eg, ea)| {
        (eg == "*" || eg == group) && (ea == "*" || ea == artifact)
    })
}

type ExclusionSet = BTreeSet<(String, String)>;

struct ClosureQueueItem {
    coord: MavenCoord,
    depth: usize,
    exclusions: ExclusionSet,
}

/// Resolves initial Maven coordinates and their transitive compile/runtime `.pom` closure
/// from local caches using deterministic BFS with cycle and depth guards.
#[must_use]
pub(crate) fn resolve_maven_closure(
    roots: &DependencyCacheRoots,
    initial: &[MavenCoord],
    max_depth: usize,
) -> Vec<ResolvedArtifact> {
    let mut queue: VecDeque<ClosureQueueItem> = VecDeque::new();
    for coord in initial {
        queue.push_back(ClosureQueueItem {
            coord: coord.clone(),
            depth: 0,
            exclusions: ExclusionSet::new(),
        });
    }

    let mut visited_coords: BTreeSet<(String, String, String, Option<String>)> = BTreeSet::new();
    let mut seen_jars: BTreeSet<PathBuf> = BTreeSet::new();
    let mut out = Vec::new();

    while let Some(ClosureQueueItem {
        coord,
        depth,
        exclusions,
    }) = queue.pop_front()
    {
        if depth > 0 && is_excluded(&coord.group, &coord.artifact, &exclusions) {
            continue;
        }
        let key = (
            coord.group.clone(),
            coord.artifact.clone(),
            coord.version.clone(),
            coord.classifier.clone(),
        );
        if !visited_coords.insert(key) {
            continue;
        }

        let Some(resolved) = resolve_maven_artifact(
            roots,
            &coord.group,
            &coord.artifact,
            &coord.version,
            coord.classifier.as_deref(),
        ) else {
            continue;
        };

        if seen_jars.insert(resolved.jar_path.clone()) {
            out.push(resolved.clone());
        }

        if depth >= max_depth {
            continue;
        }
        let Some(pom_path) = resolved.pom_path.as_deref() else {
            continue;
        };

        let mut visited_poms = BTreeSet::new();
        let parsed = load_and_parse_pom(roots, pom_path, &mut visited_poms);
        for dep in parsed.dependencies {
            if is_excluded(&dep.coord.group, &dep.coord.artifact, &exclusions) {
                continue;
            }
            let mut child_exclusions = exclusions.clone();
            child_exclusions.extend(dep.exclusions);
            queue.push_back(ClosureQueueItem {
                coord: dep.coord,
                depth: depth + 1,
                exclusions: child_exclusions,
            });
        }
    }

    out
}

/// Executes an explicit `classpath_command` in `workspace_dir` with a bounded timeout,
/// splitting stdout on the platform path separator (`:` / `;`) and newlines.
#[must_use]
pub(crate) fn run_classpath_command(
    workspace_dir: &Path,
    command: &[String],
    timeout: Duration,
) -> Vec<PathBuf> {
    let Some((program, args)) = command.split_first() else {
        return Vec::new();
    };

    let mut child = match Command::new(program)
        .args(args)
        .current_dir(workspace_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                program = %program,
                error = %err,
                "failed to spawn classpath_command"
            );
            return Vec::new();
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let deadline = Instant::now() + timeout;

    let mut timed_out = false;
    let mut exit_status = None;
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();

    thread::scope(|scope| {
        let stdout_handle = scope.spawn(|| {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_handle = scope.spawn(|| {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(err) => {
                    tracing::warn!(
                        program = %program,
                        error = %err,
                        "failed while waiting for classpath_command"
                    );
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }

        if let Ok(bytes) = stdout_handle.join() {
            stdout_bytes = bytes;
        }
        if let Ok(bytes) = stderr_handle.join() {
            stderr_bytes = bytes;
        }
    });

    if timed_out {
        tracing::warn!(
            program = %program,
            timeout_ms = timeout.as_millis(),
            "classpath_command timed out"
        );
        return Vec::new();
    }

    let Some(status) = exit_status else {
        return Vec::new();
    };
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        tracing::warn!(
            program = %program,
            status = ?status.code(),
            stderr = %stderr_text.trim(),
            "classpath_command exited with non-zero status"
        );
        return Vec::new();
    }

    let stdout_text = String::from_utf8_lossy(&stdout_bytes);
    parse_classpath_command_output(workspace_dir, &stdout_text)
}

fn parse_classpath_command_output(workspace_dir: &Path, stdout: &str) -> Vec<PathBuf> {
    const PATH_SEP: char = if cfg!(windows) { ';' } else { ':' };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    for raw in stdout.split(['\n', '\r', PATH_SEP]) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = Path::new(trimmed);
        let resolved = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            workspace_dir.join(candidate)
        };
        if seen.insert(resolved.clone()) {
            out.push(resolved);
        }
    }

    out
}
