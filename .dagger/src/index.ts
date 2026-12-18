/**
 * Dagger CI, conformance corpus, and Linux/VSIX release pipeline for java-analyzer.
 * See docs/specs/0023-dagger-ci-and-release-pipeline.md.
 */
import {
  argument,
  CacheSharingMode,
  dag,
  Directory,
  File,
  func,
  object,
  Secret,
} from "@dagger.io/dagger"
import {
  assembleConformanceReport,
  mergeParserShardDirectory,
  runDiagConformance,
  runExperimentalConformance,
  runParserConformance,
  syncMarkdownReport,
} from "./conformance.js"
import {
  GIT_WORKSPACE_IGNORE,
  REPORT_WORKSPACE_IGNORE,
  WORKSPACE_IGNORE,
} from "./config.js"
import { runWorkspaceCorpus } from "./corpora.js"
import {
  buildAndTestLinuxDist,
  buildReleaseNotes,
  buildVscodeVsix,
} from "./release.js"
import {
  buildReleaseBins,
  buildReleaseBinsDir,
  captureClippyAndTests,
  rustBase,
  rustWorkspace,
  vscodeContainer,
} from "./toolchains.js"

@object()
export class JavaAnalyzer {
  /**
   * Run the full CI verification suite (Rust workspace, Zed extension, and VS Code extension) in parallel.
   */
  @func()
  async ci(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await Promise.all([
      this.rustCheck(source),
      this.zedCheck(source),
      this.vscodeCheck(source),
    ])
  }

