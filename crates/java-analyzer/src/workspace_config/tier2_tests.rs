use crate::test_util::TestDir;
use ide::{LanguageLevel, ModuleDependency, ModuleTarget, Release, RootScope};

use super::*;

#[test]
fn bazel_introspects_module_bazel_and_root_build_bazel() {
    let tmp = TestDir::new();
    tmp.write(".bazelrc", "build --java_language_version=21\n");
    tmp.write(
        "MODULE.bazel",
        r#"
module(name = "demo", version = "0.1.0")
bazel_dep(name = "rules_java", version = "7.12.2")
bazel_dep(name = "rules_jvm_external", version = "6.3")

maven = use_extension("@rules_jvm_external//:extensions.bzl", "maven")
maven.install(
    artifacts = [
        "com.google.guava:guava:33.3.1-jre",
        "org.junit.jupiter:junit-jupiter:5.10.2",
        maven.artifact(
            group = "org.slf4j",
            artifact = "slf4j-api",
            version = "2.0.12",
        ),
    ],
)
"#,
    );
    tmp.write(
        "BUILD.bazel",
        r#"
java_library(
    name = "core",
    srcs = glob(["custom_src/**/*.java"]),
    resources = glob(["assets/**"]),
    deps = [
        "@maven//:com_google_guava_guava",
        "@maven//:org_slf4j_slf4j_api",
    ],
)

java_binary(
    name = "app",
    srcs = ["custom_app/App.java"],
    main_class = "App",
    deps = [":core"],
)

java_test(
    name = "core_test",
    srcs = glob(["custom_test/**/*.java"]),
    deps = [
        ":core",
        "@maven//:org_junit_jupiter_junit_jupiter",
    ],
)
"#,
    );
    tmp.write(
        "custom_src/com/example/Core.java",
        "package com.example;\npublic class Core {}\n",
    );
    tmp.write("custom_app/App.java", "public class App {}\n");
    tmp.write(
        "custom_test/com/example/CoreTest.java",
        "package com.example;\npublic class CoreTest {}\n",
    );
    tmp.write("assets/config.properties", "key=value\n");

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Bazel);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, false)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "custom_src" && s.scope == RootScope::Main),
        "sources: {:?}",
        root_mod.sources
    );
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "custom_app" && s.scope == RootScope::Main),
        "sources: {:?}",
        root_mod.sources
    );
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "custom_test" && s.scope == RootScope::Test),
        "sources: {:?}",
        root_mod.sources
    );
    assert!(
        root_mod.resources.iter().any(|r| r.rel_path == "assets"),
        "resources: {:?}",
        root_mod.resources
    );

    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.slf4j".to_string(),
        artifact: "slf4j-api".to_string(),
        version: "2.0.12".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(
        !root_mod
            .dependencies
            .iter()
            .any(|d| matches!(d, ModuleDependency::Module { target: ModuleTarget::External(t), .. } if t == ":core" || t == "rules_java")),
        "same-package target or bazel_dep must not leak: {:?}",
        root_mod.dependencies
    );
}

#[test]
fn bazel_introspects_subpackage_build_bazel_and_javacopts() {
    let tmp = TestDir::new();
    tmp.write(
        "MODULE.bazel",
        r#"
module(name = "multi", version = "0.1.0")
bazel_dep(name = "rules_java", version = "7.12.2")
"#,
    );
    tmp.write(
        "core/BUILD.bazel",
        r#"
java_library(
    name = "core",
    srcs = glob(["src/main/java/**/*.java"]),
    javacopts = ["--release", "17"],
    visibility = ["//visibility:public"],
)
"#,
    );
    tmp.write(
        "app/BUILD.bazel",
        r#"
java_binary(
    name = "app",
    srcs = ["src/main/java/com/example/app/App.java"],
    main_class = "com.example.app.App",
    deps = ["//core:core"],
)
"#,
    );
    tmp.write(
        "core/src/main/java/com/example/core/Core.java",
        "package com.example.core;\npublic class Core {}\n",
    );
    tmp.write(
        "app/src/main/java/com/example/app/App.java",
        "package com.example.app;\npublic class App {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Bazel);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_17, false)
    );
    assert!(probe.layout.package_mismatches.is_empty());

    let core_mod = probe.layout.module_by_path("core").unwrap();
    let app_mod = probe.layout.module_by_path("app").unwrap();
    assert!(
        app_mod.dependencies.contains(&ModuleDependency::Module {
            target: ModuleTarget::Workspace(core_mod.id),
            scope: RootScope::Main,
            exported: false,
        }),
        "app deps: {:?}",
        app_mod.dependencies
    );
}

