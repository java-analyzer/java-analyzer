use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ide::{DeltaSet, ModuleDelta, Release, WorkspaceDelta, normalize_rel_path};
use usage::config::{
    CliLayer, EnvLayer, FileScope, FromValue, Layer, LayerCtx, LayerError, LayerOutput, Layers,
    Origin, Resolved, SourceKind, Ty, TypeError, Value, resolve,
};

use super::{
    BuildToolKind, ExplicitConfig, WorkspaceProbe, build_tool_name, parse_build_tool_kind,
    parse_version_string,
};

pub const JAVA_ANALYZER_DOT_CONFIG_FILE: &str = ".java-analyzer.toml";
pub const JAVA_ANALYZER_PLAIN_CONFIG_FILE: &str = "java-analyzer.toml";

pub fn find_config_file(workspace_dir: &Path) -> Option<PathBuf> {
    let dot_file = workspace_dir.join(JAVA_ANALYZER_DOT_CONFIG_FILE);
    if dot_file.is_file() {
        return Some(dot_file);
    }

    let plain_file = workspace_dir.join(JAVA_ANALYZER_PLAIN_CONFIG_FILE);
    if plain_file.is_file() {
        return Some(plain_file);
    }

    None
}

// ---- `usage::Config` Schema & Custom `FromValue` Adapters ----

/// Wrapper around [`Release`] so `crates/java-analyzer` can implement [`FromValue`] without
/// violating Rust's orphan rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReleaseSetting(pub Release);

impl From<Release> for ReleaseSetting {
    fn from(release: Release) -> Self {
        Self(release)
    }
}

impl From<ReleaseSetting> for Release {
    fn from(setting: ReleaseSetting) -> Self {
        setting.0
    }
}

impl FromValue for ReleaseSetting {
    fn from_value(value: &Value) -> Result<Self, TypeError> {
        match value {
            Value::String(s) => parse_version_string(s).map(Self).ok_or_else(|| TypeError {
                expected: "a supported Java release (8..=27)",
                found: s.clone(),
            }),
            Value::Int(n) => parse_version_string(&n.to_string())
                .map(Self)
                .ok_or_else(|| TypeError {
                    expected: "a supported Java release (8..=27)",
                    found: n.to_string(),
                }),
            other => Err(TypeError {
                expected: "a supported Java release (8..=27)",
                found: other.display(),
            }),
        }
    }
}

impl FromValue for BuildToolKind {
    fn from_value(value: &Value) -> Result<Self, TypeError> {
        match value {
            Value::String(s) => parse_build_tool_kind(s).ok_or_else(|| TypeError {
                expected: "a build tool kind",
                found: s.clone(),
            }),
            other => Err(TypeError {
                expected: "a build tool kind",
                found: other.display(),
            }),
        }
    }
}

/// Per-module delta settings under `[modules.<name>]` in `.java-analyzer.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleSettings {
    pub release: Option<Release>,
    pub preview: Option<bool>,
    pub sources: DeltaSet<String>,
    pub resources: DeltaSet<String>,
    pub dependencies: DeltaSet<String>,
}

impl ModuleSettings {
    fn into_module_delta(self) -> ModuleDelta {
        ModuleDelta {
            release: self.release,
            preview: self.preview,
            sources: self.sources,
            resources: self.resources,
            dependencies: self.dependencies,
        }
    }
}

impl FromValue for ModuleSettings {
    fn from_value(value: &Value) -> Result<Self, TypeError> {
        let Value::Map(entries) = value else {
            return Err(TypeError {
                expected: "a module configuration table",
                found: value.display(),
            });
        };

        let mut settings = Self::default();
        for (key, val) in entries {
            match key.as_str() {
                "release" => {
                    let coerced = Ty::String.coerce(val.clone())?;
                    settings.release = Some(ReleaseSetting::from_value(&coerced)?.0);
                }
                "preview" => {
                    let coerced = Ty::Bool.coerce(val.clone())?;
                    settings.preview = Some(bool::from_value(&coerced)?);
                }
                "sources" => {
                    settings.sources = delta_set_from_value(val, true)?;
                }
                "resources" => {
                    settings.resources = delta_set_from_value(val, true)?;
                }
                "dependencies" => {
                    settings.dependencies = delta_set_from_value(val, false)?;
                }
                other => {
                    tracing::warn!(key = other, "ignoring unknown key in [modules] config table");
                }
            }
        }
        Ok(settings)
    }
}

