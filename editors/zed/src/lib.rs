use std::fs;
use std::path::Path;
use zed_extension_api::{self as zed, settings::LspSettings, LanguageServerId, Result};

const GITHUB_REPO: &str = "java-analyzer/java-analyzer";
const SERVER_NAME: &str = "java-analyzer";
const BINARY_NAME: &str = "java-analyzer";
const DIR_PREFIX: &str = "java-analyzer-";

#[derive(Debug, Clone, PartialEq, Eq)]
enum VersionSpec {
    Latest,
    Nightly,
    Tag(String),
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BinarySource {
    Explicit(String),
    OnPath(String),
    Managed(VersionSpec),
}

fn is_valid_semver_tag(s: &str) -> bool {
    let trimmed = s.strip_prefix('v').unwrap_or(s);
    let mut parts = trimmed.splitn(2, '-');
    let core = parts.next().unwrap_or("");
    let nums: Vec<&str> = core.split('.').collect();
    nums.len() == 3 && nums.iter().all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn parse_version_spec(raw: Option<&str>) -> std::result::Result<VersionSpec, String> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(VersionSpec::Latest);
    };
    match trimmed {
        "latest" | "stable" => Ok(VersionSpec::Latest),
        "nightly" => Ok(VersionSpec::Nightly),
        "path" => Ok(VersionSpec::Path),
        tag if is_valid_semver_tag(tag) => {
            let normalized = if tag.starts_with('v') {
                tag.to_string()
            } else {
                format!("v{tag}")
            };
            Ok(VersionSpec::Tag(normalized))
        }
        other => Err(format!(
            "invalid java-analyzer version `{other}`; expected \"latest\", \"nightly\", \"path\", or a release tag like \"v0.1.0\""
        )),
    }
}