  /**
   * Verify manifest version sync, workspace Clippy lints, and all workspace unit/integration tests.
   */
  @func()
  async rustCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await rustWorkspace(source, "ja-target-ci")
      .withExec(["cargo", "run", "-p", "xtask", "--", "release-prep", "--check"])
      .withExec([
        "cargo",
        "clippy",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
      ])
      .withExec(["cargo", "test", "--workspace", "--all-targets"])
      .sync()
  }

  /**
   * Run unit tests for the standalone Zed extension crate (`editors/zed`).
   */
  @func()
  async zedCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await rustBase()
      .withMountedDirectory("/work/editors/zed", source.directory("editors/zed"))
      .withWorkdir("/work/editors/zed")
      .withMountedCache(
        "/work/editors/zed/target",
        dag.cacheVolume("ja-target-zed"),
        { sharing: CacheSharingMode.Locked },
      )
      .withExec(["cargo", "test"])
      .sync()
  }

  /**
   * Compile TypeScript and run unit tests for the VS Code extension (`editors/vscode`).
   */
  @func()
  async vscodeCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await vscodeContainer(source.directory("editors/vscode"))
      .withExec(["npm", "test"])
      .sync()
  }

  /**
   * Build release binaries (`java-analyzer` and `xtask`) once and export them as a directory with executable permissions.
   */
  @func()
  async releaseBins(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<Directory> {
    return buildReleaseBinsDir(source)
  }

  /**
   * Run parser conformance checks against pinned library corpora and optional OpenJDK (`all`, `lts`, `latest`, `none`, or comma/range subsets like `8,17,21..27`) plus `--enable-preview` variants (`auto`, `all`, `none`).
   */
  @func()
  async conformance(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    jdkSpec = "latest",
    previewVariants = "auto",
    includePinned = true,
    xtaskBin?: File,
    githubToken?: Secret,
  ): Promise<Directory> {
    const xtask = xtaskBin ?? (await buildReleaseBins(source)).xtask
    return runParserConformance(
      xtask,
      jdkSpec,
      previewVariants,
      includePinned,
      githubToken,
    )
  }

  /**
   * Run report-only experimental parser conformance against upcoming OpenJDK mainline (`jdk-head`) and Project Valhalla (`valhalla`).
   */
  @func()
  async conformanceExperimental(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    targets = "all",
    githubToken?: Secret,
  ): Promise<Directory> {
    const bins = await buildReleaseBins(source)
    return runExperimentalConformance(bins.xtask, targets, githubToken)
  }

  /**
   * Run diagnostic conformance (`xtask diag-conformance`) against OpenJDK `test/langtools/tools/javac` jtreg fixtures.
   */
  @func()
  async diagConformance(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    phase = "syntax",
    jdkSpec = "latest",
    xtaskBin?: File,
    githubToken?: Secret,
  ): Promise<File> {
    const xtask = xtaskBin ?? (await buildReleaseBins(source)).xtask
    return runDiagConformance(xtask, phase, jdkSpec, githubToken)
  }

  /**
   * Fetch and inspect the 12 real-world Java repositories in parallel, returning `<repo>.json` and `timings.tsv`.
   */
  @func()
  async workspaceCorpus(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    repos = "",
    javaAnalyzerBin?: File,
    githubToken?: Secret,
  ): Promise<Directory> {
    const bin = javaAnalyzerBin ?? (await buildReleaseBins(source)).javaAnalyzer
    return runWorkspaceCorpus(bin, repos, githubToken)
  }

  /**
   * Run workspace Clippy, workspace tests, and diagnostic conformance in parallel, returning `clippy.txt`, `test-output.txt`, and `diagnostics.json`.
   */
  @func()
  async checksAndDiag(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    phase = "syntax",
    jdkSpec = "latest",
    xtaskBin?: File,
    githubToken?: Secret,
  ): Promise<Directory> {
    const xtaskPromise = xtaskBin
      ? Promise.resolve(xtaskBin)
      : buildReleaseBins(source).then((b) => b.xtask)
    const [checks, diagnosticsFile] = await Promise.all([
      captureClippyAndTests(source),
      xtaskPromise.then((xtask) =>
        runDiagConformance(xtask, phase, jdkSpec, githubToken),
      ),
    ])
    return dag
      .directory()
      .withNewFile("clippy.txt", `${checks.clippyStatus}\n`)
      .withFile("test-output.txt", checks.testOutput)
      .withFile("diagnostics.json", diagnosticsFile)
  }

  /**
   * Merge sharded parser conformance JSONs and assemble unified `CONFORMANCE.md` + `verdict.txt` from shard directories.
   */
  @func()
  async assembleReport(
    @argument({ defaultPath: "/", ignore: REPORT_WORKSPACE_IGNORE })
    source: Directory,
    parserShardsDir: Directory,
    workspaceCorpusDir: Directory,
    checksAndDiagDir: Directory,
    strict = false,
    revision = "unknown",
    xtaskBin?: File,
  ): Promise<Directory> {
    const rustSource = source.withoutFile("CONFORMANCE.md")
    const xtask = xtaskBin ?? (await buildReleaseBins(rustSource)).xtask
    const conformanceDir = await mergeParserShardDirectory(xtask, parserShardsDir)
    const rawClippy = (await checksAndDiagDir.file("clippy.txt").contents()).trim()
    const clippyStatus: "pass" | "fail" = rawClippy === "pass" ? "pass" : "fail"
    return assembleConformanceReport({
      xtaskBin: xtask,
      existingRootReport: source.file("CONFORMANCE.md"),
      checks: {
        clippyStatus,
        testOutput: checksAndDiagDir.file("test-output.txt"),
      },
      conformanceDir,
      diagnosticsFile: checksAndDiagDir.file("diagnostics.json"),
      workspaceCorpusDir,
      revision,
      strict,
    })
  }

  /**
   * Run Clippy, workspace tests, OpenJDK conformance, diag-conformance, and workspace-corpus, then assemble `CONFORMANCE.md`.
   */
  @func()
  async conformanceReport(
    @argument({ defaultPath: "/", ignore: REPORT_WORKSPACE_IGNORE })
    source: Directory,
    strict = false,
    revision = "unknown",
    jdkSpec = "all",
    previewVariants = "auto",
    githubToken?: Secret,
  ): Promise<Directory> {
    const rustSource = source.withoutFile("CONFORMANCE.md")
    const bins = await buildReleaseBins(rustSource)

    const [checks, conformanceDir, diagnosticsFile, workspaceCorpusDir] =
      await Promise.all([
        captureClippyAndTests(rustSource),
        runParserConformance(
          bins.xtask,
          jdkSpec,
          previewVariants,
          true,
          githubToken,
        ),
        runDiagConformance(bins.xtask, "syntax", "latest", githubToken),
        runWorkspaceCorpus(bins.javaAnalyzer, "", githubToken),
      ])

    return assembleConformanceReport({
      xtaskBin: bins.xtask,
      existingRootReport: source.file("CONFORMANCE.md"),
      checks,
      conformanceDir,
      diagnosticsFile,
      workspaceCorpusDir,
      revision,
      strict,
    })
  }

  /**
   * Compare a pre-rendered candidate `CONFORMANCE.md` against an existing baseline `CONFORMANCE.md`
   * via `xtask report --from-markdown --update-if-changed`, preserving `existing` when only date,
   * revision, or millisecond timings differ.
   */
  @func()
  async syncConformanceReport(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    candidate: File,
    existing?: File,
    xtaskBin?: File,
  ): Promise<File> {
    const xtask = xtaskBin ?? (await buildReleaseBins(source)).xtask
    return syncMarkdownReport(xtask, candidate, existing)
  }

  /**
   * Build, package, and smoke-test a static Linux `musl` release archive (`*.tar.gz`, `SHA256SUMS`, `BUILD_INFO.json`).
   */
  @func()
  async distLinux(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
    target = "",
    tag = "",
    commit = "",
  ): Promise<Directory> {
    return buildAndTestLinuxDist(source, target, tag, commit)
  }

  /**
   * Compile and package the universal VS Code extension `.vsix`.
   */
  @func()
  packageVscode(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): File {
    return buildVscodeVsix(source)
  }

  /**
   * Verify release manifests (on `v*` tags) and generate `release-notes.md` via `git-cliff`.
   */
  @func()
  async releaseNotes(
    @argument({ defaultPath: "/", ignore: GIT_WORKSPACE_IGNORE })
    source: Directory,
    tag = "nightly",
    commit = "",
    repository = "java-analyzer/java-analyzer",
  ): Promise<File> {
    return buildReleaseNotes(source, tag, commit, repository)
  }
}