fn delta_set_from_value(value: &Value, normalize_paths: bool) -> Result<DeltaSet<String>, TypeError> {
    let Value::Map(entries) = value else {
        return Err(TypeError {
            expected: "an include/exclude table",
            found: value.display(),
        });
    };

    let mut delta = DeltaSet::default();
    for (key, val) in entries {
        match key.as_str() {
            "include" => {
                let coerced = Ty::List(&Ty::String).coerce(val.clone())?;
                let items = Vec::<String>::from_value(&coerced)?;
                delta.include = map_delta_items(items, normalize_paths);
            }
            "exclude" => {
                let coerced = Ty::List(&Ty::String).coerce(val.clone())?;
                let items = Vec::<String>::from_value(&coerced)?;
                delta.exclude = map_delta_items(items, normalize_paths);
            }
            other => {
                tracing::warn!(key = other, "ignoring unknown key in delta table");
            }
        }
    }
    Ok(delta)
}

fn map_delta_items(items: Vec<String>, normalize_paths: bool) -> Vec<String> {
    if normalize_paths {
        items.into_iter().map(|p| normalize_rel_path(&p)).collect()
    } else {
        items
    }
}

/// Unified workspace configuration schema resolved across CLI flags, environment variables,
/// `.java-analyzer.toml` / `java-analyzer.toml`, and declared defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, usage::Config)]
#[usage(
    crate = usage,
    file(path = "java-analyzer.toml", scope = "project"),
    file(path = ".java-analyzer.toml", scope = "project")
)]
pub struct WorkspaceSettings {
    /// Override detected build tool (none, maven, gradle, ant, bazel, mill, sbt, elide, jbang, custom)
    #[usage(
        ty = "string",
        env = "JAVA_ANALYZER_BUILD",
        cli("--build"),
        choices("none", "maven", "gradle", "ant", "bazel", "mill", "sbt", "elide", "jbang", "custom")
    )]
    pub build: Option<BuildToolKind>,

    /// Pin the JDK installation directory
    #[usage(env = "JAVA_ANALYZER_JDK", cli("--jdk"))]
    pub jdk: Option<PathBuf>,

    /// Pin the Java release version (8..=27)
    #[usage(ty = "string", env = "JAVA_ANALYZER_RELEASE", cli("--release"))]
    pub release: Option<ReleaseSetting>,

    /// Enable Java preview language features
    #[usage(env = "JAVA_ANALYZER_PREVIEW", cli("--preview"))]
    pub preview: Option<bool>,

    /// Custom command to emit compile-time classpath
    #[usage(
        env = "JAVA_ANALYZER_CLASSPATH_COMMAND",
        parse = "list_by_comma",
        default_fn = Vec::new
    )]
    pub classpath_command: Vec<String>,

    /// Include additional workspace module directories
    #[usage(
        ty = "set<string>",
        env = "JAVA_ANALYZER_INCLUDE",
        merge = "union",
        parse = "list_by_comma",
        cli("--include"),
        default_fn = Vec::new
    )]
    pub include: Vec<String>,

    /// Exclude auto-detected workspace module directories
    #[usage(
        ty = "set<string>",
        env = "JAVA_ANALYZER_EXCLUDE",
        merge = "union",
        parse = "list_by_comma",
        cli("--exclude"),
        default_fn = Vec::new
    )]
    pub exclude: Vec<String>,

    /// Per-module delta overrides keyed by relative module path or JPMS module name
    #[usage(ty = "object", merge = "deep", default_fn = BTreeMap::new)]
    pub modules: BTreeMap<String, ModuleSettings>,
}

impl WorkspaceSettings {
    pub fn into_explicit_config(self) -> ExplicitConfig {
        let mut modules = BTreeMap::new();
        for (mod_name, mod_settings) in self.modules {
            let norm_mod = if mod_name.contains('/') || mod_name == "." {
                normalize_rel_path(&mod_name)
            } else {
                mod_name
            };
            let delta = mod_settings.into_module_delta();
            if !delta.is_empty() {
                modules.insert(norm_mod, delta);
            }
        }

        ExplicitConfig {
            build: self.build,
            jdk: self.jdk,
            release: self.release.map(Release::from),
            preview: self.preview,
            classpath_command: self.classpath_command,
            delta: WorkspaceDelta {
                include: self
                    .include
                    .into_iter()
                    .map(|p| normalize_rel_path(&p))
                    .collect(),
                exclude: self
                    .exclude
                    .into_iter()
                    .map(|p| normalize_rel_path(&p))
                    .collect(),
                modules,
            },
        }
    }
}

