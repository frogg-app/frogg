// Release ordering comes from the shared module, not npm `semver`: a downstream
// rebuild tag (`1.3.5-acme.2`) is formally a prerelease and plain semver would rank
// it below `1.3.5`, so an update between two rebuilds reads as "up to date".
import {
  compareVersionStrings,
  isStableVersion,
  parseVersion,
} from "@frogg/protocol/release-version";
import {
  fetchReleaseDescriptor,
  parseReleaseDescriptor,
  selectElectronUpdatePath,
} from "./release-descriptor.js";
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";
import { randomUUID } from "node:crypto";

/** electron-updater reads this config for download cache metadata even with setFeedURL. */
export function writeElectronUpdateConfig(
  userDataPath: string,
  updateUrl: string,
  cacheName: string,
): string {
  const url = new URL(updateUrl);
  if (url.protocol !== "https:") throw new Error("Electron update URL must use HTTPS.");
  const directory = path.join(userDataPath, "updater");
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  const destination = path.join(directory, "app-update.yml");
  const temporary = `${destination}.${randomUUID()}.tmp`;
  // JSON is valid YAML and escapes URLs/cache names without interpolation hazards.
  writeFileSync(
    temporary,
    JSON.stringify({ provider: "generic", url: updateUrl, updaterCacheDirName: cacheName }),
    { mode: 0o600 },
  );
  renameSync(temporary, destination);
  return destination;
}

/**
 * A GitLab distribution's electron-updater feed: the generic package `<updates>/<channel>/`,
 * where `channel` is the running build's own channel, so a beta app follows beta and a stable
 * app follows stable.
 */
export interface GitLabUpdateFeed {
  updateFeedBase: string;
  buildChannel: "stable" | "beta";
}

export function gitLabUpdateFeedUrl(feed: GitLabUpdateFeed): string {
  return `${feed.updateFeedBase.replace(/\/+$/, "")}/${feed.buildChannel}/`;
}

/** App-only production releases share a branded feed; metadata channels stay Electron-specific. */
export function resolveElectronUpdateUrl(
  override: string | undefined,
  releaseBase: string | null,
  gitlab?: GitLabUpdateFeed | null,
): string | null {
  if (override?.trim()) return override.trim();
  if (gitlab) return gitLabUpdateFeedUrl(gitlab);
  return releaseBase ? `${releaseBase.replace(/\/$/, "")}/latest/download` : null;
}

export const UPDATE_RATE_LIMITED_MESSAGE =
  "GitHub is rate-limiting update checks from this network. Try again in a few minutes.";

/** GitHub answers a throttled feed request with 429 and an HTML page the user should not see. */
export function isUpdateRateLimitError(error: unknown): boolean {
  if (typeof error !== "object" || error === null) return false;
  if ("statusCode" in error && error.statusCode === 429) return true;
  return error instanceof Error && /^429\b|\(429\)/.test(error.message);
}

export interface ElectronUpdateFeed {
  url: string;
  channel: "electron-latest" | "electron-beta";
}

/**
 * The electron-updater channel, always set explicitly. Left unset, electron-updater derives it
 * from the app version's prerelease tag, and a stamped GitLab stable build (`1.6.6-acme.1`) would
 * request `acme.yml`. A GitLab build follows its own build channel whatever the release-channel
 * setting says: the beta app is a separate install.
 */
export function electronUpdaterChannel(input: {
  releaseChannel: "stable" | "beta";
  gitlab?: GitLabUpdateFeed | null;
}): ElectronUpdateFeed["channel"] {
  const channel = input.gitlab ? input.gitlab.buildChannel : input.releaseChannel;
  return channel === "beta" ? "electron-beta" : "electron-latest";
}

async function fetchPublishedReleases(url: string): Promise<unknown> {
  const response = await fetch(url, {
    headers: { Accept: "application/vnd.github+json" },
    signal: AbortSignal.timeout(10_000),
  });
  if (!response.ok) throw new Error(`Release discovery failed (${response.status}).`);
  return response.json();
}

