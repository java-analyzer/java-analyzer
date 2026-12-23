/**
 * Build jobs for compiling and resolving release `java-analyzer` and `xtask` binaries.
 */
import { dag, Directory, File } from "@dagger.io/dagger"
import { rustWorkspace } from "../utils/containers.js"

export interface ReleaseBinaries {
  readonly javaAnalyzer: File
  readonly xtask: File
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
 * Returns the supplied `xtaskBin` or builds release binaries from `source` as a fallback.
 */
export async function resolveXtaskBin(
  source: Directory,
  xtaskBin?: File,
): Promise<File> {
  return xtaskBin ?? (await buildReleaseBins(source)).xtask
}

/**
 * Returns the supplied `javaAnalyzerBin` or builds release binaries from `source` as a fallback.
 */
export async function resolveJavaAnalyzerBin(
  source: Directory,
  javaAnalyzerBin?: File,
): Promise<File> {
  return javaAnalyzerBin ?? (await buildReleaseBins(source)).javaAnalyzer
}
