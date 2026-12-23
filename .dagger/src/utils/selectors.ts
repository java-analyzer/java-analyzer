/**
 * Pure selector parsers and target/tag resolution helpers.
 */
import { dag, Directory } from "@dagger.io/dagger"
import {
  EXPERIMENTAL_TARGETS,
  ExperimentalTarget,
  IMAGES,
  JDK_RELEASES,
  JdkReleaseEntry,
  WORKSPACE_REPOS,
  WorkspaceRepo,
} from "./config.js"

/**
 * Parses an OpenJDK selector (`all`, `lts`, `latest`, `none`, release numbers, ranges, or pinned tags).
 */
export function parseJdkSelector(
  jdkSpec: string,
  defaultSpec = "latest",
): readonly JdkReleaseEntry[] {
  const trimmed = jdkSpec.trim() || defaultSpec.trim()
  if (trimmed === "none") {
    return []
  }

  const maxRelease = JDK_RELEASES.reduce(
    (max, entry) => Math.max(max, entry.release),
    0,
  )
  const minRelease = JDK_RELEASES.reduce(
    (min, entry) => Math.min(min, entry.release),
    Number.MAX_SAFE_INTEGER,
  )
  const byRelease = new Map(JDK_RELEASES.map((e) => [e.release, e]))
  const byTag = new Map(JDK_RELEASES.map((e) => [e.tag, e]))

  const tokens = trimmed.split(",").map((t) => t.trim())
  const selected = new Map<number, JdkReleaseEntry>()

  for (const token of tokens) {
    if (token === "") {
      throw new Error(`Empty token in JDK selector '${jdkSpec}'`)
    }
    if (token === "none") {
      throw new Error(
        `JDK selector 'none' cannot be combined with other selectors ('${jdkSpec}')`,
      )
    }
    if (token === "all") {
      for (const entry of JDK_RELEASES) {
        selected.set(entry.release, entry)
      }
      continue
    }
    if (token === "lts") {
      for (const entry of JDK_RELEASES) {
        if (entry.lts) {
          selected.set(entry.release, entry)
        }
      }
      continue
    }
    if (token === "latest") {
      const latest = byRelease.get(maxRelease)
      if (latest) {
        selected.set(latest.release, latest)
      }
      continue
    }
    if (/^\d+$/.test(token)) {
      const release = Number(token)
      const entry = byRelease.get(release)
      if (!entry) {
        throw new Error(
          `Unsupported JDK release '${token}'; supported range is ${minRelease}..${maxRelease}`,
        )
      }
      selected.set(entry.release, entry)
      continue
    }

    const rangeMatch = /^(\d+)(?:\.\.|-)(latest|\d+)$/.exec(token)
    if (rangeMatch) {
      const start = Number(rangeMatch[1])
      const end =
        rangeMatch[2] === "latest" ? maxRelease : Number(rangeMatch[2])
      if (
        start < minRelease ||
        start > maxRelease ||
        end < minRelease ||
        end > maxRelease
      ) {
        throw new Error(
          `JDK range '${token}' is outside supported range ${minRelease}..${maxRelease}`,
        )
      }
      if (start > end) {
        throw new Error(
          `Invalid JDK range '${token}': start (${start}) must be <= end (${end})`,
        )
      }
      for (const entry of JDK_RELEASES) {
        if (entry.release >= start && entry.release <= end) {
          selected.set(entry.release, entry)
        }
      }
      continue
    }

    const tagEntry = byTag.get(token)
    if (tagEntry) {
      selected.set(tagEntry.release, tagEntry)
      continue
    }

    throw new Error(
      `Unknown JDK selector '${token}'; expected all, lts, latest, none, <${minRelease}..${maxRelease}>, <start>..<end>, or a pinned tag`,
    )
  }

  return [...selected.values()].sort((a, b) => a.release - b.release)
}

/**
 * Selects experimental OpenJDK targets (`all` or comma/whitespace-separated target IDs).
 */
export function selectExperimentalTargets(
  targetsSpec: string,
): readonly ExperimentalTarget[] {
  const trimmed = targetsSpec.trim()
  if (trimmed === "" || trimmed === "all") {
    return EXPERIMENTAL_TARGETS
  }

  const tokens = trimmed
    .split(/[\s,]+/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0)

  const byId = new Map(EXPERIMENTAL_TARGETS.map((t) => [t.id, t]))
  const seen = new Set<string>()
  const selected: ExperimentalTarget[] = []

  for (const token of tokens) {
    const target = byId.get(token)
    if (!target) {
      const validIds = EXPERIMENTAL_TARGETS.map((t) => t.id).join(", ")
      throw new Error(
        `Unknown experimental target '${token}'; expected 'all' or one of: ${validIds}`,
      )
    }
    if (!seen.has(target.id)) {
      seen.add(target.id)
      selected.push(target)
    }
  }

  return selected
}

/**
 * Resolves a single OpenJDK release selector (`latest`, `lts`, `<N>`, or a tag) to a git tag.
 */
export function resolveJdkTag(spec: string): string {
  const trimmed = spec.trim() || "latest"
  if (trimmed === "latest" || trimmed === "lts") {
    const entries = parseJdkSelector(trimmed)
    const entry = entries[entries.length - 1]
    if (entry) {
      return entry.tag
    }
  }

  if (/^\d+$/.test(trimmed)) {
    const release = Number(trimmed)
    const entry = JDK_RELEASES.find((r) => r.release === release)
    return entry ? entry.tag : `jdk-${trimmed}-ga`
  }

  return trimmed
}

/**
 * Filters the configured workspace-corpus repositories by whitespace/comma-separated IDs.
 */
export function selectWorkspaceRepos(reposFilter: string): readonly WorkspaceRepo[] {
  const wanted = reposFilter
    .split(/[\s,]+/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0)

  if (wanted.length === 0) {
    return WORKSPACE_REPOS
  }
  const selected = WORKSPACE_REPOS.filter((repo) => wanted.includes(repo.id))
  if (selected.length === 0) {
    throw new Error(`No workspace-corpus repositories matched filter: '${reposFilter}'`)
  }
  return selected
}

/**
 * Detects the host Linux architecture and returns the matching static `musl` Rust triple.
 */
export async function detectHostMuslTarget(): Promise<string> {
  const arch = (
    await dag.container().from(IMAGES.alpine).withExec(["uname", "-m"]).stdout()
  ).trim()
  return arch === "aarch64" || arch === "arm64"
    ? "aarch64-unknown-linux-musl"
    : "x86_64-unknown-linux-musl"
}

/**
 * Resolves a release tag from `tag` or falls back to `v<workspace.version>` in `Cargo.toml`.
 */
export async function resolveDefaultTag(source: Directory, tag: string): Promise<string> {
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
