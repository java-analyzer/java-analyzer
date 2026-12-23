/**
 * Individual conformance evaluation, inspection, merge, and report assembly jobs.
 */
import { dag, Directory, File, Secret } from "@dagger.io/dagger"
import { detectArchiveTopLines, fetchArchive } from "../utils/archive.js"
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
export function evaluatePinnedCorpora(xtaskBin: File, githubToken?: Secret): File {
  let container = xtaskContainer(xtaskBin)

  const unpackLines: string[] = ["mkdir -p /stage /out"]
  const validArgs: string[] = []
  for (const corpus of PINNED_CORPORA) {
    const archivePath = `/tmp/archive-${corpus.id}.tar.gz`
    container = container.withMountedFile(
      archivePath,
      fetchArchive(corpus.url, githubToken),
    )
    unpackLines.push(
      `mkdir -p "/stage/${corpus.id}-tmp"`,
      ...detectArchiveTopLines(archivePath, corpus.id),
      `tar -xzf "${archivePath}" -C "/stage/${corpus.id}-tmp" "$top/${corpus.subdir}"`,
      `mv "/stage/${corpus.id}-tmp/$top/${corpus.subdir}" "/stage/${corpus.id}"`,
      `rm -rf "/stage/${corpus.id}-tmp"`,
    )
    validArgs.push(`--valid "${corpus.id}=/stage/${corpus.id}"`)
  }

  const script = [
    ...unpackLines,
    `/usr/local/bin/xtask conformance ${validArgs.join(" ")} --out /out`,
    "rm -rf /stage",
  ].join("\n")

  return container.withExec(["sh", "-ec", script]).file("/out/report.json")
}

/**
 * Evaluates parser conformance against a single OpenJDK release tag and optional preview jtreg suite.
 */
export function evaluateJdkRelease(
  xtaskBin: File,
  entry: JdkReleaseEntry,
  includePreview: boolean,
  githubToken?: Secret,
): Promise<File> {
  const archiveUrl = `https://github.com/${entry.repo}/archive/refs/tags/${entry.tag}.tar.gz`
  const previewSubdir = includePreview ? entry.langtoolsSubdir : undefined
  const extractPaths = (
    previewSubdir ? [...entry.srcSubdirs, previewSubdir] : [...entry.srcSubdirs]
  ).map((sub) => `"$top/${sub}"`)

  const srcMoveLines =
    entry.srcSubdirs.length === 1
      ? [`mv "/stage/$top/${entry.srcSubdirs[0]}" /stage/jdk-src`]
      : entry.srcSubdirs.flatMap((sub) => [
          `mkdir -p "$(dirname "/stage/jdk-src/${sub}")"`,
          `mv "/stage/$top/${sub}" "/stage/jdk-src/${sub}"`,
        ])

  const previewMoveLines = previewSubdir
    ? [`mv "/stage/$top/${previewSubdir}" /stage/jdk-preview`]
    : []

  const previewFlag = previewSubdir
    ? ` --preview-jtreg "jdk-${entry.release}-preview=/stage/jdk-preview@${entry.release}+preview"`
    : ""

  const script = [
    "mkdir -p /stage /out",
    ...detectArchiveTopLines("/tmp/archive.tar.gz", `jdk-${entry.release}`),
    `tar -xzf /tmp/archive.tar.gz -C /stage ${extractPaths.join(" ")}`,
    ...srcMoveLines,
    ...previewMoveLines,
    `/usr/local/bin/xtask conformance --valid "jdk-${entry.release}=/stage/jdk-src@${entry.release}"${previewFlag} --out /out`,
    "rm -rf /stage",
  ].join("\n")

  return xtaskContainer(xtaskBin)
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", script])
    .file("/out/report.json")
    .sync()
}

/**
 * Evaluates parser conformance against a single experimental OpenJDK branch target (`jdk-head`, `valhalla`).
 */
export function evaluateExperimentalTarget(
  xtaskBin: File,
  target: ExperimentalTarget,
  sha?: string,
  githubToken?: Secret,
): Promise<File> {
  const archiveUrl = sha
    ? `https://github.com/${target.slug}/archive/${sha}.tar.gz`
    : `https://github.com/${target.slug}/archive/refs/heads/${target.branch}.tar.gz`

  const script = [
    "mkdir -p /stage /out",
    ...detectArchiveTopLines("/tmp/archive.tar.gz", target.id),
    `tar -xzf /tmp/archive.tar.gz -C /stage "$top/${target.srcSubdir}" "$top/${target.previewJtregSubdir}"`,
    `mv "/stage/$top/${target.srcSubdir}" /stage/src`,
    `mv "/stage/$top/${target.previewJtregSubdir}" /stage/preview`,
    `/usr/local/bin/xtask conformance --valid "${target.id}-src=/stage/src@${target.release}+preview" --preview-jtreg "${target.id}-preview=/stage/preview@${target.release}+preview" --out /out`,
    "rm -rf /stage",
  ].join("\n")

  return xtaskContainer(xtaskBin)
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", script])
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
  githubToken?: Secret,
): File {
  const jdkTag = resolveJdkTag(jdkSpec)
  const entry = JDK_RELEASES.find((r) => r.tag === jdkTag)
  const repo = entry?.repo ?? "openjdk/jdk"
  const archiveUrl = `https://github.com/${repo}/archive/refs/tags/${jdkTag}.tar.gz`
  const subdir = "test/langtools/tools/javac"
  const selectedPhase = phase.trim() || "syntax"

  const script = [
    "mkdir -p /stage /out",
    ...detectArchiveTopLines("/tmp/archive.tar.gz", jdkTag),
    `tar -xzf /tmp/archive.tar.gz -C /stage "$top/${subdir}"`,
    `mv "/stage/$top/${subdir}" /stage/langtools`,
    '/usr/local/bin/xtask diag-conformance --phase "$1" --corpus-dir /stage/langtools --out /out/diagnostics.json',
    "rm -rf /stage",
  ].join("\n")

  return xtaskContainer(xtaskBin)
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", script, "--", selectedPhase])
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
  githubToken?: Secret,
): Promise<WorkspaceRepoInspection> {
  const archiveUrl = sha
    ? `https://github.com/${repo.slug}/archive/${sha}.tar.gz`
    : `https://github.com/${repo.slug}/archive/HEAD.tar.gz`

  const inspectScript = [
    "mkdir -p /stage /out",
    "tar -xzf /tmp/archive.tar.gz -C /stage",
    'repo_dir="$(find /stage -mindepth 1 -maxdepth 1 -type d | head -n 1)"',
    'if [ -z "$repo_dir" ]; then echo "failed to find extracted repository directory" >&2; exit 1; fi',
    'start_ms="$(date +%s%3N)"',
    '/usr/local/bin/java-analyzer inspect --json --show-errors "$repo_dir" > /out/inspect.json',
    'end_ms="$(date +%s%3N)"',
    'printf \'%s\' "$((end_ms - start_ms))" > /out/elapsed.ms',
    "rm -rf /stage",
  ].join("\n")

  const outDir = await javaAnalyzerContainer(javaAnalyzerBin)
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", inspectScript])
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
