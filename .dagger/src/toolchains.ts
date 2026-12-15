/**
 * Reusable Rust and Node toolchain containers with persistent CacheVolumes.
 */
import { CacheSharingMode, Container, dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES } from "./config.js"

export interface ReleaseBinaries {
  readonly javaAnalyzer: File
  readonly xtask: File
}

export interface WorkspaceChecks {
  readonly clippyStatus: "pass" | "fail"
  readonly testOutput: File
}

export function rustBase(): Container {
  return dag
    .container()
    .from(IMAGES.rust)
    .withExec(["rustup", "component", "add", "clippy"])
    .withExec([
      "sh",
      "-ec",
      "command -v ps >/dev/null 2>&1 || (apt-get update && apt-get install -y --no-install-recommends procps && rm -rf /var/lib/apt/lists/*)",
    ])
    .withEnvVariable("CARGO_TERM_COLOR", "always")
    .withEnvVariable("CARGO_PROFILE_DEV_DEBUG", "line-tables-only")
    .withEnvVariable("CARGO_PROFILE_TEST_DEBUG", "line-tables-only")
    .withMountedCache(
      "/usr/local/cargo/registry",
      dag.cacheVolume("ja-cargo-registry"),
      { sharing: CacheSharingMode.Locked },
    )
    .withMountedCache(
      "/usr/local/cargo/git",
      dag.cacheVolume("ja-cargo-git"),
      { sharing: CacheSharingMode.Locked },
    )
}

export function rustWorkspace(source: Directory, targetCacheKey: string): Container {
  return rustBase()
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withMountedCache("/work/target", dag.cacheVolume(targetCacheKey), {
      sharing: CacheSharingMode.Locked,
    })
}

export function vscodeContainer(vscodeDir: Directory): Container {
  return dag
    .container()
    .from(IMAGES.node)
    .withMountedCache("/root/.npm", dag.cacheVolume("ja-npm-vscode"), {
      sharing: CacheSharingMode.Locked,
    })
    .withMountedDirectory("/work/editors/vscode", vscodeDir)
    .withWorkdir("/work/editors/vscode")
    .withExec(["npm", "ci"])
}

/**
 * Compiles LTO-optimized `java-analyzer` and `xtask` once and copies both out of
 * the mounted Cargo target cache volume so downstream containers can mount them as `File`s.
 */
export async function buildReleaseBins(source: Directory): Promise<ReleaseBinaries> {
  const built = await rustWorkspace(source, "ja-target-release-host")
    .withExec([
      "sh",
      "-ec",
      "mkdir -p /out && cargo build --release -p java-analyzer -p xtask && cp /work/target/release/java-analyzer /out/java-analyzer && cp /work/target/release/xtask /out/xtask",
    ])
    .sync()

  return {
    javaAnalyzer: built.file("/out/java-analyzer"),
    xtask: built.file("/out/xtask"),
  }
}

/**
 * Packages the compiled `java-analyzer` and `xtask` binaries into a single directory with executable permissions.
 */
export async function buildReleaseBinsDir(source: Directory): Promise<Directory> {
  const bins = await buildReleaseBins(source)
  return dag
    .directory()
    .withFile("java-analyzer", bins.javaAnalyzer, { permissions: 0o755 })
    .withFile("xtask", bins.xtask, { permissions: 0o755 })
}

/**
 * Runs workspace Clippy and `cargo test`, capturing status and stdout/stderr even on failure
 * so `xtask report` can render failure tables cleanly before applying `--strict`.
 */
export async function captureClippyAndTests(
  source: Directory,
): Promise<WorkspaceChecks> {
  const checksDir = await rustWorkspace(source, "ja-target-ci")
    .withExec([
      "sh",
      "-ec",
      [
        "mkdir -p /out",
        "if cargo clippy --workspace --all-targets -- -D warnings; then printf pass > /out/clippy.txt; else printf fail > /out/clippy.txt; fi",
        "cargo test --workspace --all-targets --color never > /out/test-output.txt 2>&1 || true",
      ].join("\n"),
    ])
    .directory("/out")
    .sync()

  const rawStatus = (await checksDir.file("clippy.txt").contents()).trim()
  return {
    clippyStatus: rawStatus === "pass" ? "pass" : "fail",
    testOutput: checksDir.file("test-output.txt"),
  }
}
