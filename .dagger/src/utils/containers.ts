/**
 * Reusable container builders with shared CacheVolumes and binary mounting.
 */
import { CacheSharingMode, Container, dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES } from "./config.js"

/**
 * Base Rust toolchain container with `clippy`, `procps`, and Cargo registry/git caches.
 */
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

/**
 * Rust container with `source` mounted at `/work` and a dedicated Cargo target cache.
 */
export function rustWorkspace(source: Directory, targetCacheKey: string): Container {
  return rustBase()
    .withMountedDirectory("/work", source)
    .withWorkdir("/work")
    .withMountedCache("/work/target", dag.cacheVolume(targetCacheKey), {
      sharing: CacheSharingMode.Locked,
    })
}

/**
 * Node container with `editors/vscode` mounted and `npm ci` already executed.
 */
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
 * Minimal Debian container with prebuilt `xtask` mounted at `/usr/local/bin/xtask` (0755).
 */
export function xtaskContainer(xtaskBin: File): Container {
  return dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/xtask", xtaskBin, { permissions: 0o755 })
}

/**
 * Minimal Debian container with prebuilt `java-analyzer` mounted at `/usr/local/bin/java-analyzer` (0755).
 */
export function javaAnalyzerContainer(javaAnalyzerBin: File): Container {
  return dag
    .container()
    .from(IMAGES.debianSlim)
    .withFile("/usr/local/bin/java-analyzer", javaAnalyzerBin, {
      permissions: 0o755,
    })
}

/**
 * `git-cliff` container with its default entrypoint cleared and `gitSource` mounted at `/work`.
 */
export function gitCliffContainer(gitSource: Directory): Container {
  return dag
    .container()
    .from(IMAGES.gitCliff)
    .withEntrypoint([])
    .withMountedDirectory("/work", gitSource)
    .withWorkdir("/work")
}