#[test]
fn mill_introspects_javac_options_ivy_mvn_deps_and_module_deps() {
    let tmp = TestDir::new();
    tmp.write(
        "build.mill",
        r#"
package build
import mill._, javalib._

object core extends JavaModule {
  def javacOptions = Seq("--release", "21", "--enable-preview")
  def ivyDeps = Agg(
    ivy"com.google.guava:guava:33.3.1-jre"
  )
  def compileIvyDeps = Agg(
    ivy"org.projectlombok:lombok:1.18.34"
  )
}

object app extends JavaModule {
  def javacOptions = Seq("-source", "21")
  def mvnDeps = Seq(
    mvn"org.slf4j:slf4j-api:2.0.12"
  )
  def compileMvnDeps = Seq(
    mvn"com.google.code.findbugs:jsr305:3.0.2"
  )
  def runIvyDeps = Agg(
    ivy"org.postgresql:postgresql:42.7.2"
  )
  def moduleDeps = Seq(core)

  object test extends JavaTests {
    def ivyDeps = Agg(
      ivy"org.junit.jupiter:junit-jupiter:5.10.2"
    )
  }
}
"#,
    );
    tmp.write(
        "core/src/com/example/core/Core.java",
        "package com.example.core;\npublic class Core {}\n",
    );
    tmp.write(
        "app/src/com/example/app/App.java",
        "package com.example.app;\npublic class App {}\n",
    );
    tmp.write(
        "app/test/src/com/example/app/AppTest.java",
        "package com.example.app;\npublic class AppTest {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Mill);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, true)
    );

    let core_mod = probe.layout.module_by_path("core").unwrap();
    let app_mod = probe.layout.module_by_path("app").unwrap();

    assert!(core_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(core_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.projectlombok".to_string(),
        artifact: "lombok".to_string(),
        version: "1.18.34".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));

    assert!(app_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.slf4j".to_string(),
        artifact: "slf4j-api".to_string(),
        version: "2.0.12".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(app_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.code.findbugs".to_string(),
        artifact: "jsr305".to_string(),
        version: "3.0.2".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(app_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(
        app_mod.dependencies.contains(&ModuleDependency::Module {
            target: ModuleTarget::Workspace(core_mod.id),
            scope: RootScope::Main,
            exported: false,
        }),
        "app moduleDeps should resolve core: {:?}",
        app_mod.dependencies
    );
    assert!(
        !app_mod.dependencies.iter().any(|d| matches!(
            d,
            ModuleDependency::Maven { artifact, .. } if artifact == "postgresql"
        )),
        "runIvyDeps must be excluded: {:?}",
        app_mod.dependencies
    );
    assert!(
        app_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "app/test/src" && s.scope == RootScope::Test),
        "app/test/src should belong to app module: {:?}",
        app_mod.sources
    );
}

#[test]
fn mill_build_sc_root_module_extracts_target_and_deps() {
    let tmp = TestDir::new();
    tmp.write(
        "build.sc",
        r#"
import mill._, javalib._

object `build` extends RootModule with JavaModule {
  def javacOptions = Seq("-source", "17", "-target", "17")
  def ivyDeps = Agg(ivy"com.google.code.gson:gson:2.11.0")
}
"#,
    );
    tmp.write(
        "src/com/example/Main.java",
        "package com.example;\npublic class Main {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty());
    assert_eq!(probe.resolved_build, BuildToolKind::Mill);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_17, false)
    );
    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.code.gson".to_string(),
        artifact: "gson".to_string(),
        version: "2.11.0".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
}

#[test]
fn sbt_introspects_javac_options_and_library_dependencies() {
    let tmp = TestDir::new();
    tmp.write(
        "build.sbt",
        r#"
val jacksonVersion = "2.17.1"

javacOptions ++= Seq("--release", "21", "--enable-preview")

libraryDependencies += "com.google.guava" % "guava" % "33.3.1-jre"

libraryDependencies ++= Seq(
  "org.typelevel" %% "cats-core" % "2.12.0",
  "com.fasterxml.jackson.core" % "jackson-databind" % jacksonVersion,
  "jakarta.servlet" % "jakarta.servlet-api" % "6.0.0" % Provided,
  "org.junit.jupiter" % "junit-jupiter" % "5.10.2" % Test,
  "org.postgresql" % "postgresql" % "42.7.2" % Runtime
)

Test / libraryDependencies += "org.mockito" % "mockito-core" % "5.11.0"
"#,
    );
    tmp.write(
        "src/main/java/com/example/App.java",
        "package com.example;\npublic class App {}\n",
    );
    tmp.write(
        "src/test/java/com/example/AppTest.java",
        "package com.example;\npublic class AppTest {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Sbt);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, true)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.typelevel".to_string(),
        artifact: "cats-core".to_string(),
        version: "2.12.0".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.fasterxml.jackson.core".to_string(),
        artifact: "jackson-databind".to_string(),
        version: "2.17.1".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "jakarta.servlet".to_string(),
        artifact: "jakarta.servlet-api".to_string(),
        version: "6.0.0".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.mockito".to_string(),
        artifact: "mockito-core".to_string(),
        version: "5.11.0".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(
        !root_mod.dependencies.iter().any(|d| matches!(
            d,
            ModuleDependency::Maven { artifact, .. } if artifact == "postgresql"
        )),
        "Runtime dependency must be excluded: {:?}",
        root_mod.dependencies
    );
}

#[test]
fn elide_json_introspects_release_roots_and_dependencies() {
    let tmp = TestDir::new();
    tmp.write(
        "elide.json",
        r#"{
  "name": "demo-elide-json",
  "jvm": {
    "target": "21",
    "javac": {
      "flags": ["--enable-preview"]
    }
  },
  "sources": {
    "main": {
      "paths": ["app/src"]
    },
    "test": {
      "paths": ["app/test"]
    }
  },
  "resources": ["app/res"],
  "dependencies": {
    "maven": {
      "packages": ["com.google.guava:guava:33.3.1-jre"],
      "testPackages": ["org.junit.jupiter:junit-jupiter:5.10.2"],
      "runtime": ["org.postgresql:postgresql:42.7.2"]
    }
  }
}"#,
    );
    tmp.write(
        "app/src/com/example/App.java",
        "package com.example;\npublic class App {}\n",
    );
    tmp.write(
        "app/test/com/example/AppTest.java",
        "package com.example;\npublic class AppTest {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Elide);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, true)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "app/src" && s.scope == RootScope::Main)
    );
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "app/test" && s.scope == RootScope::Test)
    );
    assert!(
        root_mod
            .resources
            .iter()
            .any(|r| r.rel_path == "app/res")
    );
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(!root_mod.dependencies.iter().any(|d| matches!(
        d,
        ModuleDependency::Maven { artifact, .. } if artifact == "postgresql"
    )));
}

