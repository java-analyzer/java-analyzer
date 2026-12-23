/**
 * Dagger CI, conformance corpus, and Linux/VSIX release module entrypoint.
 * Organized into:
 * - `pipelines/`: high-level multi-step workflows
 * - `jobs/`: individual pipeline nodes (build, check, conformance, release actions)
 * - `utils/`: shared config, container builders, archive/GitHub helpers, and selectors
 *
 * See docs/specs/0023-dagger-ci-and-release-pipeline.md.
 */
import {
  argument,
  Directory,
  File,
  func,
  object,
  Secret,
} from "@dagger.io/dagger"
import {
  buildReleaseBinsDir,
  resolveJavaAnalyzerBin,
  resolveXtaskBin,
} from "./jobs/build.js"
import { runRustCheck, runVscodeCheck, runZedCheck } from "./jobs/checks.js"
import { runDiagConformance, syncMarkdownReport } from "./jobs/conformance.js"
import { buildVscodeVsix } from "./jobs/release.js"
import { runCiPipeline } from "./pipelines/ci.js"
import {
  runAssembleReportPipeline,
  runChecksAndDiagPipeline,
  runConformanceReportPipeline,
  runExperimentalConformancePipeline,
  runParserConformancePipeline,
  runWorkspaceCorpusPipeline,
} from "./pipelines/conformance.js"
import {
  runDistLinuxPipeline,
  runReleaseNotesPipeline,
} from "./pipelines/release.js"
import {
  GIT_WORKSPACE_IGNORE,
  REPORT_WORKSPACE_IGNORE,
  WORKSPACE_IGNORE,
} from "./utils/config.js"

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
    await runCiPipeline(source)
  }

  /**
   * Verify manifest version sync, workspace Clippy lints, and all workspace unit/integration tests.
   */
  @func()
  async rustCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await runRustCheck(source)
  }

  /**
   * Run unit tests for the standalone Zed extension crate (`editors/zed`).
   */
  @func()
  async zedCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await runZedCheck(source)
  }

  /**
   * Compile TypeScript and run unit tests for the VS Code extension (`editors/vscode`).
   */
  @func()
  async vscodeCheck(
    @argument({ defaultPath: "/", ignore: WORKSPACE_IGNORE })
    source: Directory,
  ): Promise<void> {
    await runVscodeCheck(source)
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
    const xtask = await resolveXtaskBin(source, xtaskBin)
    return runParserConformancePipeline(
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
    const xtask = await resolveXtaskBin(source)
    return runExperimentalConformancePipeline(xtask, targets, githubToken)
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
    const xtask = await resolveXtaskBin(source, xtaskBin)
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
    const bin = await resolveJavaAnalyzerBin(source, javaAnalyzerBin)
    return runWorkspaceCorpusPipeline(bin, repos, githubToken)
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
    return runChecksAndDiagPipeline(source, phase, jdkSpec, xtaskBin, githubToken)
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
    return runAssembleReportPipeline({
      source,
      parserShardsDir,
      workspaceCorpusDir,
      checksAndDiagDir,
      strict,
      revision,
      xtaskBin,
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
    return runConformanceReportPipeline({
      source,
      strict,
      revision,
      jdkSpec,
      previewVariants,
      githubToken,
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
    const xtask = await resolveXtaskBin(source, xtaskBin)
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
    return runDistLinuxPipeline(source, target, tag, commit)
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
    return runReleaseNotesPipeline(source, tag, commit, repository)
  }
}
