use std::{
    fs,
    path::{Path, PathBuf},
};

use ide::Release;

use super::DetectedVersionSpec;

pub(super) fn detect_version_specs(workspace_dir: &Path) -> Vec<DetectedVersionSpec> {
    let mut specs = Vec::new();

    // 1. .java-version
    let java_version_path = workspace_dir.join(".java-version");
    if let Ok(content) = fs::read_to_string(&java_version_path)
        && let Some(release) = parse_version_string(&content)
    {
        specs.push(DetectedVersionSpec {
            source: ".java-version".to_string(),
            path: java_version_path,
            release,
            preview: false,
        });
    }

    // 2. .sdkmanrc
    let sdkman_path = workspace_dir.join(".sdkmanrc");
    if let Ok(content) = fs::read_to_string(&sdkman_path) {
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once('=')
                && k.trim() == "java"
                && let Some(release) = parse_version_string(v)
            {
                specs.push(DetectedVersionSpec {
                    source: ".sdkmanrc".to_string(),
                    path: sdkman_path.clone(),
                    release,
                    preview: false,
                });
            }
        }
    }

    // 3. .tool-versions
    let tool_versions_path = workspace_dir.join(".tool-versions");
    if let Ok(content) = fs::read_to_string(&tool_versions_path) {
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            if parts.next() == Some("java")
                && let Some(ver) = parts.next()
                && let Some(release) = parse_version_string(ver)
            {
                specs.push(DetectedVersionSpec {
                    source: ".tool-versions".to_string(),
                    path: tool_versions_path.clone(),
                    release,
                    preview: false,
                });
            }
        }
    }

    // 4. mise.toml / .mise.toml
    for mise_name in ["mise.toml", ".mise.toml"] {
        let mise_path = workspace_dir.join(mise_name);
        if let Ok(content) = fs::read_to_string(&mise_path) {
            for line in content.lines() {
                let line = line.trim();
                if line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=')
                    && k.trim() == "java"
                    && let Some(release) = parse_version_string(v)
                {
                    specs.push(DetectedVersionSpec {
                        source: mise_name.to_string(),
                        path: mise_path.clone(),
                        release,
                        preview: false,
                    });
                }
            }
        }
    }

    // 5. .bazelrc
    let bazelrc_path = workspace_dir.join(".bazelrc");
    if let Ok(content) = fs::read_to_string(&bazelrc_path) {
        for line in content.lines() {
            if let Some(idx) = line.find("--java_language_version=") {
                let rest = &line[idx + "--java_language_version=".len()..];
                let token = rest.split_whitespace().next().unwrap_or("");
                if let Some(release) = parse_version_string(token) {
                    specs.push(DetectedVersionSpec {
                        source: ".bazelrc".to_string(),
                        path: bazelrc_path,
                        release,
                        preview: false,
                    });
                    break;
                }
            }
        }
    }

    specs
}

fn release_from_u16(n: u16) -> Option<Release> {
    if (8..=27).contains(&n) {
        Some(Release::new(n))
    } else {
        None
    }
}

pub fn parse_version_string(raw: &str) -> Option<Release> {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("1.") {
        let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let n: u16 = num_str.parse().ok()?;
        return release_from_u16(n);
    }
    // Skip vendor prefix like `temurin-21.0.2` or `openjdk-17`
    let digit_start = trimmed.find(|c: char| c.is_ascii_digit())?;
    let after = &trimmed[digit_start..];
    if let Some(rest) = after.strip_prefix("1.") {
        let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let n: u16 = num_str.parse().ok()?;
        return release_from_u16(n);
    }
    let num_str: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: u16 = num_str.parse().ok()?;
    release_from_u16(n)
}

// ---- External Spec Reconciliation ----

/// A planned whole-file update to an external version specification file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedVersionFileEdit {
    pub path: PathBuf,
    pub old_content: String,
    pub new_content: String,
}

/// Returns `true` if `source` is an external version specification file that
/// [`plan_version_reconciliation`] can rewrite automatically.
pub fn is_reconcilable_version_source(source: &str) -> bool {
    matches!(
        source,
        ".java-version"
            | ".sdkmanrc"
            | ".tool-versions"
            | "pom.xml"
            | "mise.toml"
            | ".mise.toml"
            | ".bazelrc"
    )
}

fn replace_mise_java_line(line: &str, num: u16, target_release: Release) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    if k.trim() != "java" || parse_version_string(v) == Some(target_release) {
        return None;
    }
    let v_trimmed = v.trim();
    let replacement = if v_trimmed.starts_with('"') && v_trimmed.ends_with('"') {
        format!("\"{num}\"")
    } else if v_trimmed.starts_with('\'') && v_trimmed.ends_with('\'') {
        format!("'{num}'")
    } else {
        num.to_string()
    };
    Some(format!("{k}= {replacement}"))
}

fn replace_bazelrc_line(line: &str, num: u16, target_release: Release) -> Option<String> {
    let flag = "--java_language_version=";
    let idx = line.find(flag)?;
    let val_start = idx + flag.len();
    let rest = line.get(val_start..)?;
    let token = rest.split_whitespace().next().unwrap_or("");
    if token.is_empty() || parse_version_string(token) == Some(target_release) {
        return None;
    }
    let mut updated = line.to_string();
    updated.replace_range(val_start..val_start + token.len(), &num.to_string());
    Some(updated)
}