fn parse_build_info_commit(raw_json: &str) -> Option<String> {
    let key_idx = raw_json.find("\"commit\"")?;
    let after_key = &raw_json[key_idx + "\"commit\"".len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = after_key[colon_idx + 1..].trim_start();
    let rest = after_colon.strip_prefix('"')?;
    let end_quote = rest.find('"')?;
    let commit = rest[..end_quote].trim();
    if commit.is_empty() {
        None
    } else {
        Some(commit.to_string())
    }
}

/// Maps the host `(Os, Architecture)` to the release target triple,
/// expected archive format, and executable filename inside the archive.
fn platform_target_triple(
    os: zed::Os,
    arch: zed::Architecture,
) -> Result<(&'static str, zed::DownloadedFileType, &'static str)> {
    match (os, arch) {
        (zed::Os::Mac, zed::Architecture::Aarch64) => Ok((
            "aarch64-apple-darwin",
            zed::DownloadedFileType::GzipTar,
            "java-analyzer",
        )),
        (zed::Os::Mac, zed::Architecture::X8664) => Ok((
            "x86_64-apple-darwin",
            zed::DownloadedFileType::GzipTar,
            "java-analyzer",
        )),
        (zed::Os::Linux, zed::Architecture::X8664) => Ok((
            "x86_64-unknown-linux-musl",
            zed::DownloadedFileType::GzipTar,
            "java-analyzer",
        )),
        (zed::Os::Linux, zed::Architecture::Aarch64) => Ok((
            "aarch64-unknown-linux-musl",
            zed::DownloadedFileType::GzipTar,
            "java-analyzer",
        )),
        (zed::Os::Windows, zed::Architecture::X8664) => Ok((
            "x86_64-pc-windows-msvc",
            zed::DownloadedFileType::Zip,
            "java-analyzer.exe",
        )),
        _ => Err(format!(
            "unsupported platform for {SERVER_NAME}: {os:?} {arch:?}"
        )),
    }
}

/// Formats the expected GitHub Release archive asset name for a version and target triple.
fn expected_asset_name(
    version: &str,
    triple: &str,
    file_type: zed::DownloadedFileType,
) -> String {
    let ext = match file_type {
        zed::DownloadedFileType::Zip => "zip",
        zed::DownloadedFileType::GzipTar => "tar.gz",
        zed::DownloadedFileType::Gzip => "gz",
        zed::DownloadedFileType::Uncompressed => "bin",
    };
    format!("{DIR_PREFIX}{version}-{triple}.{ext}")
}

fn version_dir(version: &str) -> String {
    format!("{DIR_PREFIX}{version}")
}

fn binary_path_for(version: &str, triple: &str, bin_name: &str) -> String {
    format!(
        "{}/{DIR_PREFIX}{version}-{triple}/{bin_name}",
        version_dir(version)
    )
}

/// Determines binary precedence:
/// 1. Explicit `lsp.java-analyzer.binary.path` setting (non-empty)
/// 2. `version == "path"` -> `java-analyzer` on `PATH`
/// 3. Managed GitHub Release (`"latest"`, `"nightly"`, or `"vX.Y.Z"`)
fn resolve_binary(
    configured: Option<String>,
    spec: VersionSpec,
    on_path: Option<String>,
) -> std::result::Result<BinarySource, String> {
    if let Some(path) = configured.filter(|s| !s.trim().is_empty()) {
        return Ok(BinarySource::Explicit(path));
    }
    if spec == VersionSpec::Path {
        return on_path
            .filter(|s| !s.trim().is_empty())
            .map(BinarySource::OnPath)
            .ok_or_else(|| {
                "java-analyzer version is set to \"path\", but `java-analyzer` was not found on PATH".to_string()
            });
    }
    Ok(BinarySource::Managed(spec))
}

fn find_cached_binary(
    base_dir: &Path,
    spec: &VersionSpec,
    triple: &str,
    bin_name: &str,
) -> Option<String> {
    match spec {
        VersionSpec::Nightly => {
            let candidate = base_dir.join(binary_path_for("nightly", triple, bin_name));
            candidate.is_file().then(|| candidate.to_string_lossy().into_owned())
        }
        VersionSpec::Tag(tag) => {
            let candidate = base_dir.join(binary_path_for(tag, triple, bin_name));
            candidate.is_file().then(|| candidate.to_string_lossy().into_owned())
        }
        VersionSpec::Latest => {
            let entries = fs::read_dir(base_dir).ok()?;
            let mut candidates: Vec<String> = Vec::new();
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if let Some(ver) = name_str.strip_prefix(DIR_PREFIX) {
                    if ver == "nightly" {
                        continue;
                    }
                    let candidate = base_dir.join(binary_path_for(ver, triple, bin_name));
                    if candidate.is_file() {
                        candidates.push(candidate.to_string_lossy().into_owned());
                    }
                }
            }
            candidates.sort();
            candidates.pop()
        }
        VersionSpec::Path => None,
    }
}

