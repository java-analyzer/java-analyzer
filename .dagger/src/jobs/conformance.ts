/**
 * Individual conformance evaluation, inspection, merge, and report assembly jobs.
 */
import { dag, Directory, File, Secret } from "@dagger.io/dagger"
import { fetchGithubTree } from "../utils/archive.js"
import {
  ExperimentalTarget,
  JDK_RELEASES,
  JdkReleaseEntry,
  PINNED_CORPORA,
  WorkspaceRepo,
} from "../utils/config.js"
import { javaAnalyzerContainer, xtaskContainer } from "../utils/containers.js"
import { resolveJdkTag } from "../utils/selectors.js"
import { WorkspaceChecks } from "./checks.js"

/**
 * Evaluates parser conformance against all pinned library corpora.
 */
export function evaluatePinnedCorpora(xtaskBin: File, _githubToken?: Secret): File {
  let container = xtaskContainer(xtaskBin)

  const validArgs: string[] = []
  for (const corpus of PINNED_CORPORA) {
    const tree = fetchGithubTree(corpus.slug, `refs/tags/${corpus.tag}`, [
      corpus.subdir,
    ])
    container = container.withMountedDirectory(
      `/stage/${corpus.id}`,
      tree.directory(corpus.subdir),
    )
    validArgs.push("--valid", `${corpus.id}=/stage/${corpus.id}`)
  }

  return container
    .withExec(["/usr/local/bin/xtask", "conformance", ...validArgs, "--out", "/out"])
    .file("/out/report.json")
}

/**
 * Evaluates parser conformance against a single OpenJDK release tag and optional preview jtreg suite.
 */
export function evaluateJdkRelease(
  xtaskBin: File,
  entry: JdkReleaseEntry,
  includePreview: boolean,
  _githubToken?: Secret,
): Promise<File> {
  const previewSubdir = includePreview ? entry.langtoolsSubdir : undefined
  const subdirs = previewSubdir
    ? [...entry.srcSubdirs, previewSubdir]
    : [...entry.srcSubdirs]
  const tree = fetchGithubTree(entry.repo, `refs/tags/${entry.tag}`, subdirs)
  const srcDir =
    entry.srcSubdirs.length === 1
      ? tree.directory(entry.srcSubdirs[0])
      : previewSubdir
        ? tree.withoutDirectory(previewSubdir)
        : tree

  let container = xtaskContainer(xtaskBin).withMountedDirectory(
    "/stage/jdk-src",
    srcDir,
  )
  const args = [
    "/usr/local/bin/xtask",
    "conformance",
    "--valid",
    `jdk-${entry.release}=/stage/jdk-src@${entry.release}`,
  ]
  if (previewSubdir) {
    container = container.withMountedDirectory(
      "/stage/jdk-preview",
      tree.directory(previewSubdir),
    )
    args.push(
      "--preview-jtreg",
      `jdk-${entry.release}-preview=/stage/jdk-preview@${entry.release}+preview`,
    )
  }
  args.push("--out", "/out")

  return container.withExec(args).file("/out/report.json").sync()
}

/**
 * Evaluates parser conformance against a single experimental OpenJDK branch target (`jdk-head`, `valhalla`).
 */
export function evaluateExperimentalTarget(
  xtaskBin: File,
  target: ExperimentalTarget,
  sha?: string,
  _githubToken?: Secret,
): Promise<File> {
  const gitRef = sha ?? `refs/heads/${target.branch}`
  const tree = fetchGithubTree(target.slug, gitRef, [
    target.srcSubdir,
    target.previewJtregSubdir,
  ])

  return xtaskContainer(xtaskBin)
    .withMountedDirectory("/stage/src", tree.directory(target.srcSubdir))
    .withMountedDirectory(
      "/stage/preview",
      tree.directory(target.previewJtregSubdir),
    )
    .withExec([
      "/usr/local/bin/xtask",
      "conformance",
      "--valid",
      `${target.id}-src=/stage/src@${target.release}+preview`,
      "--preview-jtreg",
      `${target.id}-preview=/stage/preview@${target.release}+preview`,
      "--out",
      "/out",
    ])
    .file("/out/report.json")
    .sync()
}

