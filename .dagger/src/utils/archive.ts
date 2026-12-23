/**
 * Content-addressed archive fetching, tarball inspection, and GitHub ref resolution.
 */
import { dag, File, Secret } from "@dagger.io/dagger"
import { IMAGES, WorkspaceRepo } from "./config.js"

const GITHUB_ARCHIVE_RE =
  /^https:\/\/github\.com\/([^/]+\/[^/]+)\/archive\/(.+)\.tar\.gz$/

function currentUtcDay(): string {
  return new Date().toISOString().slice(0, 10)
}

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

/**
 * Shell lines that resolve the top-level directory inside a `.tar.gz` archive into `$top`.
 */
export function detectArchiveTopLines(archivePath: string, label: string): string[] {
  return [
    `top="$( (tar -tzf "${archivePath}" || true) | grep -v "^pax_global_header$" | head -n 1 | cut -d/ -f1 )"`,
    `if [ -z "$top" ]; then echo "failed to detect top-level archive directory for ${label}" >&2; exit 1; fi`,
  ]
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
    // Cache-bust once per UTC day so floating refs track upstream commits without thrashing within a day.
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

/**
 * Resolves current `HEAD` commit SHAs for the selected workspace-corpus repositories.
 */
export async function resolveGithubHeadShas(
  repos: readonly WorkspaceRepo[],
): Promise<ReadonlyMap<string, string>> {
  return resolveGithubRefShas(
    repos.map((r) => ({ id: r.id, slug: r.slug, gitRef: "HEAD" })),
  )
}

/**
 * Resolves current branch tip SHAs for experimental OpenJDK targets.
 */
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
