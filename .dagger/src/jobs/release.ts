/**
 * Release compilation, archive packaging, smoke-testing, VSIX, and changelog jobs.
 */
import { CacheSharingMode, dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES } from "../utils/config.js"
import {
  gitCliffContainer,
  rustBase,
  rustWorkspace,
  vscodeContainer,
} from "../utils/containers.js"
import { ReleaseBinaries } from "./build.js"

/**
 * Compiles static Linux `musl` `java-analyzer` for `target` alongside host `xtask`.
 */
export function compileLinuxMuslDistBins(
  source: Directory,
  target: string,
): ReleaseBinaries {
  const compiled = rustBase()
    .withExec([
      "sh",
      "-ec",
      "apt-get update && apt-get install -y --no-install-recommends musl-tools && rm -rf /var/lib/apt/lists/*",
    ])
    .withExec(["rustup", "target", "add", target])
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withMountedCache(
      "/work/target",
      dag.cacheVolume(`ja-target-musl-${target}`),
      { sharing: CacheSharingMode.Locked },
    )
    .withExec([
      "sh",
      "-ec",
      `mkdir -p /out && cargo build --release --target "${target}" -p java-analyzer && cargo build --release -p xtask && cp "/work/target/${target}/release/java-analyzer" /out/java-analyzer && cp /work/target/release/xtask /out/xtask`,
    ])

  return {
    javaAnalyzer: compiled.file("/out/java-analyzer"),
    xtask: compiled.file("/out/xtask"),
  }
}

/**
 * Packages the static `musl` binary, shell completions, `SHA256SUMS`, and `BUILD_INFO.json` via `xtask dist`.
 */
export function packageLinuxDist(
  source: Directory,
  bins: ReleaseBinaries,
  target: string,
  tag: string,
  commit: string,
): Directory {
  let packager = dag
    .container()
    .from(IMAGES.debianSlim)
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withFile("/usr/local/bin/xtask", bins.xtask, { permissions: 0o755 })
    .withMountedFile("/in/java-analyzer", bins.javaAnalyzer)

  if (commit.trim() !== "") {
    packager = packager.withEnvVariable("GITHUB_SHA", commit.trim())
  }

  return packager
    .withExec([
      "/usr/local/bin/xtask",
      "dist",
      "--bin-path",
      "/in/java-analyzer",
      "--target",
      target,
      "--tag",
      tag,
      "--out-dir",
      "/out/dist",
    ])
    .directory("/out/dist")
}

/**
 * Smoke-tests the unpacked static `musl` archive and `SHA256SUMS` inside clean Alpine (zero glibc).
 */
export function smokeTestLinuxDist(
  distDir: Directory,
  target: string,
  tag: string,
): Directory {
  const stem = `java-analyzer-${tag}-${target}`
  const archiveName = `${stem}.tar.gz`

  return dag
    .container()
    .from(IMAGES.alpine)
    .withDirectory("/dist", distDir)
    .withWorkdir("/dist")
    .withExec(["sha256sum", "-c", "SHA256SUMS"])
    .withExec(["mkdir", "-p", "/tmp/smoke"])
    .withExec(["tar", "-xzf", archiveName, "-C", "/tmp/smoke"])
    .withExec([`/tmp/smoke/${stem}/java-analyzer`, "--version"])
    .withExec(["test", "-s", `/tmp/smoke/${stem}/completions/_java-analyzer`])
    .withExec(["test", "-s", `/tmp/smoke/${stem}/completions/java-analyzer.bash`])
    .withExec(["test", "-s", `/tmp/smoke/${stem}/completions/java-analyzer.fish`])
    .withExec(["test", "-s", "BUILD_INFO.json"])
    .directory("/dist")
}

/**
 * Compiles and packages the universal VS Code extension `.vsix`.
 */
export function buildVscodeVsix(source: Directory): File {
  return vscodeContainer(source.directory("editors/vscode"))
    .withExec(["npm", "run", "compile"])
    .withExec(["npx", "vsce", "package", "--out", "/tmp/java-analyzer.vsix"])
    .file("/tmp/java-analyzer.vsix")
}

/**
 * Verifies workspace release manifest versions match `v*` tag `resolvedTag`.
 */
export async function verifyReleaseManifests(
  gitSource: Directory,
  resolvedTag: string,
): Promise<void> {
  await rustWorkspace(gitSource, "ja-target-ci")
    .withExec([
      "cargo",
      "run",
      "-p",
      "xtask",
      "--",
      "release-prep",
      resolvedTag.slice(1),
      "--check",
    ])
    .sync()
}

/**
 * Resolves `HEAD` commit SHA from `gitSource`.
 */
export async function resolveGitHeadSha(gitSource: Directory): Promise<string> {
  return (
    await gitCliffContainer(gitSource)
      .withExec(["git", "rev-parse", "HEAD"])
      .stdout()
  ).trim()
}

/**
 * Generates `release-notes.md` via `git-cliff` for tagged `v*` releases, rolling nightlies, or custom refs.
 */
export async function generateReleaseNotesFile(
  gitSource: Directory,
  resolvedTag: string,
  sha: string,
  repository: string,
): Promise<File> {
  const cliff = gitCliffContainer(gitSource)

  if (resolvedTag.startsWith("v")) {
    const tagExists =
      (
        await cliff
          .withExec([
            "sh",
            "-ec",
            `if git rev-parse -q --verify "refs/tags/${resolvedTag}" >/dev/null 2>&1; then printf yes; else printf no; fi`,
          ])
          .stdout()
      ).trim() === "yes"

    const cliffArgs = tagExists
      ? ["git-cliff", "--config", "cliff.toml", "--current", "--output", "/tmp/release-notes.md"]
      : [
          "git-cliff",
          "--config",
          "cliff.toml",
          "--unreleased",
          "--tag",
          resolvedTag,
          "--output",
          "/tmp/release-notes.md",
        ]
    return cliff.withExec(cliffArgs).file("/tmp/release-notes.md")
  }

  if (resolvedTag === "nightly") {
    const header = `Automated rolling nightly prerelease built from commit \`${sha}\` (https://github.com/${repository}/commit/${sha}), promoted after passing the nightly conformance suite.\n\n`
    const changelog = await cliff
      .withExec(["git-cliff", "--config", "cliff.toml", "--unreleased", "--strip", "footer"])
      .stdout()
      .catch(() => "")
    return dag
      .directory()
      .withNewFile("release-notes.md", header + changelog)
      .file("release-notes.md")
  }

  const fallback = `Release \`${resolvedTag}\` built from commit \`${sha}\` (https://github.com/${repository}/commit/${sha}).\n`
  return dag
    .directory()
    .withNewFile("release-notes.md", fallback)
    .file("release-notes.md")
}