async function resolveLegacyFeed(input: {
  override?: string;
  releaseBase: string | null;
  releaseChannel: "stable" | "beta";
  fetchReleases?: (url: string) => Promise<unknown>;
}): Promise<ElectronUpdateFeed | null> {
  const url = resolveElectronUpdateUrl(input.override, input.releaseBase);
  if (!url) return null;
  if (new URL(url).protocol !== "https:") throw new Error("Electron update URL must use HTTPS.");
  const channel = input.releaseChannel === "beta" ? "electron-beta" : "electron-latest";
  // An explicit generic feed owns its channel routing. Stable releases use GitHub's latest alias.
  if (input.override?.trim() || input.releaseChannel === "stable") return { url, channel };
  const base = new URL(input.releaseBase!);
  const repository = /^\/([^/]+)\/([^/]+)\/releases\/?$/.exec(base.pathname);
  if (base.hostname !== "github.com" || !repository) return { url, channel };
  const releases = await (input.fetchReleases ?? fetchPublishedReleases)(
    `https://api.github.com/repos/${repository[1]}/${repository[2]}/releases?per_page=100`,
  );
  if (!Array.isArray(releases)) throw new Error("Unexpected release discovery response.");
  const candidates = releases
    .flatMap((release: unknown) => {
      if (!release || typeof release !== "object") return [];
      const value = release as Record<string, unknown>;
      if (value.draft !== false || typeof value.tag_name !== "string") return [];
      const version = parseVersion(value.tag_name)?.raw;
      if (!version) return [];
      // The beta app is its own install: a stable release carries none of its payloads.
      if (isStableVersion(version)) return [];
      return [{ tag: value.tag_name, version }];
    })
    .sort((a, b) => -compareVersionStrings(a.version, b.version));
  const release = candidates[0];
  if (!release) throw new Error("No published beta release is available.");
  return {
    url: `${input.releaseBase!.replace(/\/$/, "")}/download/${encodeURIComponent(release.tag)}`,
    // A downstream rebuild of a stable release is still stable, so classify by
    // the upstream prerelease channel rather than by "has a suffix".
    channel: isStableVersion(release.version) ? "electron-latest" : "electron-beta",
  };
}

/** Published JSON selects a version-pinned feed; payload names and hashes come from its manifests. */
export async function resolveElectronUpdateFeed(input: {
  override?: string;
  releaseBase: string | null;
  releaseChannel: "stable" | "beta";
  fetchReleases?: (url: string) => Promise<unknown>;
  currentVersion?: string;
  fetchDescriptor?: (url: string) => Promise<unknown | null>;
  /** Set for a GitLab distribution; its generic-package feed replaces the GitHub lookups. */
  gitlab?: GitLabUpdateFeed | null;
}): Promise<ElectronUpdateFeed | null> {
  if (!input.override?.trim() && input.gitlab) {
    const url = gitLabUpdateFeedUrl(input.gitlab);
    if (new URL(url).protocol !== "https:") throw new Error("Electron update URL must use HTTPS.");
    return { url, channel: electronUpdaterChannel(input) };
  }
  const legacy = await resolveLegacyFeed(input);
  if (!legacy) return null;
  if (input.override?.trim()) return { ...legacy, channel: electronUpdaterChannel(input) };
  const base = new URL(input.releaseBase!);
  if (base.hostname !== "github.com" || !/^\/[^/]+\/[^/]+\/releases\/?$/.test(base.pathname))
    return legacy;
  const raw = await (input.fetchDescriptor ?? fetchReleaseDescriptor)(`${legacy.url}/release.json`);
  if (raw === null) return legacy;
  const descriptor = parseReleaseDescriptor(raw);
  const update = selectElectronUpdatePath(descriptor);
  if (
    !input.currentVersion ||
    !parseVersion(input.currentVersion) ||
    compareVersionStrings(input.currentVersion, update.minimumClientVersion) < 0
  ) {
    throw new Error(
      `This release requires a manual upgrade from clients older than ${update.minimumClientVersion}.`,
    );
  }
  if (input.releaseChannel === "stable" && descriptor.channel !== "stable") {
    throw new Error("Stable update feed points to a prerelease.");
  }
  const url = `${input.releaseBase!.replace(/\/$/, "")}/download/v${descriptor.version}`;
  if (input.releaseChannel === "beta" && url !== legacy.url) {
    throw new Error("Release descriptor version does not match the selected release.");
  }
  return { url, channel: update.channel };
}
