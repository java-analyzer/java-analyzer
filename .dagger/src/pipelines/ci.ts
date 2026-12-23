/**
 * CI verification pipeline composing Rust, Zed, and VS Code checks in parallel.
 */
import { Directory } from "@dagger.io/dagger"
import { runRustCheck, runVscodeCheck, runZedCheck } from "../jobs/checks.js"

/**
 * Runs Rust workspace checks, Zed extension tests, and VS Code extension tests concurrently.
 */
export async function runCiPipeline(source: Directory): Promise<void> {
  await Promise.all([
    runRustCheck(source),
    runZedCheck(source),
    runVscodeCheck(source),
  ])
}