/**
 * Merges individual parser conformance `report.json` shards via `xtask conformance --merge`.
 */
export function mergeReportShards(
  xtaskBin: File,
  shards: readonly { id: string; file: File }[],
  outDir: string,
): Directory {
  let merger = xtaskContainer(xtaskBin)

  const mergeArgs: string[] = []
  for (const shard of shards) {
    const mountPath = `/in/${shard.id}.json`
    merger = merger.withMountedFile(mountPath, shard.file)
    mergeArgs.push("--merge", mountPath)
  }

  return merger
    .withExec([
      "/usr/local/bin/xtask",
      "conformance",
      ...mergeArgs,
      "--out",
      outDir,
    ])
    .directory(outDir)
}

/**
 * Reads sorted `*.json` shard files from `parserShardsDir` and merges them into `/out/conformance`.
 */
export async function mergeParserShardDirectory(
  xtaskBin: File,
  parserShardsDir: Directory,
): Promise<Directory> {
  const entries = (await parserShardsDir.entries())
    .filter((name) => name.endsWith(".json"))
    .sort()
  if (entries.length === 0) {
    throw new Error("No *.json parser conformance shards found in parserShardsDir")
  }
  const shards = entries.map((name, idx) => ({
    id: `shard-${String(idx + 1).padStart(2, "0")}-${name.replace(/\.json$/, "")}`,
    file: parserShardsDir.file(name),
  }))
  return mergeReportShards(xtaskBin, shards, "/out/conformance")
}

/**
 * Runs diagnostic conformance (`xtask diag-conformance`) against OpenJDK langtools jtreg fixtures.
 */
export function runDiagConformance(
  xtaskBin: File,
  phase: string,
  jdkSpec: string,
  _githubToken?: Secret,
): File {
  const jdkTag = resolveJdkTag(jdkSpec)
  const entry = JDK_RELEASES.find((r) => r.tag === jdkTag)
  const repo = entry?.repo ?? "openjdk/jdk"
  const subdir = "test/langtools/tools/javac"
  const selectedPhase = phase.trim() || "syntax"
  const tree = fetchGithubTree(repo, `refs/tags/${jdkTag}`, [subdir])

  return xtaskContainer(xtaskBin)
    .withMountedDirectory("/stage/langtools", tree.directory(subdir))
    .withExec([
      "/usr/local/bin/xtask",
      "diag-conformance",
      "--phase",
      selectedPhase,
      "--corpus-dir",
      "/stage/langtools",
      "--out",
      "/out/diagnostics.json",
    ])
    .file("/out/diagnostics.json")
}

export interface WorkspaceRepoInspection {
  readonly id: string
  readonly jsonFile: File
  readonly elapsedMs: string
}

/**
 * Fetches and inspects a single workspace-corpus Java repository, returning its JSON output and elapsed time.
 */
export async function inspectWorkspaceRepo(
  javaAnalyzerBin: File,
  repo: WorkspaceRepo,
  sha?: string,
  _githubToken?: Secret,
): Promise<WorkspaceRepoInspection> {
  const tree = fetchGithubTree(repo.slug, sha ?? "HEAD")
  const repoDir = `/stage/${repo.id}`

  const inspectScript = [
    "mkdir -p /out",
    'start_ms="$(date +%s%3N)"',
    '/usr/local/bin/java-analyzer inspect --json --show-errors "$1" > /out/inspect.json',
    'end_ms="$(date +%s%3N)"',
    'printf \'%s\' "$((end_ms - start_ms))" > /out/elapsed.ms',
  ].join("\n")

  const outDir = await javaAnalyzerContainer(javaAnalyzerBin)
    .withMountedDirectory(repoDir, tree)
    .withExec(["sh", "-ec", inspectScript, "--", repoDir])
    .directory("/out")
    .sync()

  const elapsedMs = (await outDir.file("elapsed.ms").contents()).trim()
  return {
    id: repo.id,
    jsonFile: outDir.file("inspect.json"),
    elapsedMs,
  }
}

