/**
 * Content-addressed GitHub tree fetching via Git smart HTTP and ref resolution.
 */
import { Container, dag, Directory } from "@dagger.io/dagger"
import { IMAGES, WorkspaceRepo } from "./config.js"

function currentUtcDay(): string {
  return new Date().toISOString().slice(0, 10)
}

function isImmutableGitRef(gitRef: string): boolean {
  return /^[0-9a-f]{40}$/.test(gitRef) || gitRef.startsWith("refs/tags/")
}

function gitArchiveContainer(): Container {
  return dag
    .container()
    .from(IMAGES.alpine)
    .withExec(["apk", "add", "--no-cache", "git", "tar"])
}

/**
 * Fetches a GitHub repository tree (optionally restricted to `subdirs`) via shallow
 * secret-free Git smart HTTP + `git archive` piped into GNU `tar`, avoiding
 * `codeload.github.com` 429 throttling and preserving BuildKit cache keys across runs.
 */
export function fetchGithubTree(
  slug: string,
  gitRef: string,
  subdirs: readonly string[] = [],
): Directory {
  let container = gitArchiveContainer()
  if (!isImmutableGitRef(gitRef)) {
    // Cache-bust once per UTC day so fallback floating refs track upstream commits without thrashing within a day.
    container = container.withEnvVariable("CORPUS_HEAD_DAY", currentUtcDay())
  }

  const script = [
    'slug="$1"',
    'ref="$2"',
    "shift 2",
    'repo_url="https://github.com/${slug}.git"',
    "fetched=0",
    "for attempt in 1 2 3 4 5; do",
    "  rm -rf /tmp/repo",
    "  git init -q /tmp/repo",
    '  git -C /tmp/repo remote add origin "$repo_url"',
    '  if git -c protocol.version=2 -c http.lowSpeedLimit=1000 -c http.lowSpeedTime=30 -C /tmp/repo fetch -q --depth 1 --no-tags origin "$ref"; then',
    "    fetched=1",
    "    break",
    "  fi",
    '  if [ "$attempt" -lt 5 ]; then',
    '    echo "git fetch failed for ${slug}@${ref} (attempt ${attempt}/5); retrying..." >&2',
    '    sleep "$((attempt * 5))"',
    "  fi",
    "done",
    'if [ "$fetched" -ne 1 ]; then',
    '  echo "failed to fetch ${slug}@${ref} after 5 attempts" >&2',
    "  exit 1",
    "fi",
    "mkdir -p /out",
    "rm -f /tmp/archive.failed",
    'if [ "$#" -gt 0 ]; then',
    '  (git -C /tmp/repo archive --format=tar FETCH_HEAD -- "$@" || { touch /tmp/archive.failed; exit 1; }) | tar -xf - -C /out',
    "else",
    "  (git -C /tmp/repo archive --format=tar FETCH_HEAD || { touch /tmp/archive.failed; exit 1; }) | tar -xf - -C /out",
    "fi",
    "if [ -e /tmp/archive.failed ]; then",
    "  exit 1",
    "fi",
    "rm -rf /tmp/repo",
  ].join("\n")

  return container
    .withExec(["sh", "-ec", script, "--", slug, gitRef, ...subdirs])
    .directory("/out")
}

async function resolveGithubRefShas(
  targets: readonly { id: string; slug: string; gitRef: string }[],
): Promise<ReadonlyMap<string, string>> {
  if (targets.length === 0) {
    return new Map()
  }

  const commands = targets.map(
    (t) =>
      `(for attempt in 1 2 3; do if sha="$(git -c protocol.version=2 ls-remote "https://github.com/${t.slug}.git" "${t.gitRef}" | awk 'NR==1{print $1}')" && [ -n "$sha" ]; then printf '%s\\t%s\\n' '${t.id}' "$sha" > "/tmp/sha-${t.id}"; exit 0; fi; if [ "$attempt" -lt 3 ]; then sleep "$((attempt * 2))"; fi; done) &`,
  )
  const stdout = await gitArchiveContainer()
    // Cache-bust once per UTC day so floating refs track upstream commits without thrashing within a day.
    .withEnvVariable("CORPUS_HEAD_DAY", currentUtcDay())
    .withExec([
      "sh",
      "-ec",
      `${commands.join("\n")}\nwait\ncat /tmp/sha-* 2>/dev/null || true`,
    ])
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
