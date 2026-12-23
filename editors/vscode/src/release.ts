import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import * as path from "node:path";

export const GITHUB_REPO = "java-analyzer/java-analyzer";
export const GITHUB_API_BASE = `https://api.github.com/repos/${GITHUB_REPO}`;

export type VersionSpec =
  | { kind: "latest" }
  | { kind: "nightly" }
  | { kind: "path" }
  | { kind: "tag"; tag: string };
export type ManagedVersionSpec = Exclude<VersionSpec, { kind: "path" }>;
export type ArchiveExt = "tar.gz" | "zip";

const SEMVER_TAG_RE = /^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/;

export function parseVersionSpec(raw: string | undefined): VersionSpec {
  const trimmed = (raw ?? "").trim();
  if (trimmed === "" || trimmed === "latest" || trimmed === "stable") {
    return { kind: "latest" };
  }
  if (trimmed === "nightly") {
    return { kind: "nightly" };
  }
  if (trimmed === "path") {
    return { kind: "path" };
  }
  if (SEMVER_TAG_RE.test(trimmed)) {
    return {
      kind: "tag",
      tag: trimmed.startsWith("v") ? trimmed : `v${trimmed}`,
    };
  }
  throw new Error(
    `Invalid javaAnalyzer.server.version "${trimmed}": expected "latest", "nightly", "path", or a release tag like "v0.1.0".`,
  );
}

export function installedMatchesSpec(
  installed: { tag: string } | undefined,
  spec: ManagedVersionSpec,
): boolean {
  if (!installed) {
    return false;
  }
  if (spec.kind === "nightly") {
    return installed.tag === "nightly";
  }
  if (spec.kind === "tag") {
    return installed.tag === spec.tag;
  }
  return installed.tag !== "nightly";
}

export interface PlatformTarget {
  triple: string;
  archiveExt: ArchiveExt;
  binName: string;
}

export interface InstalledServerMeta {
  tag: string;
  commit?: string;
  builtAt?: string;
  binaryPath: string;
}

export interface BuildInfo {
  tag: string;
  commit: string;
  built_at: string;
}

export function resolvePlatformTarget(
  platform: NodeJS.Platform,
  arch: string,
): PlatformTarget | undefined {
  if (platform === "darwin" && arch === "arm64") {
    return {
      triple: "aarch64-apple-darwin",
      archiveExt: "tar.gz",
      binName: "java-analyzer",
    };
  }
  if (platform === "darwin" && arch === "x64") {
    return {
      triple: "x86_64-apple-darwin",
      archiveExt: "tar.gz",
      binName: "java-analyzer",
    };
  }
  if (platform === "linux" && arch === "x64") {
    return {
      triple: "x86_64-unknown-linux-musl",
      archiveExt: "tar.gz",
      binName: "java-analyzer",
    };
  }
  if (platform === "linux" && arch === "arm64") {
    return {
      triple: "aarch64-unknown-linux-musl",
      archiveExt: "tar.gz",
      binName: "java-analyzer",
    };
  }
  if (platform === "win32" && arch === "x64") {
    return {
      triple: "x86_64-pc-windows-msvc",
      archiveExt: "zip",
      binName: "java-analyzer.exe",
    };
  }
  return undefined;
}

export function buildAssetName(
  tag: string,
  triple: string,
  ext: ArchiveExt,
): string {
  return `java-analyzer-${tag}-${triple}.${ext}`;
}

export function buildExtractedBinaryRelativePath(
  tag: string,
  triple: string,
  binName: string,
): string {
  return path.join(`java-analyzer-${tag}-${triple}`, binName);
}

export function releaseApiUrl(spec: ManagedVersionSpec): string {
  if (spec.kind === "nightly") {
    return `${GITHUB_API_BASE}/releases/tags/nightly`;
  }
  if (spec.kind === "tag") {
    return `${GITHUB_API_BASE}/releases/tags/${encodeURIComponent(spec.tag)}`;
  }
  return `${GITHUB_API_BASE}/releases/latest`;
}

export function parseSha256Sums(
  content: string,
  assetName: string,
): string | undefined {
  for (const rawLine of content.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.length === 0) {
      continue;
    }
    const match = /^([a-fA-F0-9]{64})\s+\*?(.+)$/.exec(line);
    if (!match) {
      continue;
    }
    if (match[2].trim() === assetName) {
      return match[1].toLowerCase();
    }
  }
  return undefined;
}

export async function verifyFileSha256(
  filePath: string,
  expectedHex: string,
): Promise<boolean> {
  const normalizedExpected = expectedHex.trim().toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(normalizedExpected)) {
    return false;
  }

  const hash = createHash("sha256");
  const stream = createReadStream(filePath);
  for await (const chunk of stream) {
    hash.update(chunk);
  }
  return hash.digest("hex").toLowerCase() === normalizedExpected;
}

export function parseBuildInfo(rawJson: string): BuildInfo | undefined {
  try {
    const parsed: unknown = JSON.parse(rawJson);
    if (typeof parsed !== "object" || parsed === null) {
      return undefined;
    }
    const record = parsed as Record<string, unknown>;
    if (
      typeof record.tag === "string" &&
      typeof record.commit === "string" &&
      typeof record.built_at === "string"
    ) {
      return {
        tag: record.tag,
        commit: record.commit,
        built_at: record.built_at,
      };
    }
    return undefined;
  } catch {
    return undefined;
  }
}

export function isUpdateNeeded(
  installedMeta: { tag: string; commit?: string } | undefined,
  remoteTag: string,
  remoteCommit?: string,
): boolean {
  if (!installedMeta) {
    return true;
  }
  if (installedMeta.tag !== remoteTag) {
    return true;
  }
  if (remoteTag === "nightly") {
    return Boolean(remoteCommit && installedMeta.commit !== remoteCommit);
  }
  return false;
}

export function shouldCheckForUpdates(
  lastCheckedMs: number | undefined,
  nowMs: number,
  intervalMs: number,
): boolean {
  if (lastCheckedMs === undefined) {
    return true;
  }
  return nowMs - lastCheckedMs >= intervalMs;
}
