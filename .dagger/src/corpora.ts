/**
 * Content-addressed Java corpus fetching, extraction, and workspace-corpus inspection.
 */
import { dag, Directory, File } from "@dagger.io/dagger"
import { IMAGES, PINNED_CORPORA, WORKSPACE_REPOS, WorkspaceRepo } from "./config.js"

function currentUtcDay(): string {
  return new Date().toISOString().slice(0, 10)
}

export function unpackTarSubdir(archive: File, subdir: string): Directory {
  return dag
    .container()
    .from(IMAGES.alpine)
    .withMountedFile("/tmp/archive.tar.gz", archive)
    .withEnvVariable("EXTRACT_SUBDIR", subdir)
    .withExec([
      "sh",
      "-ec",
      'mkdir -p /stage /out && tar -xzf /tmp/archive.tar.gz -C /stage && top="$(find /stage -mindepth 1 -maxdepth 1 -type d | head -n 1)" && mv "$top/$EXTRACT_SUBDIR" /out/extracted',
    ])
    .directory("/out/extracted")
}

export function unpackTarRoot(archive: File): Directory {
  return dag
    .container()
    .from(IMAGES.alpine)
    .withMountedFile("/tmp/archive.tar.gz", archive)
    .withExec([
      "sh",
      "-ec",
      'mkdir -p /stage /out && tar -xzf /tmp/archive.tar.gz -C /stage && top="$(find /stage -mindepth 1 -maxdepth 1 -type d | head -n 1)" && mv "$top" /out/repo',
    ])
    .directory("/out/repo")
}

export function unpackJdkSubdir(jdkTag: string, subdir: string): Directory {
  const jdkUrl = `https://github.com/openjdk/jdk/archive/refs/tags/${jdkTag}.tar.gz`
  const archivePath = `jdk-${jdkTag.replace(/\+/g, "-")}/${subdir}`

  return dag
    .container()
    .from(IMAGES.alpine)
    .withMountedFile("/tmp/jdk.tar.gz", dag.http(jdkUrl))
    .withEnvVariable("JDK_SUBPATH", archivePath)
    .withExec([
      "sh",
      "-ec",
      'mkdir -p /stage /out && tar -xzf /tmp/jdk.tar.gz -C /stage "$JDK_SUBPATH" && mv "/stage/$JDK_SUBPATH" /out/extracted',
    ])
    .directory("/out/extracted")
}

export async function resolveJdkTag(spec: string): Promise<string> {
  const trimmed = spec.trim() || "latest"
  if (trimmed === "latest" || trimmed === "lts") {
    const raw = await dag
      .container()
      .from(IMAGES.alpine)
      .withEnvVariable("ADOPTIUM_CACHE_DAY", currentUtcDay())
      .withExec([
        "wget",
        "-qO-",
        "https://api.adoptium.net/v3/info/available_releases",
      ])
      .stdout()

    const parsed = JSON.parse(raw) as {
      most_recent_feature_release: number
      most_recent_lts: number
    }
    const ver =
      trimmed === "latest"
        ? parsed.most_recent_feature_release
        : parsed.most_recent_lts
    return `jdk-${ver}-ga`
  }

  return /^\d+$/.test(trimmed) ? `jdk-${trimmed}-ga` : trimmed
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

export async function resolveGithubHeadShas(
  repos: readonly WorkspaceRepo[],
): Promise<ReadonlyMap<string, string>> {
  const commands = repos.map(
    (r) =>
      `(sha="$(git ls-remote https://github.com/${r.slug}.git HEAD | awk '{print $1}')" && printf '%s\\t%s\\n' '${r.id}' "$sha" > "/tmp/sha-${r.id}") &`,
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

export function pinnedCorporaMounts(): Array<{ id: string; dir: Directory }> {
  return PINNED_CORPORA.map((corpus) => ({
    id: corpus.id,
    dir: unpackTarSubdir(dag.http(corpus.url), corpus.subdir),
  }))
}

export async function runWorkspaceCorpus(
  javaAnalyzerBin: File,
  reposFilter: string,
): Promise<Directory> {
  const selected = selectWorkspaceRepos(reposFilter)
  const headShas = await resolveGithubHeadShas(selected)

  const inspections = await Promise.all(
    selected.map(async (repo) => {
      const sha = headShas.get(repo.id)
      const archiveUrl = sha
        ? `https://github.com/${repo.slug}/archive/${sha}.tar.gz`
        : `https://github.com/${repo.slug}/archive/HEAD.tar.gz`
      const unpacked = unpackTarRoot(dag.http(archiveUrl))

      const outDir = await dag
        .container()
        .from(IMAGES.debianSlim)
        .withFile("/usr/local/bin/java-analyzer", javaAnalyzerBin)
        .withMountedDirectory("/repo", unpacked)
        .withExec([
          "sh",
          "-ec",
          `mkdir -p /out && start_ms="$(date +%s%3N)" && /usr/local/bin/java-analyzer inspect --json --show-errors /repo > /out/inspect.json && end_ms="$(date +%s%3N)" && printf '%s' "$((end_ms - start_ms))" > /out/elapsed.ms`,
        ])
        .directory("/out")
        .sync()

      const elapsedMs = (await outDir.file("elapsed.ms").contents()).trim()
      return {
        id: repo.id,
        jsonFile: outDir.file("inspect.json"),
        elapsedMs,
      }
    }),
  )

  const timingsTsv = inspections
    .map((item) => `${item.id}\t${item.elapsedMs}\n`)
    .join("")

  let merged = dag.directory().withNewFile("timings.tsv", timingsTsv)
  for (const item of inspections) {
    merged = merged.withFile(`${item.id}.json`, item.jsonFile)
  }
  return merged
}
