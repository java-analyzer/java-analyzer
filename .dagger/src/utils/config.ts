/**
 * Shared container image constants, source filter patterns, and corpus manifests.
 */

export const IMAGES = {
  rust: "rust:1-bookworm",
  debianSlim: "debian:bookworm-slim",
  node: "node:22-bookworm-slim",
  alpine: "alpine:3.21",
  gitCliff: "ghcr.io/orhun/git-cliff:2",
} as const

/**
 * Excludes build outputs, VCS metadata, editor build artifacts, and docs/CI files
 * that do not affect Rust compilation or manifest checks.
 */
export const WORKSPACE_IGNORE = [
  "target",
  ".jj",
  ".git",
  ".dagger",
  ".github",
  "docs",
  "CONFORMANCE.md",
  "BENCHMARKS.md",
  "editors/vscode/node_modules",
  "editors/vscode/out",
  "editors/vscode/*.vsix",
  "editors/zed/target",
  "**/.DS_Store",
]

/**
 * Preserves `CONFORMANCE.md` so `conformanceReport` can compare against the
 * currently tracked report via `xtask report --update-if-changed`.
 */
export const REPORT_WORKSPACE_IGNORE = [
  "target",
  ".jj",
  ".git",
  ".dagger",
  ".github",
  "docs",
  "BENCHMARKS.md",
  "editors/vscode/node_modules",
  "editors/vscode/out",
  "editors/vscode/*.vsix",
  "editors/zed/target",
  "**/.DS_Store",
]

/**
 * Preserves `.git` so `git-cliff` can inspect tags and commit history.
 */
export const GIT_WORKSPACE_IGNORE = [
  "target",
  ".jj",
  ".dagger",
  ".github",
  "docs",
  "CONFORMANCE.md",
  "BENCHMARKS.md",
  "editors/vscode/node_modules",
  "editors/vscode/out",
  "editors/vscode/*.vsix",
  "editors/zed/target",
  "**/.DS_Store",
]

export interface PinnedCorpus {
  readonly id: string
  readonly url: string
  readonly subdir: string
}

export const PINNED_CORPORA: readonly PinnedCorpus[] = [
  {
    id: "commons-lang",
    url: "https://github.com/apache/commons-lang/archive/refs/tags/rel/commons-lang-3.17.0.tar.gz",
    subdir: "src/main/java",
  },
  {
    id: "google-java-format",
    url: "https://github.com/google/google-java-format/archive/refs/tags/v1.24.0.tar.gz",
    subdir: "core/src/main/java",
  },
  {
    id: "guava",
    url: "https://github.com/google/guava/archive/refs/tags/v33.4.0.tar.gz",
    subdir: "guava/src",
  },
  {
    id: "jackson-core",
    url: "https://github.com/FasterXML/jackson-core/archive/refs/tags/jackson-core-2.18.2.tar.gz",
    subdir: "src/main/java",
  },
]

export interface WorkspaceRepo {
  readonly id: string
  readonly slug: string
}

export const WORKSPACE_REPOS: readonly WorkspaceRepo[] = [
  { id: "commons-lang", slug: "apache/commons-lang" },
  { id: "gson", slug: "google/gson" },
  { id: "junit-framework", slug: "junit-team/junit-framework" },
  { id: "ant-ivy", slug: "apache/ant-ivy" },
  { id: "ant", slug: "apache/ant" },
  { id: "tomcat", slug: "apache/tomcat" },
  { id: "bach", slug: "sormuras/bach" },
  { id: "jbang-catalog", slug: "jbangdev/jbang-catalog" },
  { id: "checkstyle", slug: "checkstyle/checkstyle" },
  { id: "jackson-core", slug: "FasterXML/jackson-core" },
  { id: "error-prone", slug: "google/error-prone" },
  { id: "jfx", slug: "openjdk/jfx" },
]

export interface JdkReleaseEntry {
  readonly release: number
  readonly lts: boolean
  readonly repo: string
  readonly tag: string
  readonly srcSubdirs: readonly string[]
  readonly langtoolsSubdir?: string
}

export const JDK_RELEASES: readonly JdkReleaseEntry[] = [
  {
    release: 8,
    lts: true,
    repo: "openjdk/jdk8u",
    tag: "jdk8u442-ga",
    srcSubdirs: ["jdk/src/share/classes", "langtools/src/share/classes"],
  },
  {
    release: 9,
    lts: false,
    repo: "openjdk/jdk",
    tag: "jdk-9+181",
    srcSubdirs: ["jdk/src", "langtools/src"],
  },
  {
    release: 10,
    lts: false,
    repo: "openjdk/jdk",
    tag: "jdk-10+46",
    srcSubdirs: ["src"],
  },
  {
    release: 11,
    lts: true,
    repo: "openjdk/jdk",
    tag: "jdk-11-ga",
    srcSubdirs: ["src"],
  },
  ...Array.from({ length: 27 - 12 + 1 }, (_, i): JdkReleaseEntry => {
    const release = 12 + i
    return {
      release,
      lts: release === 17 || release === 21 || release === 25,
      repo: "openjdk/jdk",
      tag: `jdk-${release}-ga`,
      srcSubdirs: ["src"],
      langtoolsSubdir: "test/langtools/tools/javac",
    }
  }),
]

export interface ExperimentalTarget {
  readonly id: string
  readonly slug: string
  readonly branch: string
  readonly release: number
  readonly srcSubdir: string
  readonly previewJtregSubdir: string
}

export const EXPERIMENTAL_TARGETS: readonly ExperimentalTarget[] = [
  {
    id: "jdk-head",
    slug: "openjdk/jdk",
    branch: "master",
    release: 27,
    srcSubdir: "src",
    previewJtregSubdir: "test/langtools/tools/javac",
  },
  {
    id: "valhalla",
    slug: "openjdk/valhalla",
    branch: "lworld",
    release: 27,
    srcSubdir: "src",
    previewJtregSubdir: "test/langtools/tools/javac/valhalla",
  },
]
