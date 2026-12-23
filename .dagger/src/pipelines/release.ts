/**
 * Release pipelines for static Linux musl distributions and git-cliff release notes.
 */
import { Directory, File } from "@dagger.io/dagger"
import {
  compileLinuxMuslDistBins,
  generateReleaseNotesFile,
  packageLinuxDist,
  resolveGitHeadSha,
  smokeTestLinuxDist,
  verifyReleaseManifests,
} from "../jobs/release.js"
import { detectHostMuslTarget, resolveDefaultTag } from "../utils/selectors.js"

/**
 * Compiles, packages, and smoke-tests a static Linux `musl` release archive.
 */
export async function runDistLinuxPipeline(
  source: Directory,
  target: string,
  tag: string,
  commit: string,
): Promise<Directory> {
  const resolvedTarget = target.trim() || (await detectHostMuslTarget())
  const resolvedTag = await resolveDefaultTag(source, tag)
  const bins = compileLinuxMuslDistBins(source, resolvedTarget)
  const distDir = packageLinuxDist(source, bins, resolvedTarget, resolvedTag, commit)
  return smokeTestLinuxDist(distDir, resolvedTarget, resolvedTag)
}

/**
 * Verifies release manifests (on `v*` tags) and generates `release-notes.md`.
 */
export async function runReleaseNotesPipeline(
  gitSource: Directory,
  tag: string,
  commit: string,
  repository: string,
): Promise<File> {
  const resolvedTag = tag.trim() || "nightly"
  if (resolvedTag.startsWith("v")) {
    await verifyReleaseManifests(gitSource, resolvedTag)
  }

  const sha = commit.trim() || (await resolveGitHeadSha(gitSource))
  return generateReleaseNotesFile(gitSource, resolvedTag, sha, repository)
}