#[test]
fn elide_yaml_introspects_release_roots_and_dependencies() {
    let tmp = TestDir::new();
    tmp.write(
        "elide.yaml",
        r#"
name: demo-elide-yaml
jvm:
  release: 17
sources:
  main:
    paths:
      - custom/src
  test:
    paths:
      - custom/test
resources:
  - custom/resources
dependencies:
  maven:
    packages:
      - com.google.guava:guava:33.3.1-jre
      - group: org.slf4j
        name: slf4j-api
        version: 2.0.12
    testPackages:
      - org.junit.jupiter:junit-jupiter:5.10.2
    runtime:
      - org.postgresql:postgresql:42.7.2
"#,
    );
    tmp.write(
        "custom/src/com/example/App.java",
        "package com.example;\npublic class App {}\n",
    );
    tmp.write(
        "custom/test/com/example/AppTest.java",
        "package com.example;\npublic class AppTest {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Elide);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_17, false)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "custom/src" && s.scope == RootScope::Main)
    );
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "custom/test" && s.scope == RootScope::Test)
    );
    assert!(
        root_mod
            .resources
            .iter()
            .any(|r| r.rel_path == "custom/resources")
    );
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.slf4j".to_string(),
        artifact: "slf4j-api".to_string(),
        version: "2.0.12".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));
    assert!(!root_mod.dependencies.iter().any(|d| matches!(
        d,
        ModuleDependency::Maven { artifact, .. } if artifact == "postgresql"
    )));
}

