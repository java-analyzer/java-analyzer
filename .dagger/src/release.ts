/**
 * Release packaging helpers: static Linux musl archives, VSIX, and git-cliff release notes.
 */
import { CacheSharingMode, dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES } from "./config.js"
import { rustBase, rustWorkspace, vscodeContainer } from "./toolchains.js"

async function detectHostMuslTarget(): Promise<string> {
  const arch = (
    await dag.container().from(IMAGES.alpine).withExec(["uname", "-m"]).stdout()
  ).trim()
  return arch === "aarch64" || arch === "arm64"
    ? "aarch64-unknown-linux-musl"
    : "x86_64-unknown-linux-musl"
}

async function resolveDefaultTag(source: Directory, tag: string): Promise<string> {
  if (tag.trim() !== "") {
    return tag.trim()
  }
  const cargoToml = await source.file("Cargo.toml").contents()
  const match = cargoToml.match(/^version\s*=\s*"([^"]+)"/m)
  if (!match?.[1]) {
    throw new Error("Could not determine workspace version from Cargo.toml")
  }
  return `v${match[1]}`
}

export async function buildAndTestLinuxDist(
  source: Directory,
  target: string,
  tag: string,
  commit: string,
): Promise<Directory> {
  const resolvedTarget = target.trim() || (await detectHostMuslTarget())
  const resolvedTag = await resolveDefaultTag(source, tag)

  const compiled = rustBase()
    .withExec([
      "sh",
      "-ec",
      "apt-get update && apt-get install -y --no-install-recommends musl-tools && rm -rf /var/lib/apt/lists/*",
    ])
    .withExec(["rustup", "target", "add", resolvedTarget])
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withMountedCache(
      "/work/target",
      dag.cacheVolume(`ja-target-musl-${resolvedTarget}`),
      { sharing: CacheSharingMode.Locked },
    )
    .withExec([
      "sh",
      "-ec",
      `mkdir -p /out && cargo build --release --target "${resolvedTarget}" -p java-analyzer && cargo build --release -p xtask && cp "/work/target/${resolvedTarget}/release/java-analyzer" /out/java-analyzer && cp /work/target/release/xtask /out/xtask`,
    ])

  let packager = dag
    .container()
    .from(IMAGES.debianSlim)
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withFile("/usr/local/bin/xtask", compiled.file("/out/xtask"), {
      permissions: 0o755,
    })
    .withMountedFile("/in/java-analyzer", compiled.file("/out/java-analyzer"))

  if (commit.trim() !== "") {
    packager = packager.withEnvVariable("GITHUB_SHA", commit.trim())
  }

  const distDir = packager
    .withExec([
      "/usr/local/bin/xtask",
      "dist",
      "--bin-path",
      "/in/java-analyzer",
      "--target",
      resolvedTarget,
      "--tag",
      resolvedTag,
      "--out-dir",
      "/out/dist",
    ])
    .directory("/out/dist")

  const stem = `java-analyzer-${resolvedTag}-${resolvedTarget}`
  const archiveName = `${stem}.tar.gz`

  // Smoke-test unpacked static musl archive and SHA256SUMS inside clean Alpine (zero glibc).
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

export function buildVscodeVsix(source: Directory): File {
  return vscodeContainer(source.directory("editors/vscode"))
    .withExec(["npm", "run", "compile"])
    .withExec(["npx", "vsce", "package", "--out", "/tmp/java-analyzer.vsix"])
    .file("/tmp/java-analyzer.vsix")
}

export async function buildReleaseNotes(
  gitSource: Directory,
  tag: string,
  commit: string,
  repository: string,
): Promise<File> {
  const resolvedTag = tag.trim() || "nightly"
  if (resolvedTag.startsWith("v")) {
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

  let sha = commit.trim()
  if (sha === "") {
    sha = (
      await dag
        .container()
        .from(IMAGES.gitCliff)
        .withEntrypoint([])
        .withMountedDirectory("/work", gitSource)
        .withWorkdir("/work")
        .withExec(["git", "rev-parse", "HEAD"])
        .stdout()
    ).trim()
  }

  const cliff = dag
    .container()
    .from(IMAGES.gitCliff)
    .withEntrypoint([])
    .withMountedDirectory("/work", gitSource)
    .withWorkdir("/work")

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
    return dag.directory().withNewFile("release-notes.md", header + changelog).file("release-notes.md")
  }

  const fallback = `Release \`${resolvedTag}\` built from commit \`${sha}\` (https://github.com/${repository}/commit/${sha}).\n`
  return dag.directory().withNewFile("release-notes.md", fallback).file("release-notes.md")
}