// ---- TOML Config File Layer ----

/// A `usage-config` [`Layer`] backed by `.java-analyzer.toml` / `java-analyzer.toml` text.
#[derive(Debug, Clone)]
pub struct TomlConfigLayer {
    source_name: String,
    content: String,
}

impl TomlConfigLayer {
    pub fn new(source_name: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            source_name: source_name.into(),
            content: content.into(),
        }
    }
}

impl Layer for TomlConfigLayer {
    fn source(&self) -> SourceKind {
        SourceKind::FILE
    }

    fn load(&self, ctx: &LayerCtx) -> Result<LayerOutput, LayerError> {
        let table = toml::from_str::<toml::Table>(&self.content).map_err(|err| {
            LayerError::Unreadable {
                source: self.source_name.clone(),
                why: err.to_string(),
            }
        })?;

        let origin = Origin::file(&self.source_name, FileScope::Project);
        let mut out = LayerOutput::new();
        for (key, value) in table {
            emit_toml_entry(ctx, &origin, &key, value, &mut out);
        }
        Ok(out)
    }
}

fn has_nested_registry_keys(ctx: &LayerCtx, prefix_key: &str) -> bool {
    let prefix = format!("{prefix_key}.");
    ctx.registry().props.iter().any(|meta| {
        meta.key.starts_with(&prefix)
            || meta.aliases.iter().any(|alias| alias.starts_with(&prefix))
    })
}

fn emit_toml_entry(
    ctx: &LayerCtx,
    origin: &Origin,
    key: &str,
    value: toml::Value,
    out: &mut LayerOutput,
) {
    if let toml::Value::Table(subtable) = value {
        if !ctx.registry().names_file_value(key) && has_nested_registry_keys(ctx, key) {
            for (child_key, child_val) in subtable {
                let dotted = format!("{key}.{child_key}");
                emit_toml_entry(ctx, origin, &dotted, child_val, out);
            }
            return;
        }
        let converted = toml_to_value(toml::Value::Table(subtable));
        push_entry_or_warn(ctx, key, converted, origin, out);
        return;
    }

    push_entry_or_warn(ctx, key, toml_to_value(value), origin, out);
}

fn push_entry_or_warn(
    ctx: &LayerCtx,
    key: &str,
    value: Value,
    origin: &Origin,
    out: &mut LayerOutput,
) {
    match ctx.entry_from_value(key, value, origin.clone()) {
        Ok(entry) => out.push(entry),
        Err(warning) => out.warn(warning),
    }
}

fn toml_to_value(value: toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => Value::Int(i),
        toml::Value::Float(f) => Value::Float(f),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(dt) => Value::String(dt.to_string()),
        toml::Value::Array(items) => Value::List(items.into_iter().map(toml_to_value).collect()),
        toml::Value::Table(map) => {
            Value::Map(map.into_iter().map(|(k, v)| (k, toml_to_value(v))).collect())
        }
    }
}

// ---- Layered Resolution & Minimal-Overlay TOML Serializer ----

#[derive(Debug, Clone)]
pub struct ResolvedWorkspaceConfig {
    pub explicit: ExplicitConfig,
    pub resolved: Option<Resolved>,
}

