/**
 * Verification jobs for Rust workspace, Zed extension, and VS Code extension.
 */
import { CacheSharingMode, dag, Directory, File } from "@dagger.io/dagger"
import { rustBase, rustWorkspace, vscodeContainer } from "../utils/containers.js"

export interface WorkspaceChecks {
  readonly clippyStatus: "pass" | "fail"
  readonly testOutput: File
}

/**
 * Verifies release manifest sync, Clippy lints (`-D warnings`), and workspace tests.
 */
export async function runRustCheck(source: Directory): Promise<void> {
  await rustWorkspace(source, "ja-target-ci")
    .withExec(["cargo", "run", "-p", "xtask", "--", "release-prep", "--check"])
    .withExec([
      "cargo",
      "clippy",
      "--workspace",
      "--all-targets",
      "--",
      "-D",
      "warnings",
    ])
    .withExec(["cargo", "test", "--workspace", "--all-targets"])
    .sync()
}

/**
 * Runs unit tests for the standalone Zed extension crate (`editors/zed`).
 */
export async function runZedCheck(source: Directory): Promise<void> {
  await rustBase()
    .withMountedDirectory("/work/editors/zed", source.directory("editors/zed"))
    .withWorkdir("/work/editors/zed")
    .withMountedCache(
      "/work/editors/zed/target",
      dag.cacheVolume("ja-target-zed"),
      { sharing: CacheSharingMode.Locked },
    )
    .withExec(["cargo", "test"])
    .sync()
}

/**
 * Installs dependencies and runs unit tests for the VS Code extension (`editors/vscode`).
 */
export async function runVscodeCheck(source: Directory): Promise<void> {
  await vscodeContainer(source.directory("editors/vscode"))
    .withExec(["npm", "test"])
    .sync()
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