/// Plans updates to conflicting external version specification files in `workspace_dir`
/// (`.java-version`, `.sdkmanrc`, `.tool-versions`, `pom.xml`, `mise.toml`, `.mise.toml`,
/// `.bazelrc`) without touching the filesystem.
pub fn plan_version_reconciliation(
    workspace_dir: &Path,
    target_release: Release,
) -> Vec<PlannedVersionFileEdit> {
    let mut edits = Vec::new();
    let num = target_release.number();

    // 1. .java-version
    let java_ver = workspace_dir.join(".java-version");
    if let Ok(old) = fs::read_to_string(&java_ver)
        && parse_version_string(&old) != Some(target_release)
    {
        let new_content = format!("{num}\n");
        if new_content != old {
            edits.push(PlannedVersionFileEdit {
                path: java_ver,
                old_content: old,
                new_content,
            });
        }
    }

    // 2. .sdkmanrc
    let sdkman = workspace_dir.join(".sdkmanrc");
    if let Ok(old) = fs::read_to_string(&sdkman) {
        let mut new_lines = Vec::new();
        let mut changed = false;
        for line in old.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with('#')
                && let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "java"
                && parse_version_string(v) != Some(target_release)
            {
                let v_trim = v.trim();
                let suffix = v_trim
                    .find('-')
                    .and_then(|idx| v_trim.get(idx..))
                    .unwrap_or("-tem");
                new_lines.push(format!("java={num}.0.0{suffix}"));
                changed = true;
                continue;
            }
            new_lines.push(line.to_string());
        }
        if changed {
            let new_content = format!("{}\n", new_lines.join("\n"));
            if new_content != old {
                edits.push(PlannedVersionFileEdit {
                    path: sdkman,
                    old_content: old,
                    new_content,
                });
            }
        }
    }

    // 3. .tool-versions
    let tool_ver = workspace_dir.join(".tool-versions");
    if let Ok(old) = fs::read_to_string(&tool_ver) {
        let mut new_lines = Vec::new();
        let mut changed = false;
        for line in old.lines() {
            let trimmed = line.trim();
            let mut parts = trimmed.split_whitespace();
            if !trimmed.starts_with('#')
                && parts.next() == Some("java")
                && parts.next().and_then(parse_version_string) != Some(target_release)
            {
                new_lines.push(format!("java {num}"));
                changed = true;
                continue;
            }
            new_lines.push(line.to_string());
        }
        if changed {
            let new_content = format!("{}\n", new_lines.join("\n"));
            if new_content != old {
                edits.push(PlannedVersionFileEdit {
                    path: tool_ver,
                    old_content: old,
                    new_content,
                });
            }
        }
    }

    // 4. pom.xml (update <maven.compiler.release>, <maven.compiler.source>, <maven.compiler.target>, <java.version>)
    let pom = workspace_dir.join("pom.xml");
    if let Ok(old) = fs::read_to_string(&pom) {
        let mut updated = old.clone();
        for tag in [
            "maven.compiler.release",
            "maven.compiler.source",
            "maven.compiler.target",
            "java.version",
        ] {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            if let Some(start) = updated.find(&open) {
                let val_start = start + open.len();
                if let Some(tail) = updated.get(val_start..)
                    && let Some(end) = tail.find(&close)
                    && let Some(current) = tail.get(..end)
                    && parse_version_string(current) != Some(target_release)
                {
                    updated.replace_range(val_start..val_start + end, &num.to_string());
                }
            }
        }
        if updated != old {
            edits.push(PlannedVersionFileEdit {
                path: pom,
                old_content: old,
                new_content: updated,
            });
        }
    }

    // 5. mise.toml / .mise.toml
    for mise_name in ["mise.toml", ".mise.toml"] {
        let mise_path = workspace_dir.join(mise_name);
        if let Ok(old) = fs::read_to_string(&mise_path) {
            let mut new_lines = Vec::new();
            let mut changed = false;
            for line in old.lines() {
                if let Some(replaced) = replace_mise_java_line(line, num, target_release) {
                    new_lines.push(replaced);
                    changed = true;
                } else {
                    new_lines.push(line.to_string());
                }
            }
            if changed {
                let new_content = format!("{}\n", new_lines.join("\n"));
                if new_content != old {
                    edits.push(PlannedVersionFileEdit {
                        path: mise_path,
                        old_content: old,
                        new_content,
                    });
                }
            }
        }
    }

    // 6. .bazelrc
    let bazelrc = workspace_dir.join(".bazelrc");
    if let Ok(old) = fs::read_to_string(&bazelrc) {
        let mut new_lines = Vec::new();
        let mut changed = false;
        for line in old.lines() {
            if let Some(replaced) = replace_bazelrc_line(line, num, target_release) {
                new_lines.push(replaced);
                changed = true;
            } else {
                new_lines.push(line.to_string());
            }
        }
        if changed {
            let new_content = format!("{}\n", new_lines.join("\n"));
            if new_content != old {
                edits.push(PlannedVersionFileEdit {
                    path: bazelrc,
                    old_content: old,
                    new_content,
                });
            }
        }
    }

    edits
}

/// Updates conflicting external version specification files in `workspace_dir` (`.java-version`,
/// `.sdkmanrc`, `.tool-versions`, `pom.xml`, `mise.toml`, `.mise.toml`, `.bazelrc`) to
/// `target_release`, returning the paths modified.
pub fn reconcile_version_conflict(workspace_dir: &Path, target_release: Release) -> Vec<PathBuf> {
    let mut modified = Vec::new();
    for edit in plan_version_reconciliation(workspace_dir, target_release) {
        if fs::write(&edit.path, &edit.new_content).is_ok() {
            modified.push(edit.path);
        }
    }
    modified
}