/// Resolves [`WorkspaceSettings`] across optional CLI, environment, and TOML file layers
/// in canonical `usage-config` precedence (`cli > env > file > defaults`).
pub fn resolve_workspace_config(
    cli: Option<&CliLayer>,
    env: Option<&EnvLayer>,
    toml_file: Option<&TomlConfigLayer>,
) -> ResolvedWorkspaceConfig {
    let build_layers = |include_toml: bool| {
        let mut layers = Layers::new();
        if let Some(cli) = cli {
            layers = layers.then(cli);
        }
        if let Some(env) = env {
            layers = layers.then(env);
        }
        if include_toml && let Some(toml_file) = toml_file {
            layers = layers.then(toml_file);
        }
        layers
    };

    let resolved = match resolve(WorkspaceSettings::SETTINGS_REGISTRY, build_layers(true)) {
        Ok(res) => res,
        Err(LayerError::Unreadable { source, why }) => {
            tracing::warn!(
                %source,
                %why,
                "failed to parse workspace TOML config; falling back to remaining layers/defaults"
            );
            match resolve(WorkspaceSettings::SETTINGS_REGISTRY, build_layers(false)) {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(%err, "unexpected error resolving workspace settings");
                    return ResolvedWorkspaceConfig {
                        explicit: ExplicitConfig::default(),
                        resolved: None,
                    };
                }
            }
        }
    };

    for warning in &resolved.warnings {
        tracing::warn!(
            warning = %warning.message,
            origin = warning.origin.as_ref().map(|o| o.describe()),
            "workspace configuration warning"
        );
    }

    let (settings, read_errors) = WorkspaceSettings::read_lossy(&resolved);
    for err in &read_errors.0 {
        tracing::warn!(%err, "failed to read workspace setting; using default");
    }

    let explicit = settings
        .map(WorkspaceSettings::into_explicit_config)
        .unwrap_or_default();

    ResolvedWorkspaceConfig {
        explicit,
        resolved: Some(resolved),
    }
}

pub fn parse_config_toml(text: &str) -> ExplicitConfig {
    let layer = TomlConfigLayer::new(JAVA_ANALYZER_DOT_CONFIG_FILE, text);
    resolve_workspace_config(None, None, Some(&layer)).explicit
}

fn strings_to_toml_array(items: &[String]) -> toml::Value {
    toml::Value::Array(items.iter().cloned().map(toml::Value::String).collect())
}

fn delta_set_to_toml(delta: &DeltaSet<String>) -> Option<toml::Value> {
    if delta.is_empty() {
        return None;
    }
    let mut table = toml::Table::new();
    if !delta.include.is_empty() {
        table.insert("include".to_string(), strings_to_toml_array(&delta.include));
    }
    if !delta.exclude.is_empty() {
        table.insert("exclude".to_string(), strings_to_toml_array(&delta.exclude));
    }
    Some(toml::Value::Table(table))
}

/// Serializes `config` into a minimal-overlay `.java-analyzer.toml` string against `probe`.
/// Any field in `config` that duplicates what `probe` already uniquely inferred from Tier 2 / Tier 3
/// is omitted so `.java-analyzer.toml` never hardcodes externally declared facts.
pub fn render_minimal_toml(probe: &WorkspaceProbe, config: &ExplicitConfig) -> String {
    let inferred_rel = probe.inferred_level.map(|l| l.release);
    let inferred_prev = probe.inferred_level.map(|l| l.preview).unwrap_or(false);
    render_toml_table(
        config,
        config.build.filter(|&b| probe.inferred_build != Some(b)),
        config.release.filter(|&r| inferred_rel != Some(r)),
        config.preview.filter(|&p| p != inferred_prev),
    )
}

/// Serializes every non-empty field of `config` to TOML (without minimal-overlay elision).
pub(crate) fn render_explicit_toml(config: &ExplicitConfig) -> String {
    render_toml_table(config, config.build, config.release, config.preview)
}