export interface AssembleReportInput {
  readonly xtaskBin: File
  readonly existingRootReport: File
  readonly checks: WorkspaceChecks
  readonly conformanceDir: Directory
  readonly diagnosticsFile: File
  readonly workspaceCorpusDir: Directory
  readonly revision: string
  readonly strict: boolean
}

/**
 * Renders `CONFORMANCE.md`, repo-root incremental report, and strict `verdict.txt` from shard outputs.
 */
export function assembleConformanceReport(input: AssembleReportInput): Directory {
  const rev = input.revision.trim() || "unknown"
  const reportJson = input.conformanceDir.file("report.json")

  const baseContainer = xtaskContainer(input.xtaskBin)
    .withMountedFile("/in/report.json", reportJson)
    .withMountedFile("/in/diagnostics.json", input.diagnosticsFile)
    .withMountedDirectory("/in/workspace-corpus", input.workspaceCorpusDir)
    .withMountedFile("/in/test-output.txt", input.checks.testOutput)

  const commonArgs = [
    "report",
    "--conformance",
    "/in/report.json",
    "--diag-conformance",
    "/in/diagnostics.json",
    "--workspace-corpus",
    "/in/workspace-corpus",
    "--test-output",
    "/in/test-output.txt",
    "--clippy-status",
    input.checks.clippyStatus,
    "--revision",
    rev,
  ]

  const freshReport = baseContainer
    .withExec([
      "/usr/local/bin/xtask",
      ...commonArgs,
      "--out",
      "/out/CONFORMANCE.md",
      ...(input.strict ? ["--strict"] : []),
    ])
    .file("/out/CONFORMANCE.md")

  const repoRootReport = baseContainer
    .withFile("/out/CONFORMANCE.md", input.existingRootReport)
    .withExec([
      "/usr/local/bin/xtask",
      ...commonArgs,
      "--out",
      "/out/CONFORMANCE.md",
      "--update-if-changed",
    ])
    .file("/out/CONFORMANCE.md")

  const verdictFile = baseContainer
    .withExec([
      "sh",
      "-ec",
      'mkdir -p /out && if "$@"; then printf "pass\\n" > /out/verdict.txt; else printf "fail\\n" > /out/verdict.txt; fi',
      "--",
      "/usr/local/bin/xtask",
      ...commonArgs,
      "--out",
      "/tmp/strict-check.md",
      "--strict",
    ])
    .file("/out/verdict.txt")

  return dag
    .directory()
    .withFile("CONFORMANCE.md", freshReport)
    .withFile("repo-root/CONFORMANCE.md", repoRootReport)
    .withFile("report.json", reportJson)
    .withFile("diagnostics.json", input.diagnosticsFile)
    .withDirectory("workspace-corpus", input.workspaceCorpusDir)
    .withFile("verdict.txt", verdictFile)
}

/**
 * Compares a candidate `CONFORMANCE.md` against an existing baseline via `xtask report --update-if-changed`.
 */
export function syncMarkdownReport(
  xtaskBin: File,
  candidate: File,
  existing?: File,
): File {
  let container = xtaskContainer(xtaskBin).withMountedFile("/in/candidate.md", candidate)

  if (existing) {
    container = container.withFile("/out/CONFORMANCE.md", existing)
  }

  return container
    .withExec([
      "/usr/local/bin/xtask",
      "report",
      "--from-markdown",
      "/in/candidate.md",
      "--out",
      "/out/CONFORMANCE.md",
      "--update-if-changed",
    ])
    .file("/out/CONFORMANCE.md")
}
