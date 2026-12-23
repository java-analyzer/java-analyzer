/**
 * Conformance and reporting pipelines fanning out across corpora and assembling unified reports.
 */
import { dag, Directory, File, Secret } from "@dagger.io/dagger"
import { buildReleaseBins, resolveXtaskBin } from "../jobs/build.js"
import { captureClippyAndTests } from "../jobs/checks.js"
import {
  assembleConformanceReport,
  evaluateExperimentalTarget,
  evaluateJdkRelease,
  evaluatePinnedCorpora,
  inspectWorkspaceRepo,
  mergeParserShardDirectory,
  mergeReportShards,
  runDiagConformance,
} from "../jobs/conformance.js"
import {
  resolveGithubBranchShas,
  resolveGithubHeadShas,
} from "../utils/archive.js"
import { mapWithConcurrency } from "../utils/async.js"
import {
  parseJdkSelector,
  selectExperimentalTargets,
  selectWorkspaceRepos,
} from "../utils/selectors.js"

const PREVIEW_VARIANT_MODES = new Set(["auto", "all", "none"])

/**
 * Fans out parser conformance across pinned corpora and selected OpenJDK releases, then merges shards.
 */
export async function runParserConformancePipeline(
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

/**
 * Resolves upstream experimental OpenJDK branch SHAs, runs parser conformance per target, and merges shards.
 */
export async function runExperimentalConformancePipeline(
  xtaskBin: File,
  targetsSpec: string,
  githubToken?: Secret,
): Promise<Directory> {
  const targets = selectExperimentalTargets(targetsSpec)
  const shas = await resolveGithubBranchShas(targets)

  const targetShards = await mapWithConcurrency(targets, 4, async (target) => {
    const file = await evaluateExperimentalTarget(
      xtaskBin,
      target,
      shas.get(target.id),
      githubToken,
    )
    return { id: target.id, file }
  })

  return mergeReportShards(xtaskBin, targetShards, "/out/conformance-experimental")
}

/**
 * Resolves HEAD SHAs for selected workspace repositories, inspects them in parallel, and writes `timings.tsv`.
 */
export async function runWorkspaceCorpusPipeline(
  javaAnalyzerBin: File,
  reposFilter: string,
  githubToken?: Secret,
): Promise<Directory> {
  const selected = selectWorkspaceRepos(reposFilter)
  const headShas = await resolveGithubHeadShas(selected)

  const inspections = await mapWithConcurrency(selected, 3, (repo) =>
    inspectWorkspaceRepo(javaAnalyzerBin, repo, headShas.get(repo.id), githubToken),
  )

  const timingsTsv = inspections
    .map((item) => `${item.id}\t${item.elapsedMs}\n`)
    .join("")

  let merged = dag.directory().withNewFile("timings.tsv", timingsTsv)
  for (const item of inspections) {
    merged = merged.withFile(`${item.id}.json`, item.jsonFile)
  }
  return merged
}

/**
 * Runs workspace Clippy, workspace tests, and diagnostic conformance in parallel, bundling shard artifacts.
 */
export async function runChecksAndDiagPipeline(
  source: Directory,
  phase: string,
  jdkSpec: string,
  xtaskBin?: File,
  githubToken?: Secret,
): Promise<Directory> {
  const xtaskPromise = resolveXtaskBin(source, xtaskBin)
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

export interface AssembleReportPipelineOptions {
  readonly source: Directory
  readonly parserShardsDir: Directory
  readonly workspaceCorpusDir: Directory
  readonly checksAndDiagDir: Directory
  readonly strict: boolean
  readonly revision: string
  readonly xtaskBin?: File
}

/**
 * Merges sharded parser conformance JSONs and assembles `CONFORMANCE.md` + `verdict.txt`.
 */
export async function runAssembleReportPipeline(
  options: AssembleReportPipelineOptions,
): Promise<Directory> {
  const rustSource = options.source.withoutFile("CONFORMANCE.md")
  const xtask = await resolveXtaskBin(rustSource, options.xtaskBin)
  const conformanceDir = await mergeParserShardDirectory(
    xtask,
    options.parserShardsDir,
  )
  const rawClippy = (
    await options.checksAndDiagDir.file("clippy.txt").contents()
  ).trim()
  const clippyStatus: "pass" | "fail" = rawClippy === "pass" ? "pass" : "fail"

  return assembleConformanceReport({
    xtaskBin: xtask,
    existingRootReport: options.source.file("CONFORMANCE.md"),
    checks: {
      clippyStatus,
      testOutput: options.checksAndDiagDir.file("test-output.txt"),
    },
    conformanceDir,
    diagnosticsFile: options.checksAndDiagDir.file("diagnostics.json"),
    workspaceCorpusDir: options.workspaceCorpusDir,
    revision: options.revision,
    strict: options.strict,
  })
}

export interface ConformanceReportPipelineOptions {
  readonly source: Directory
  readonly strict: boolean
  readonly revision: string
  readonly jdkSpec: string
  readonly previewVariants: string
  readonly githubToken?: Secret
}

/**
 * Runs Clippy, workspace tests, OpenJDK conformance, diag-conformance, and workspace-corpus, then assembles `CONFORMANCE.md`.
 */
export async function runConformanceReportPipeline(
  options: ConformanceReportPipelineOptions,
): Promise<Directory> {
  const rustSource = options.source.withoutFile("CONFORMANCE.md")
  const bins = await buildReleaseBins(rustSource)

  const [checks, conformanceDir, diagnosticsFile, workspaceCorpusDir] =
    await Promise.all([
      captureClippyAndTests(rustSource),
      runParserConformancePipeline(
        bins.xtask,
        options.jdkSpec,
        options.previewVariants,
        true,
        options.githubToken,
      ),
      runDiagConformance(bins.xtask, "syntax", "latest", options.githubToken),
      runWorkspaceCorpusPipeline(bins.javaAnalyzer, "", options.githubToken),
    ])

  return assembleConformanceReport({
    xtaskBin: bins.xtask,
    existingRootReport: options.source.file("CONFORMANCE.md"),
    checks,
    conformanceDir,
    diagnosticsFile,
    workspaceCorpusDir,
    revision: options.revision,
    strict: options.strict,
  })
}