fn render_toml_table(
    config: &ExplicitConfig,
    build: Option<BuildToolKind>,
    release: Option<Release>,
    preview: Option<bool>,
) -> String {
    let mut root = toml::Table::new();

    if let Some(build) = build {
        root.insert(
            "build".to_string(),
            toml::Value::String(build_tool_name(build).to_string()),
        );
    }

    if let Some(jdk) = &config.jdk {
        root.insert(
            "jdk".to_string(),
            toml::Value::String(jdk.to_string_lossy().into_owned()),
        );
    }

    if let Some(release) = release {
        root.insert(
            "release".to_string(),
            toml::Value::Integer(i64::from(release.number())),
        );
    }

    if let Some(preview) = preview {
        root.insert("preview".to_string(), toml::Value::Boolean(preview));
    }

    if !config.classpath_command.is_empty() {
        root.insert(
            "classpath_command".to_string(),
            strings_to_toml_array(&config.classpath_command),
        );
    }

    if !config.delta.include.is_empty() {
        root.insert(
            "include".to_string(),
            strings_to_toml_array(&config.delta.include),
        );
    }

    if !config.delta.exclude.is_empty() {
        root.insert(
            "exclude".to_string(),
            strings_to_toml_array(&config.delta.exclude),
        );
    }

    let mut modules = toml::Table::new();
    for (mod_key, mod_cfg) in &config.delta.modules {
        let mut mod_table = toml::Table::new();
        if let Some(rel) = mod_cfg.release {
            mod_table.insert(
                "release".to_string(),
                toml::Value::Integer(i64::from(rel.number())),
            );
        }
        if let Some(prev) = mod_cfg.preview.filter(|&p| p) {
            mod_table.insert("preview".to_string(), toml::Value::Boolean(prev));
        }
        if let Some(sources) = delta_set_to_toml(&mod_cfg.sources) {
            mod_table.insert("sources".to_string(), sources);
        }
        if let Some(resources) = delta_set_to_toml(&mod_cfg.resources) {
            mod_table.insert("resources".to_string(), resources);
        }
        if let Some(deps) = delta_set_to_toml(&mod_cfg.dependencies) {
            mod_table.insert("dependencies".to_string(), deps);
        }
        if !mod_table.is_empty() {
            modules.insert(mod_key.clone(), toml::Value::Table(mod_table));
        }
    }
    if !modules.is_empty() {
        root.insert("modules".to_string(), toml::Value::Table(modules));
    }

    if root.is_empty() {
        return String::new();
    }
    toml::to_string(&root).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_config::BuildToolKind;
    use ide::{LanguageLevel, ModuleDelta, WorkspaceLayout};

    fn dummy_probe(
        inferred_build: Option<BuildToolKind>,
        inferred_level: Option<LanguageLevel>,
    ) -> WorkspaceProbe {
        WorkspaceProbe {
            workspace_dir: PathBuf::from("."),
            config_file: None,
            explicit_config: None,
            build_specs: Vec::new(),
            version_specs: Vec::new(),
            inferred_build,
            inferred_level,
            conflicts: Vec::new(),
            resolved_build: inferred_build.unwrap_or(BuildToolKind::None),
            resolved_level: inferred_level.unwrap_or_else(LanguageLevel::latest),
            resolved_jdk: None,
            layout: WorkspaceLayout {
                modules: Vec::new(),
                file_levels: BTreeMap::new(),
                package_mismatches: Vec::new(),
                authoritative_packages: BTreeMap::new(),
            },
            file_paths: BTreeMap::new(),
            file_contents: BTreeMap::new(),
        }
    }

    #[test]
    fn round_trip_scalars_and_module_tables() {
        let mut config = ExplicitConfig {
            build: Some(BuildToolKind::Gradle),
            jdk: Some(PathBuf::from("/opt/jdks/jdk-21")),
            release: Some(Release::JAVA_21),
            preview: Some(true),
            classpath_command: vec!["./gradlew".into(), "printClasspath".into()],
            delta: WorkspaceDelta {
                include: vec!["services/core".into()],
                exclude: vec!["legacy".into()],
                modules: BTreeMap::new(),
            },
        };

        config.delta.modules.insert(
            ".".into(),
            ModuleDelta {
                release: Some(Release::JAVA_17),
                preview: Some(false),
                sources: DeltaSet {
                    include: vec!["generated/src".into()],
                    exclude: vec!["src/ignored".into()],
                },
                resources: DeltaSet {
                    include: vec!["assets".into()],
                    exclude: Vec::new(),
                },
                dependencies: DeltaSet {
                    include: vec!["com.google.guava:guava:33.3.1-jre".into()],
                    exclude: Vec::new(),
                },
            },
        );
        config.delta.modules.insert(
            "services/core".into(),
            ModuleDelta {
                release: Some(Release::JAVA_25),
                preview: Some(true),
                sources: DeltaSet::default(),
                resources: DeltaSet::default(),
                dependencies: DeltaSet {
                    include: vec!["github:google/guava#v33.3.1".into()],
                    exclude: vec!["com.example:old-lib".into()],
                },
            },
        );

        let probe = dummy_probe(None, None);
        let rendered = render_minimal_toml(&probe, &config);
        let parsed = parse_config_toml(&rendered);

        assert_eq!(parsed.build, config.build);
        assert_eq!(parsed.jdk, config.jdk);
        assert_eq!(parsed.release, config.release);
        assert_eq!(parsed.preview, config.preview);
        assert_eq!(parsed.classpath_command, config.classpath_command);
        assert_eq!(parsed.delta.include, config.delta.include);
        assert_eq!(parsed.delta.exclude, config.delta.exclude);

        let root_mod = parsed.delta.modules.get(".").unwrap();
        assert_eq!(root_mod.release, Some(Release::JAVA_17));
        // `preview = false` on module is omitted during minimal rendering.
        assert_eq!(root_mod.preview, None);
        assert_eq!(root_mod.sources, config.delta.modules["."].sources);
        assert_eq!(root_mod.resources, config.delta.modules["."].resources);
        assert_eq!(
            root_mod.dependencies,
            config.delta.modules["."].dependencies
        );

        let core_mod = parsed.delta.modules.get("services/core").unwrap();
        assert_eq!(core_mod, &config.delta.modules["services/core"]);
    }

    #[test]
    fn minimal_rendering_omits_inferred_values_and_empty_tables() {
        let mut config = ExplicitConfig {
            build: Some(BuildToolKind::Maven),
            jdk: None,
            release: Some(Release::JAVA_21),
            preview: Some(false),
            classpath_command: Vec::new(),
            delta: WorkspaceDelta::default(),
        };
        config.delta.modules.insert(
            "empty-preview-false".into(),
            ModuleDelta {
                preview: Some(false),
                ..ModuleDelta::default()
            },
        );

        let probe = dummy_probe(
            Some(BuildToolKind::Maven),
            Some(LanguageLevel::new(Release::JAVA_21, false)),
        );
        assert_eq!(render_minimal_toml(&probe, &config), "");
    }

    #[test]
    fn parses_inline_and_subtable_module_syntax_and_multiline_arrays() {
        let inline_toml = r#"
include = [
    "./services/core/",
    "apps/api",
]

[modules."."]
sources = { include = ["./generated/src/"], exclude = ["src/legacy/"] }
dependencies = { include = ["com.google.guava:guava:33.3.1-jre"] }

[modules."./services/core/"]
resources = { include = ["assets/"] }
dependencies = { exclude = ["com.example:bad"] }
"#;

        let subtable_toml = r#"
include = ["./services/core/", "apps/api"]

[modules.".".sources]
include = [
    "./generated/src/",
]
exclude = ["src/legacy/"]

[modules.".".dependencies]
include = ["com.google.guava:guava:33.3.1-jre"]

[modules."services/core".resources]
include = ["assets/"]

[modules."services/core".dependencies]
exclude = ["com.example:bad"]
"#;

        let a = parse_config_toml(inline_toml);
        let b = parse_config_toml(subtable_toml);
        assert_eq!(a, b);
        assert_eq!(a.delta.include, vec!["services/core", "apps/api"]);
        assert_eq!(a.delta.modules["."].sources.include, vec!["generated/src"]);
        assert_eq!(a.delta.modules["."].sources.exclude, vec!["src/legacy"]);
        assert_eq!(
            a.delta.modules["."].dependencies.include,
            vec!["com.google.guava:guava:33.3.1-jre"]
        );
        assert_eq!(
            a.delta.modules["services/core"].resources.include,
            vec!["assets"]
        );
        assert_eq!(
            a.delta.modules["services/core"].dependencies.exclude,
            vec!["com.example:bad"]
        );
    }

    #[test]
    fn parses_integer_and_string_release_and_classpath_command() {
        let as_int = parse_config_toml(
            r#"
release = 21
classpath_command = ["mvn", "dependency:build-classpath", "-Dmdep.outputFile=/dev/stdout"]

[modules.core]
release = 8
"#,
        );
        assert_eq!(as_int.release, Some(Release::JAVA_21));
        assert_eq!(
            as_int.classpath_command,
            vec![
                "mvn",
                "dependency:build-classpath",
                "-Dmdep.outputFile=/dev/stdout"
            ]
        );
        assert_eq!(
            as_int.delta.modules["core"].release,
            Some(Release::JAVA_8)
        );

        let as_strings = parse_config_toml(
            r#"
release = "21"
classpath_command = ["mvn", "dependency:build-classpath", "-Dmdep.outputFile=/dev/stdout"]

[modules.core]
release = "1.8"
"#,
        );
        assert_eq!(as_strings, as_int);
    }

    #[test]
    fn invalid_toml_falls_back_to_default() {
        assert_eq!(
            parse_config_toml("build = [unclosed\nrelease = ???"),
            ExplicitConfig::default()
        );
        assert_eq!(
            parse_config_toml("release = { invalid = true }"),
            ExplicitConfig::default()
        );
    }

    #[test]
    fn layered_usage_config_resolution_respects_precedence_and_provenance() {
        let toml_layer = TomlConfigLayer::new(
            ".java-analyzer.toml",
            r#"
build = "maven"
release = 17
preview = false
jdk = "/opt/jdk-17"
include = ["mod-toml"]
exclude = ["legacy-toml"]

[modules."core"]
release = 17
dependencies = { include = ["com.example:toml-dep:1.0"] }
"#,
        );

        let env_layer = EnvLayer::new([
            ("JAVA_ANALYZER_BUILD".to_string(), "gradle".to_string()),
            ("JAVA_ANALYZER_RELEASE".to_string(), "21".to_string()),
            ("JAVA_ANALYZER_PREVIEW".to_string(), "true".to_string()),
            (
                "JAVA_ANALYZER_INCLUDE".to_string(),
                "mod-env,mod-toml".to_string(),
            ),
            (
                "JAVA_ANALYZER_CLASSPATH_COMMAND".to_string(),
                "./gradlew,printClasspath".to_string(),
            ),
        ]);

        let cli_layer = CliLayer::new([("release", "25")]).with_value(
            "include",
            Value::List(vec![Value::from("mod-cli")]),
        );

        let outcome =
            resolve_workspace_config(Some(&cli_layer), Some(&env_layer), Some(&toml_layer));
        let resolved = outcome.resolved.unwrap();
        assert!(resolved.warnings.is_empty(), "{:?}", resolved.warnings);

        // Precedence: CLI > Env > TOML
        assert_eq!(outcome.explicit.release, Some(Release::JAVA_25));
        assert_eq!(
            resolved.origin_key("release").map(|o| o.describe()),
            Some("--release")
        );
        assert_eq!(outcome.explicit.build, Some(BuildToolKind::Gradle));
        assert_eq!(
            resolved.origin_key("build").map(|o| o.describe()),
            Some("JAVA_ANALYZER_BUILD")
        );
        assert_eq!(outcome.explicit.preview, Some(true));
        assert_eq!(outcome.explicit.jdk, Some(PathBuf::from("/opt/jdk-17")));
        assert_eq!(
            resolved.origin_key("jdk").map(|o| o.describe()),
            Some(".java-analyzer.toml")
        );
        assert_eq!(
            outcome.explicit.classpath_command,
            vec!["./gradlew", "printClasspath"]
        );

        // `include` unions across TOML < Env < CLI and deduplicates as `set<string>`
        assert_eq!(
            outcome.explicit.delta.include,
            vec!["mod-toml", "mod-env", "mod-cli"]
        );
        assert_eq!(outcome.explicit.delta.exclude, vec!["legacy-toml"]);
        assert!(outcome.explicit.delta.modules.contains_key("core"));
    }

    #[test]
    fn workspace_settings_spec_kdl_advertises_files_and_props() {
        let kdl = WorkspaceSettings::spec_kdl();
        for needle in [
            "file \"java-analyzer.toml\"",
            "file \".java-analyzer.toml\"",
            "prop \"build\"",
            "prop \"jdk\"",
            "prop \"release\"",
            "prop \"preview\"",
            "prop \"classpath_command\"",
            "prop \"include\"",
            "prop \"exclude\"",
            "prop \"modules\"",
        ] {
            assert!(kdl.contains(needle), "missing `{needle}` in:\n{kdl}");
        }
    }

    #[test]
    fn disallowed_build_choice_and_unknown_key_emit_warnings_without_failing() {
        let toml_layer = TomlConfigLayer::new(
            ".java-analyzer.toml",
            r#"
build = "not-a-tool"
unknown_future_key = "ignored"
release = 21
"#,
        );
        let outcome = resolve_workspace_config(None, None, Some(&toml_layer));
        let resolved = outcome.resolved.unwrap();
        assert_eq!(outcome.explicit.build, None);
        assert_eq!(outcome.explicit.release, Some(Release::JAVA_21));
        assert!(
            resolved
                .warnings
                .iter()
                .any(|w| w.kind == usage::config::WarningKind::NotAllowed),
            "expected NotAllowed warning: {:?}",
            resolved.warnings
        );
        assert!(
            resolved
                .warnings
                .iter()
                .any(|w| w.kind == usage::config::WarningKind::UnknownSetting),
            "expected UnknownSetting warning: {:?}",
            resolved.warnings
        );
    }
}
