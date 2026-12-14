/**
 * Reading a GitLab project's release listing (`GET /api/v4/projects/:id/releases`), shared by
 * the desktop beta-app installer and the daemon's beta channel service. GitHub listings keep
 * their own readers next to these callers.
 *
 * A GitLab release carries its files as asset *links* (`assets.links[]`), each with the exact
 * file name and a URL into the project's generic package registry. GitLab has no per-asset
 * digest, so callers verify downloads against the release's `SHA256SUMS` manifests.
 */

import { channelOfVersion, compareVersionStrings, parseVersion } from "./release-version.js";

export interface ListedReleaseAsset {
  name: string;
  url: string;
}

export interface ListedRelease {
  tag: string;
  /** The tag's version, without the leading `v`. */
  version: string;
  channel: "stable" | "beta";
  htmlUrl: string | null;
  publishedAt: string | null;
  assets: ListedReleaseAsset[];
}

/** Checksum manifests a release publishes: the full set, and the desktop installers only. */
export const RELEASE_CHECKSUM_ASSET = "SHA256SUMS";
export const DESKTOP_CHECKSUM_ASSET = "SHA256SUMS-desktop";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function readLinks(assets: unknown): ListedReleaseAsset[] {
  const links = isRecord(assets) ? assets.links : null;
  if (!Array.isArray(links)) return [];
  return links.flatMap((link): ListedReleaseAsset[] => {
    if (!isRecord(link) || typeof link.name !== "string") return [];
    const url =
      typeof link.direct_asset_url === "string" && link.direct_asset_url
        ? link.direct_asset_url
        : link.url;
    if (typeof url !== "string" || !url.startsWith("https://")) return [];
    return [{ name: link.name, url }];
  });
}

/**
 * Published releases from a GitLab `/releases` response, newest version first. Upcoming
 * releases (a future `released_at`) and tags that are not release versions are skipped.
 */
export function readGitLabReleases(raw: unknown): ListedRelease[] {
  if (!Array.isArray(raw)) throw new Error("release listing returned unexpected JSON");
  const releases = raw.flatMap((entry): ListedRelease[] => {
    if (!isRecord(entry) || typeof entry.tag_name !== "string") return [];
    if (entry.upcoming_release === true) return [];
    const version = parseVersion(entry.tag_name)?.raw;
    const channel = version ? channelOfVersion(version) : null;
    if (!version || !channel) return [];
    const links = isRecord(entry._links) ? entry._links : {};
    return [
      {
        tag: entry.tag_name,
        version,
        channel,
        htmlUrl: typeof links.self === "string" ? links.self : null,
        publishedAt: typeof entry.released_at === "string" ? entry.released_at : null,
        assets: readLinks(entry.assets),
      },
    ];
  });
  return releases.sort((a, b) => -compareVersionStrings(a.version, b.version));
}

/** Newest GitLab beta release, or the exact `version` when given. */
export function selectGitLabBetaRelease(raw: unknown, version?: string): ListedRelease | null {
  const wanted = version ? (parseVersion(version)?.raw ?? null) : null;
  if (version && !wanted) throw new Error(`not a version: ${version}`);
  return (
    readGitLabReleases(raw).find(
      (release) => release.channel === "beta" && (!wanted || release.version === wanted),
    ) ?? null
  );
}

/** Request headers for a GitLab API or package download, with an optional read token. */
export function gitLabRequestHeaders(
  token: string | null | undefined,
  userAgent?: string,
): Record<string, string> {
  return {
    accept: "application/json",
    ...(userAgent ? { "user-agent": userAgent } : {}),
    ...(token ? { "PRIVATE-TOKEN": token } : {}),
  };
}

/** True when `url` is on the GitLab host, so a read token may be sent to it. */
export function isGitLabHostUrl(url: string, host: string): boolean {
  try {
    return new URL(url).origin === new URL(host).origin;
  } catch {
    return false;
  }
}

/** `sha256sum` output: `<hex>  <name>` (binary mode `*name` and `./name` accepted). */
export function parseSha256Sums(text: string): Map<string, string> {
  const sums = new Map<string, string>();
  for (const line of text.split(/\r?\n/)) {
    const match = /^([0-9a-fA-F]{64})\s+\*?(?:\.\/)?(.+?)\s*$/.exec(line);
    if (match) sums.set(match[2]!, match[1]!.toLowerCase());
  }
  return sums;
}

const MAX_REDIRECTS = 5;

/**
 * `fetch` that keeps a GitLab `PRIVATE-TOKEN` on the GitLab origin: redirects (package files
 * can redirect to object storage) are followed by hand and the token is dropped once the
 * request leaves the origin it was meant for.
 */
export async function fetchWithScopedToken(
  fetchImpl: typeof fetch,
  url: string,
  init: RequestInit & { headers?: Record<string, string> },
): Promise<Response> {
  let current = url;
  let headers = { ...init.headers };
  const origin = new URL(url).origin;
  for (let hop = 0; ; hop += 1) {
    const response = await fetchImpl(current, { ...init, headers, redirect: "manual" });
    const location = response.headers.get("location");
    if (response.status < 300 || response.status >= 400 || !location) return response;
    if (hop >= MAX_REDIRECTS) throw new Error(`too many redirects fetching ${url}`);
    const next = new URL(location, current);
    if (next.protocol !== "https:") throw new Error(`refusing a non-HTTPS redirect for ${url}`);
    if (next.origin !== origin) {
      headers = Object.fromEntries(
        Object.entries(headers).filter(([key]) => key.toLowerCase() !== "private-token"),
      );
    }
    current = next.toString();
  }
}