#[test]
fn elide_pkl_introspects_release_roots_and_dependencies_and_handles_invalid_gracefully() {
    let tmp = TestDir::new();
    tmp.write(
        "elide.pkl",
        r#"
amends "elide:project.pkl"

name = "demo-elide-pkl"

jvm {
  target = "21"
}

sources {
  main {
    paths {
      "src/custom"
    }
  }
  test {
    paths = new Listing {
      "test/custom"
    }
  }
}

resources {
  "assets"
}

dependencies {
  maven {
    packages {
      "com.google.guava:guava:33.3.1-jre"
      new {
        group = "org.slf4j"
        name = "slf4j-api"
        version = "2.0.12"
      }
    }
    testPackages {
      "org.junit.jupiter:junit-jupiter:5.10.2"
    }
  }
}
"#,
    );
    tmp.write(
        "src/custom/com/example/App.java",
        "package com.example;\npublic class App {}\n",
    );
    tmp.write(
        "test/custom/com/example/AppTest.java",
        "package com.example;\npublic class AppTest {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::Elide);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, false)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "src/custom" && s.scope == RootScope::Main)
    );
    assert!(
        root_mod
            .sources
            .iter()
            .any(|s| s.rel_path == "test/custom" && s.scope == RootScope::Test)
    );
    assert!(root_mod.resources.iter().any(|r| r.rel_path == "assets"));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.slf4j".to_string(),
        artifact: "slf4j-api".to_string(),
        version: "2.0.12".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.junit.jupiter".to_string(),
        artifact: "junit-jupiter".to_string(),
        version: "5.10.2".to_string(),
        classifier: None,
        scope: RootScope::Test,
    }));

    // Malformed elide.json degrades gracefully without panicking.
    let bad = TestDir::new();
    bad.write("elide.json", "{ not valid json");
    bad.write("Main.java", "class Main {}\n");
    let bad_probe = probe_workspace(bad.path());
    assert_eq!(bad_probe.resolved_build, BuildToolKind::Elide);
}

#[test]
fn jbang_properties_introspects_release_javac_options_and_deps() {
    let tmp = TestDir::new();
    tmp.write(
        "jbang.properties",
        r#"
# Project-level JBang config
java=21+
javac-options=--enable-preview
deps=org.slf4j:slf4j-api:2.0.12
"#,
    );
    tmp.write(
        "Hello.java",
        "//DEPS com.google.guava:guava:33.3.1-jre\nvoid main() {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty(), "conflicts: {:?}", probe.conflicts);
    assert_eq!(probe.resolved_build, BuildToolKind::JBang);
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, true)
    );

    let root_mod = probe.layout.module_by_path(".").unwrap();
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "org.slf4j".to_string(),
        artifact: "slf4j-api".to_string(),
        version: "2.0.12".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
    assert!(root_mod.dependencies.contains(&ModuleDependency::Maven {
        group: "com.google.guava".to_string(),
        artifact: "guava".to_string(),
        version: "33.3.1-jre".to_string(),
        classifier: None,
        scope: RootScope::Main,
    }));
}

#[test]
fn jbang_java_and_javac_options_directives_set_project_and_file_level() {
    // Standalone JBang script without jbang.properties keeps BuildToolKind::None
    let tmp = TestDir::new();
    tmp.write(
        "Script.java",
        "//JAVA 21+\n//JAVAC_OPTIONS --enable-preview\n//DEPS com.google.guava:guava:33.3.1-jre\nvoid main() {}\n",
    );

    let probe = probe_workspace(tmp.path());
    assert!(probe.conflicts.is_empty());
    assert_eq!(probe.resolved_build, BuildToolKind::None);
    assert_eq!(
        probe.inferred_level,
        Some(LanguageLevel::new(Release::JAVA_21, true))
    );
    assert_eq!(
        probe.resolved_level,
        LanguageLevel::new(Release::JAVA_21, true)
    );
    let fid = probe.file_paths["Script.java"];
    assert_eq!(
        probe.layout.file_levels.get(&fid),
        Some(&LanguageLevel::new(Release::JAVA_21, true))
    );
    assert_eq!(
        probe.language_level_for_path(&tmp.path().join("Script.java")),
        LanguageLevel::new(Release::JAVA_21, true)
    );

    // With jbang.properties setting only javac-options and Script.java declaring //JAVA 17
    let tmp2 = TestDir::new();
    tmp2.write("jbang.properties", "javac-options=--enable-preview\n");
    tmp2.write("Script.java", "//JAVA 17\npublic class Script {}\n");

    let probe2 = probe_workspace(tmp2.path());
    assert_eq!(probe2.resolved_build, BuildToolKind::JBang);
    assert_eq!(
        probe2.resolved_level,
        LanguageLevel::new(Release::JAVA_17, true)
    );
}
