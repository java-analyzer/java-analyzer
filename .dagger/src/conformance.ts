/**
 * Parser conformance, diagnostic conformance, and unified CONFORMANCE.md assembly.
 */
import { dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES } from "./config.js"
import { pinnedCorporaMounts, resolveJdkTag, unpackJdkSubdir } from "./corpora.js"
import { WorkspaceChecks } from "./toolchains.js"

export async function runParserConformance(
  xtaskBin: File,
  jdkSpec: string,
): Promise<Directory> {
  let runner = dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin)

  const validArgs: string[] = []
  for (const corpus of pinnedCorporaMounts()) {
    const mountPath = `/corpora/${corpus.id}`
    runner = runner.withMountedDirectory(mountPath, corpus.dir)
    validArgs.push("--valid", mountPath)
  }

  const spec = jdkSpec.trim()
  if (spec !== "" && spec !== "none") {
    const jdkTag = await resolveJdkTag(spec)
    const jdkMount = `/corpora/${jdkTag}`
    runner = runner.withMountedDirectory(jdkMount, unpackJdkSubdir(jdkTag, "src"))
    validArgs.push("--valid", jdkMount)
  }

  return runner
    .withExec([
      "/usr/local/bin/xtask",
      "conformance",
      ...validArgs,
      "--out",
      "/out/conformance",
    ])
    .directory("/out/conformance")
}

export async function runDiagConformance(
  xtaskBin: File,
  phase: string,
  jdkSpec: string,
): Promise<File> {
  const jdkTag = await resolveJdkTag(jdkSpec)
  const langtoolsDir = unpackJdkSubdir(jdkTag, "test/langtools/tools/javac")

  return dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin)
    .withMountedDirectory("/corpora/langtools", langtoolsDir)
    .withExec([
      "/usr/local/bin/xtask",
      "diag-conformance",
      "--phase",
      phase.trim() || "syntax",
      "--corpus-dir",
      "/corpora/langtools",
      "--out",
      "/out/diagnostics.json",
    ])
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
    .withFile("/usr/local/bin/xtask", input.xtaskBin)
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

  return dag
    .directory()
    .withFile("CONFORMANCE.md", freshReport)
    .withFile("repo-root/CONFORMANCE.md", repoRootReport)
    .withFile("report.json", reportJson)
    .withFile("diagnostics.json", input.diagnosticsFile)
    .withDirectory("workspace-corpus", input.workspaceCorpusDir)
}