fn remove_stale_version_dirs(base_dir: &Path, keep_dir_name: &str) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(DIR_PREFIX) && name_str != keep_dir_name {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn file_exists(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

fn set_failed_status(language_server_id: &LanguageServerId, err: &str) {
    zed::set_language_server_installation_status(
        language_server_id,
        &zed::LanguageServerInstallationStatus::Failed(err.to_string()),
    );
}

struct JavaAnalyzerExtension {
    cached_binary_path: Option<String>,
}

impl JavaAnalyzerExtension {
    fn language_server_binary_path(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
        configured: Option<String>,
        version_setting: Option<String>,
    ) -> Result<String> {
        let spec = parse_version_spec(version_setting.as_deref())
            .inspect_err(|err| set_failed_status(language_server_id, err))?;
        let spec = match resolve_binary(configured, spec, worktree.which(BINARY_NAME))
            .inspect_err(|err| set_failed_status(language_server_id, err))?
        {
            BinarySource::Explicit(path) | BinarySource::OnPath(path) => return Ok(path),
            BinarySource::Managed(spec) => spec,
        };

        if let Some(path) = &self.cached_binary_path {
            if file_exists(path) {
                return Ok(path.clone());
            }
        }

        let (os, arch) = zed::current_platform();
        let (triple, file_type, bin_name) = platform_target_triple(os, arch)
            .inspect_err(|err| set_failed_status(language_server_id, err))?;

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::CheckingForUpdate,
        );

        let release_res = match &spec {
            VersionSpec::Latest => zed::latest_github_release(
                GITHUB_REPO,
                zed::GithubReleaseOptions {
                    require_assets: true,
                    pre_release: false,
                },
            ),
            VersionSpec::Nightly => zed::github_release_by_tag_name(GITHUB_REPO, "nightly"),
            VersionSpec::Tag(tag) => zed::github_release_by_tag_name(GITHUB_REPO, tag),
            VersionSpec::Path => unreachable!("handled by resolve_binary"),
        };

        let release = match release_res {
            Ok(r) => r,
            Err(err) => {
                if let Some(cached) = find_cached_binary(Path::new("."), &spec, triple, bin_name) {
                    zed::set_language_server_installation_status(
                        language_server_id,
                        &zed::LanguageServerInstallationStatus::None,
                    );
                    self.cached_binary_path = Some(cached.clone());
                    return Ok(cached);
                }
                if let Some(on_path) = worktree.which(BINARY_NAME) {
                    zed::set_language_server_installation_status(
                        language_server_id,
                        &zed::LanguageServerInstallationStatus::None,
                    );
                    return Ok(on_path);
                }
                set_failed_status(language_server_id, &err);
                return Err(err);
            }
        };

        let asset_name = expected_asset_name(&release.version, triple, file_type);
        let extract_dir = version_dir(&release.version);
        let binary_path = binary_path_for(&release.version, triple, bin_name);
        let build_info_path = format!("{extract_dir}/build-info.json");

        let mut remote_build_info: Option<String> = None;
        let mut needs_download = !file_exists(&binary_path);
        if spec == VersionSpec::Nightly {
            if let Some(info_asset) = release
                .assets
                .iter()
                .find(|a| a.name == "BUILD_INFO.json" || a.name == "build-info.json")
            {
                if let Ok(req) = zed::http_client::HttpRequest::builder()
                    .method(zed::http_client::HttpMethod::Get)
                    .url(&info_asset.download_url)
                    .build()
                {
                    if let Ok(resp) = req.fetch() {
                        if let Ok(body) = String::from_utf8(resp.body) {
                            let remote_commit = parse_build_info_commit(&body);
                            let local_commit = fs::read_to_string(&build_info_path)
                                .ok()
                                .and_then(|s| parse_build_info_commit(&s));
                            if remote_commit.is_some() && remote_commit != local_commit {
                                needs_download = true;
                            }
                            remote_build_info = Some(body);
                        }
                    }
                }
            }
        }

        if needs_download {
            let asset = release
                .assets
                .iter()
                .find(|asset| asset.name == asset_name)
                .ok_or_else(|| {
                    let msg = format!(
                        "no release asset found matching `{asset_name}` in {GITHUB_REPO} {}",
                        release.version
                    );
                    set_failed_status(language_server_id, &msg);
                    msg
                })?;

            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );

            let _ = fs::remove_dir_all(&extract_dir);
            zed::download_file(&asset.download_url, &extract_dir, file_type)
                .map_err(|err| {
                    let msg = format!("failed to download `{asset_name}`: {err}");
                    set_failed_status(language_server_id, &msg);
                    msg
                })?;

            if !file_exists(&binary_path) {
                let msg = format!(
                    "downloaded archive `{asset_name}` did not contain expected binary `{binary_path}`"
                );
                set_failed_status(language_server_id, &msg);
                return Err(msg);
            }

            if let Some(info_body) = remote_build_info {
                let _ = fs::write(&build_info_path, info_body);
            }

            if os != zed::Os::Windows {
                zed::make_file_executable(&binary_path)
                    .inspect_err(|err| set_failed_status(language_server_id, err))?;
            }

            remove_stale_version_dirs(Path::new("."), &extract_dir);
        }

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::None,
        );
        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

impl zed::Extension for JavaAnalyzerExtension {
    fn new() -> Self {
        Self {
            cached_binary_path: None,
        }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let lsp_settings = LspSettings::for_worktree(SERVER_NAME, worktree).ok();
        let binary = lsp_settings.as_ref().and_then(|s| s.binary.as_ref());
        let configured = binary.and_then(|b| b.path.clone());
        let args = binary.and_then(|b| b.arguments.clone()).unwrap_or_default();
        let version_setting = lsp_settings
            .as_ref()
            .and_then(|s| s.settings.as_ref())
            .and_then(|v| v.get("version"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let command = self.language_server_binary_path(
            language_server_id,
            worktree,
            configured,
            version_setting,
        )?;

        Ok(zed::Command {
            command,
            args,
            env: worktree.shell_env(),
        })
    }
}

zed::register_extension!(JavaAnalyzerExtension);

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn platform_target_triple_maps_supported_platforms() {
        assert_eq!(
            platform_target_triple(zed::Os::Mac, zed::Architecture::Aarch64),
            Ok((
                "aarch64-apple-darwin",
                zed::DownloadedFileType::GzipTar,
                "java-analyzer"
            ))
        );
        assert_eq!(
            platform_target_triple(zed::Os::Mac, zed::Architecture::X8664),
            Ok((
                "x86_64-apple-darwin",
                zed::DownloadedFileType::GzipTar,
                "java-analyzer"
            ))
        );
        assert_eq!(
            platform_target_triple(zed::Os::Linux, zed::Architecture::X8664),
            Ok((
                "x86_64-unknown-linux-musl",
                zed::DownloadedFileType::GzipTar,
                "java-analyzer"
            ))
        );
        assert_eq!(
            platform_target_triple(zed::Os::Linux, zed::Architecture::Aarch64),
            Ok((
                "aarch64-unknown-linux-musl",
                zed::DownloadedFileType::GzipTar,
                "java-analyzer"
            ))
        );
        assert_eq!(
            platform_target_triple(zed::Os::Windows, zed::Architecture::X8664),
            Ok((
                "x86_64-pc-windows-msvc",
                zed::DownloadedFileType::Zip,
                "java-analyzer.exe"
            ))
        );
    }

    #[test]
    fn platform_target_triple_rejects_unsupported_platforms() {
        assert!(platform_target_triple(zed::Os::Windows, zed::Architecture::Aarch64).is_err());
        assert!(platform_target_triple(zed::Os::Linux, zed::Architecture::X86).is_err());
    }

    #[test]
    fn expected_asset_name_matches_release_contract() {
        assert_eq!(
            expected_asset_name(
                "v0.1.0",
                "aarch64-apple-darwin",
                zed::DownloadedFileType::GzipTar
            ),
            "java-analyzer-v0.1.0-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            expected_asset_name(
                "v0.1.0",
                "x86_64-unknown-linux-musl",
                zed::DownloadedFileType::GzipTar
            ),
            "java-analyzer-v0.1.0-x86_64-unknown-linux-musl.tar.gz"
        );
        assert_eq!(
            expected_asset_name(
                "v0.1.0",
                "x86_64-pc-windows-msvc",
                zed::DownloadedFileType::Zip
            ),
            "java-analyzer-v0.1.0-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            binary_path_for("v0.1.0", "aarch64-apple-darwin", "java-analyzer"),
            "java-analyzer-v0.1.0/java-analyzer-v0.1.0-aarch64-apple-darwin/java-analyzer"
        );
        assert_eq!(
            binary_path_for("v0.1.0", "x86_64-pc-windows-msvc", "java-analyzer.exe"),
            "java-analyzer-v0.1.0/java-analyzer-v0.1.0-x86_64-pc-windows-msvc/java-analyzer.exe"
        );
    }

    #[test]
    fn parse_version_spec_handles_modes_and_tags() {
        assert_eq!(parse_version_spec(None), Ok(VersionSpec::Latest));
        assert_eq!(parse_version_spec(Some("")), Ok(VersionSpec::Latest));
        assert_eq!(parse_version_spec(Some("latest")), Ok(VersionSpec::Latest));
        assert_eq!(parse_version_spec(Some("stable")), Ok(VersionSpec::Latest));
        assert_eq!(parse_version_spec(Some("nightly")), Ok(VersionSpec::Nightly));
        assert_eq!(parse_version_spec(Some("path")), Ok(VersionSpec::Path));
        assert_eq!(
            parse_version_spec(Some("0.1.0")),
            Ok(VersionSpec::Tag("v0.1.0".into()))
        );
        assert_eq!(
            parse_version_spec(Some("v0.2.0-rc.1")),
            Ok(VersionSpec::Tag("v0.2.0-rc.1".into()))
        );
        assert!(parse_version_spec(Some("bogus")).is_err());
    }

    #[test]
    fn resolve_binary_precedence() {
        assert_eq!(
            resolve_binary(
                Some("/custom/ja".into()),
                VersionSpec::Latest,
                Some("/usr/bin/ja".into())
            ),
            Ok(BinarySource::Explicit("/custom/ja".into()))
        );
        assert_eq!(
            resolve_binary(
                Some("   ".into()),
                VersionSpec::Path,
                Some("/usr/bin/ja".into())
            ),
            Ok(BinarySource::OnPath("/usr/bin/ja".into()))
        );
        assert!(resolve_binary(None, VersionSpec::Path, None).is_err());
        assert_eq!(
            resolve_binary(None, VersionSpec::Latest, Some("/usr/bin/ja".into())),
            Ok(BinarySource::Managed(VersionSpec::Latest))
        );
        assert_eq!(
            resolve_binary(None, VersionSpec::Nightly, None),
            Ok(BinarySource::Managed(VersionSpec::Nightly))
        );
    }

    #[test]
    fn parse_build_info_commit_extracts_commit() {
        assert_eq!(
            parse_build_info_commit(r#"{"tag":"nightly","commit":"abc1234","built_at":"2026"}"#),
            Some("abc1234".into())
        );
        assert_eq!(parse_build_info_commit("{}"), None);
    }

    #[test]
    fn find_cached_binary_resolves_pinned_nightly_and_latest() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!("zed_ja_cache_{unique}"));
        let v1_bin = temp_root.join(binary_path_for("v0.1.0", "aarch64-apple-darwin", "java-analyzer"));
        let nightly_bin = temp_root.join(binary_path_for("nightly", "aarch64-apple-darwin", "java-analyzer"));
        fs::create_dir_all(v1_bin.parent().unwrap()).unwrap();
        fs::create_dir_all(nightly_bin.parent().unwrap()).unwrap();
        fs::write(&v1_bin, b"bin").unwrap();
        fs::write(&nightly_bin, b"bin").unwrap();

        assert_eq!(
            find_cached_binary(&temp_root, &VersionSpec::Tag("v0.1.0".into()), "aarch64-apple-darwin", "java-analyzer"),
            Some(v1_bin.to_string_lossy().into_owned())
        );
        assert_eq!(
            find_cached_binary(&temp_root, &VersionSpec::Nightly, "aarch64-apple-darwin", "java-analyzer"),
            Some(nightly_bin.to_string_lossy().into_owned())
        );
        assert_eq!(
            find_cached_binary(&temp_root, &VersionSpec::Latest, "aarch64-apple-darwin", "java-analyzer"),
            Some(v1_bin.to_string_lossy().into_owned())
        );

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn remove_stale_version_dirs_prunes_only_old_server_dirs() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!("zed_ja_prune_{unique}"));
        fs::create_dir_all(temp_root.join("java-analyzer-v0.0.9")).unwrap();
        fs::create_dir_all(temp_root.join("java-analyzer-v0.1.0")).unwrap();
        fs::create_dir_all(temp_root.join("unrelated-dir")).unwrap();

        remove_stale_version_dirs(&temp_root, "java-analyzer-v0.1.0");

        assert!(!temp_root.join("java-analyzer-v0.0.9").exists());
        assert!(temp_root.join("java-analyzer-v0.1.0").exists());
        assert!(temp_root.join("unrelated-dir").exists());

        let _ = fs::remove_dir_all(&temp_root);
    }
}
