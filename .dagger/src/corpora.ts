/**
 * Content-addressed Java corpus fetching, extraction, and workspace-corpus inspection.
 */
import { dag, Directory, File, Secret } from "@dagger.io/dagger"
import {
  EXPERIMENTAL_TARGETS,
  ExperimentalTarget,
  IMAGES,
  JDK_RELEASES,
  JdkReleaseEntry,
  WORKSPACE_REPOS,
  WorkspaceRepo,
} from "./config.js"

function currentUtcDay(): string {
  return new Date().toISOString().slice(0, 10)
}

const GITHUB_ARCHIVE_RE =
  /^https:\/\/github\.com\/([^/]+\/[^/]+)\/archive\/(.+)\.tar\.gz$/

/**
 * Fetches a `.tar.gz` archive with `curl` retry/backoff on 429/5xx, using the
 * authenticated GitHub API tarball endpoint when `githubToken` is provided.
 */
export function fetchArchive(url: string, githubToken?: Secret): File {
  const base = dag
    .container()
    .from(IMAGES.alpine)
    .withExec(["apk", "add", "--no-cache", "curl"])

  const match = GITHUB_ARCHIVE_RE.exec(url)
  if (githubToken && match) {
    const apiUrl = `https://api.github.com/repos/${match[1]}/tarball/${match[2]}`
    return base
      .withSecretVariable("GITHUB_TOKEN", githubToken)
      .withExec([
        "sh",
        "-ec",
        'mkdir -p /out && curl -fsSL --retry 8 --retry-delay 10 --retry-max-time 300 -H "Authorization: Bearer $GITHUB_TOKEN" -H "Accept: application/vnd.github+json" -o /out/archive.tar.gz "$1"',
        "--",
        apiUrl,
      ])
      .file("/out/archive.tar.gz")
  }

  return base
    .withExec([
      "sh",
      "-ec",
      'mkdir -p /out && curl -fsSL --retry 8 --retry-delay 10 --retry-max-time 300 -o /out/archive.tar.gz "$1"',
      "--",
      url,
    ])
    .file("/out/archive.tar.gz")
}

export async function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  fn: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length)
  let next = 0
  const workers = Array.from(
    { length: Math.min(Math.max(1, concurrency), items.length) },
    async () => {
      while (next < items.length) {
        const idx = next++
        const item = items[idx]
        if (item !== undefined) {
          results[idx] = await fn(item, idx)
        }
      }
    },
  )
  await Promise.all(workers)
  return results
}

export function detectArchiveTopLines(archivePath: string, label: string): string[] {
  return [
    `top="$( (tar -tzf "${archivePath}" || true) | grep -v "^pax_global_header$" | head -n 1 | cut -d/ -f1 )"`,
    `if [ -z "$top" ]; then echo "failed to detect top-level archive directory for ${label}" >&2; exit 1; fi`,
  ]
}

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

export async function resolveJdkTag(spec: string): Promise<string> {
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

async function resolveGithubRefShas(
  targets: readonly { id: string; slug: string; gitRef: string }[],
): Promise<ReadonlyMap<string, string>> {
  if (targets.length === 0) {
    return new Map()
  }

  const commands = targets.map(
    (t) =>
      `(sha="$(git ls-remote https://github.com/${t.slug}.git ${t.gitRef} | awk 'NR==1{print $1}')" && printf '%s\\t%s\\n' '${t.id}' "$sha" > "/tmp/sha-${t.id}") &`,
  )
  const stdout = await dag
    .container()
    .from(IMAGES.alpine)
    .withExec(["apk", "add", "--no-cache", "git"])
    .withEnvVariable("CORPUS_HEAD_DAY", currentUtcDay())
    .withExec(["sh", "-ec", `${commands.join("\n")}\nwait\ncat /tmp/sha-*`])
    .stdout()

  const shas = new Map<string, string>()
  for (const line of stdout.trim().split("\n")) {
    const [id, sha] = line.split("\t")
    if (id && sha && /^[0-9a-f]{40}$/.test(sha.trim())) {
      shas.set(id.trim(), sha.trim())
    }
  }
  return shas
}

export async function resolveGithubHeadShas(
  repos: readonly WorkspaceRepo[],
): Promise<ReadonlyMap<string, string>> {
  return resolveGithubRefShas(
    repos.map((r) => ({ id: r.id, slug: r.slug, gitRef: "HEAD" })),
  )
}

export async function resolveGithubBranchShas(
  targets: readonly { id: string; slug: string; branch: string }[],
): Promise<ReadonlyMap<string, string>> {
  return resolveGithubRefShas(
    targets.map((t) => ({
      id: t.id,
      slug: t.slug,
      gitRef: `refs/heads/${t.branch}`,
    })),
  )
}

export async function runWorkspaceCorpus(
  javaAnalyzerBin: File,
  reposFilter: string,
  githubToken?: Secret,
): Promise<Directory> {
  const selected = selectWorkspaceRepos(reposFilter)
  const headShas = await resolveGithubHeadShas(selected)

  const inspectScript = [
    "mkdir -p /stage /out",
    "tar -xzf /tmp/archive.tar.gz -C /stage",
    'repo_dir="$(find /stage -mindepth 1 -maxdepth 1 -type d | head -n 1)"',
    'if [ -z "$repo_dir" ]; then echo "failed to find extracted repository directory" >&2; exit 1; fi',
    'start_ms="$(date +%s%3N)"',
    '/usr/local/bin/java-analyzer inspect --json --show-errors "$repo_dir" > /out/inspect.json',
    'end_ms="$(date +%s%3N)"',
    'printf \'%s\' "$((end_ms - start_ms))" > /out/elapsed.ms',
    "rm -rf /stage",
  ].join("\n")

  const inspections = await mapWithConcurrency(selected, 3, async (repo) => {
    const sha = headShas.get(repo.id)
    const archiveUrl = sha
      ? `https://github.com/${repo.slug}/archive/${sha}.tar.gz`
      : `https://github.com/${repo.slug}/archive/HEAD.tar.gz`

    const outDir = await dag
      .container()
      .from(IMAGES.debianSlim)
      .withFile("/usr/local/bin/java-analyzer", javaAnalyzerBin, {
        permissions: 0o755,
      })
      .withMountedFile("/tmp/archive.tar.gz", fetchArchive(archiveUrl, githubToken))
      .withExec(["sh", "-ec", inspectScript])
      .directory("/out")
      .sync()

    const elapsedMs = (await outDir.file("elapsed.ms").contents()).trim()
    return {
      id: repo.id,
      jsonFile: outDir.file("inspect.json"),
      elapsedMs,
    }
  })

  const timingsTsv = inspections
    .map((item) => `${item.id}\t${item.elapsedMs}\n`)
    .join("")

  let merged = dag.directory().withNewFile("timings.tsv", timingsTsv)
  for (const item of inspections) {
    merged = merged.withFile(`${item.id}.json`, item.jsonFile)
  }
  return merged
}
