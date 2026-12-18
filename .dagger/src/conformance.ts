/**
 * Parser conformance, diagnostic conformance, and unified CONFORMANCE.md assembly.
 */
import { dag, Directory, File, Secret } from "@dagger.io/dagger"
import {
  IMAGES,
  JDK_RELEASES,
  JdkReleaseEntry,
  PINNED_CORPORA,
} from "./config.js"
import {
  detectArchiveTopLines,
  fetchArchive,
  mapWithConcurrency,
  parseJdkSelector,
  resolveGithubBranchShas,
  resolveJdkTag,
  selectExperimentalTargets,
} from "./corpora.js"
import { WorkspaceChecks } from "./toolchains.js"

const PREVIEW_VARIANT_MODES = new Set(["auto", "all", "none"])

function evaluatePinnedCorpora(xtaskBin: File, githubToken?: Secret): File {
  let container = dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })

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

function evaluateJdkRelease(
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

  return dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", script])
    .file("/out/report.json")
    .sync()
}

function mergeReportShards(
  xtaskBin: File,
  shards: readonly { id: string; file: File }[],
  outDir: string,
): Directory {
  let merger = dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })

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

export async function runParserConformance(
  xtaskBin: File,
  jdkSpec: string,
  previewVariants = "auto",
  includePinned = true,
  githubToken?: Secret,
): Promise<Directory> {
  const previewMode = previewVariants.trim() || "auto"
  if (!PREVIEW_VARIANT_MODES.has(previewMode)) {
    throw new Error(
      `Invalid previewVariants '${previewVariants}'; expected 'auto', 'all', or 'none'`,
    )
  }

  const entries = parseJdkSelector(jdkSpec, "latest")
  const pinnedPromise = includePinned
    ? evaluatePinnedCorpora(xtaskBin, githubToken).sync()
    : undefined
  const jdkShards = await mapWithConcurrency(entries, 2, async (entry) => {
    const includePreview =
      previewMode !== "none" &&
      Boolean(entry.langtoolsSubdir) &&
      (previewMode === "all" || entry.release >= 12)
    const file = await evaluateJdkRelease(
      xtaskBin,
      entry,
      includePreview,
      githubToken,
    )
    return { id: `jdk-${entry.release}`, file }
  })
  const shards = pinnedPromise
    ? [{ id: "libs", file: await pinnedPromise }, ...jdkShards]
    : jdkShards

  return mergeReportShards(xtaskBin, shards, "/out/conformance")
}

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

export async function runExperimentalConformance(
  xtaskBin: File,
  targetsSpec: string,
  githubToken?: Secret,
): Promise<Directory> {
  const targets = selectExperimentalTargets(targetsSpec)
  const shas = await resolveGithubBranchShas(targets)

  const targetShards = await mapWithConcurrency(targets, 4, async (t) => {
    const sha = shas.get(t.id)
    const archiveUrl = sha
      ? `https://github.com/${t.slug}/archive/${sha}.tar.gz`
      : `https://github.com/${t.slug}/archive/refs/heads/${t.branch}.tar.gz`

    const script = [
      "mkdir -p /stage /out",
      ...detectArchiveTopLines("/tmp/archive.tar.gz", t.id),
      `tar -xzf /tmp/archive.tar.gz -C /stage "$top/${t.srcSubdir}" "$top/${t.previewJtregSubdir}"`,
      `mv "/stage/$top/${t.srcSubdir}" /stage/src`,
      `mv "/stage/$top/${t.previewJtregSubdir}" /stage/preview`,
      `/usr/local/bin/xtask conformance --valid "${t.id}-src=/stage/src@${t.release}+preview" --preview-jtreg "${t.id}-preview=/stage/preview@${t.release}+preview" --out /out`,
      "rm -rf /stage",
    ].join("\n")

    const file = await dag
      .container()
      .from(IMAGES.debianSlim)
      .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })
      .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
      .withExec(["sh", "-ec", script])
      .file("/out/report.json")
      .sync()

    return { id: t.id, file }
  })

  return mergeReportShards(xtaskBin, targetShards, "/out/conformance-experimental")
}

export async function runDiagConformance(
  xtaskBin: File,
  phase: string,
  jdkSpec: string,
  githubToken?: Secret,
): Promise<File> {
  const jdkTag = await resolveJdkTag(jdkSpec)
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

  return dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })
    .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
    .withExec(["sh", "-ec", script, "--", selectedPhase])
    .file("/out/diagnostics.json")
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

export function assembleConformanceReport(input: AssembleReportInput): Directory {
  const rev = input.revision.trim() || "unknown"
  const reportJson = input.conformanceDir.file("report.json")

  const baseContainer = dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", input.xtaskBin, { permissions: 0o755 })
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

export function syncMarkdownReport(
  xtaskBin: File,
  candidate: File,
  existing?: File,
): File {
  let container = dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })
    .withMountedFile("/in/candidate.md", candidate)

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
