import { EventEmitter } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import type { ChildProcess } from "node:child_process";
import pino from "pino";
import { afterEach, describe, expect, test, vi } from "vitest";

// A GitLab-distributed brand: releases come from /api/v4/projects/:id/releases asset links.
vi.mock("@frogg/branding", async () => {
  const { resolveBrandManifest } = await import("@frogg/branding/schema");
  return {
    brand: resolveBrandManifest({
      schemaVersion: 1,
      id: "acme",
      name: "Acme Studio",
      applicationId: "com.acme.studio",
      daemonPort: 10099,
      assets: { icon: "icon.png" },
      distribution: { gitlab: { host: "https://git.acme.test", project: "studio/tools/acme" } },
    }),
  };
});

const { brand } = await import("@frogg/branding");
const { BetaChannelService, sha256Hex } = await import("./beta-channel-service.js");
const { fetchBetaRelease, selectGitLabRelease } = await import("./beta-release.js");

const API = "https://git.acme.test/api/v4/projects/studio%2Ftools%2Facme/releases";
const PKG =
  "https://git.acme.test/api/v4/projects/studio%2Ftools%2Facme/packages/generic/acme-beta";
const beta = brand.channels.beta;
const dirs: string[] = [];
function makeDir(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "beta-channel-gitlab-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function installScript(daemonPrefix: string): string {
  return [
    "#!/usr/bin/env bash",
    "# BEGIN BRAND DEFAULTS",
    `BRAND_ID='${beta.id}'`,
    `BRAND_APPLICATION_ID='${beta.applicationId}'`,
    "BRAND_ENV_PREFIX='ACME_BETA'",
    `BRAND_SERVICE='${beta.serviceName}'`,
    `BRAND_DAEMON_PREFIX='${daemonPrefix}'`,
    "BRAND_CHANNEL='beta'",
    "# END BRAND DEFAULTS",
  ].join("\n");
}
const script = installScript(beta.daemonArtifactPrefix);

function listing() {
  const links = (version: string) => [
    { name: "install.sh", url: `${PKG}/${version}/install.sh` },
    {
      name: "SHA256SUMS",
      url: "https://ignored.test",
      direct_asset_url: `${PKG}/${version}/SHA256SUMS`,
    },
  ];
  return [
    { tag_name: "v1.6.6-acme.1", assets: { links: links("1.6.6-acme.1") } },
    { tag_name: "v1.6.5-beta.2", assets: { links: links("1.6.5-beta.2") } },
    {
      tag_name: "v1.6.5-beta.10",
      released_at: "2026-09-01T00:00:00Z",
      assets: { links: links("1.6.5-beta.10") },
    },
    { tag_name: "v1.7.0-beta.1", upcoming_release: true, assets: { links: [] } },
  ];
}

function gitlabFetch(
  seen: { url: string; headers: Record<string, string> }[],
  sums?: string,
  body = script,
) {
  const files: Record<string, string> = {
    [`${PKG}/1.6.5-beta.10/install.sh`]: body,
    [`${PKG}/1.6.5-beta.10/SHA256SUMS`]: sums ?? `${sha256Hex(Buffer.from(body))}  install.sh\n`,
  };
  return (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input);
    seen.push({ url, headers: (init?.headers ?? {}) as Record<string, string> });
    if (url.startsWith(`${API}?`)) return Response.json(listing());
    const content = files[url];
    return content === undefined ? new Response("missing", { status: 404 }) : new Response(content);
  }) as typeof fetch;
}

function fakeSpawn() {
  const calls: string[][] = [];
  const envs: NodeJS.ProcessEnv[] = [];
  const spawnScript = ((command: string, args: string[], options: { env: NodeJS.ProcessEnv }) => {
    calls.push([command, ...args]);
    envs.push(options.env);
    const child = new EventEmitter() as ChildProcess;
    const stdout = new PassThrough();
    const stderr = new PassThrough();
    Object.assign(child, { stdout, stderr, kill: () => true });
    setImmediate(() => {
      stdout.end();
      stderr.end();
      setImmediate(() => child.emit("close", 0, null));
    });
    return child;
  }) as ConstructorParameters<typeof BetaChannelService>[0]["spawnScript"];
  return { calls, envs, spawnScript };
}

describe("GitLab beta releases", () => {
  test("selects the newest published beta by version and maps asset links", () => {
    const release = selectGitLabRelease(listing());
    expect(release).toMatchObject({ version: "1.6.5-beta.10", tagName: "v1.6.5-beta.10" });
    expect(release?.assets.find((a) => a.name === "SHA256SUMS")?.browser_download_url).toBe(
      `${PKG}/1.6.5-beta.10/SHA256SUMS`,
    );
    expect(selectGitLabRelease(listing(), "1.6.5-beta.2")?.tagName).toBe("v1.6.5-beta.2");
    expect(selectGitLabRelease(listing(), "1.6.6-acme.1")).toBeNull();
  });

  test("sends <PREFIX>_RELEASES_TOKEN as PRIVATE-TOKEN to the GitLab host", async () => {
    const seen: { url: string; headers: Record<string, string> }[] = [];
    const release = await fetchBetaRelease({
      env: { ACME_RELEASES_TOKEN: "glpat-read", ACME_GITHUB_TOKEN: "ghp-unused" },
      fetchImpl: gitlabFetch(seen),
    });
    expect(release?.version).toBe("1.6.5-beta.10");
    expect(seen[0]?.url).toBe(`${API}?per_page=50`);
    expect(seen[0]?.headers["PRIVATE-TOKEN"]).toBe("glpat-read");
    expect(seen[0]?.headers.authorization).toBeUndefined();
  });

  test("installs the beta with install.sh verified against SHA256SUMS", async () => {
    const seen: { url: string; headers: Record<string, string> }[] = [];
    const spawn = fakeSpawn();
    const messages: { type: string; payload: { status?: string; error?: string | null } }[] = [];
    const service = new BetaChannelService({
      logger: pino({ level: "silent" }),
      env: { PATH: "/usr/bin" },
      platform: "linux",
      homedir: makeDir(),
      tmpdir: makeDir(),
      selfChannel: "stable",
      isDocker: () => false,
      probeDaemon: async () => null,
      fetchImpl: gitlabFetch(seen),
      spawnScript: spawn.spawnScript,
    });
    service.setBroadcaster((msg) => messages.push(msg as never));
    service.install();
    await service.idle();
    expect(spawn.calls).toHaveLength(1);
    expect(
      messages.find((m) => m.type === "daemon.beta_channel.run.completed")?.payload,
    ).toMatchObject({ status: "succeeded" });
    expect(seen.map((entry) => entry.url)).toContain(`${PKG}/1.6.5-beta.10/SHA256SUMS`);
  });

  test("refuses a script the release's SHA256SUMS does not match", async () => {
    const spawn = fakeSpawn();
    const messages: { type: string; payload: { status?: string; error?: string | null } }[] = [];
    const service = new BetaChannelService({
      logger: pino({ level: "silent" }),
      env: { PATH: "/usr/bin" },
      platform: "linux",
      homedir: makeDir(),
      tmpdir: makeDir(),
      selfChannel: "stable",
      isDocker: () => false,
      probeDaemon: async () => null,
      fetchImpl: gitlabFetch([], `${"f".repeat(64)}  install.sh\n`),
      spawnScript: spawn.spawnScript,
    });
    service.setBroadcaster((msg) => messages.push(msg as never));
    service.install();
    await service.idle();
    expect(spawn.calls).toHaveLength(0);
    expect(
      messages.find((m) => m.type === "daemon.beta_channel.run.completed")?.payload.error,
    ).toContain("checksum mismatch");
  });

  test("refuses an install.sh that downloads another channel's daemon bundles", async () => {
    expect(beta.daemonArtifactPrefix).toBe("acme-beta-daemon");
    const spawn = fakeSpawn();
    const messages: { type: string; payload: { status?: string; error?: string | null } }[] = [];
    const service = new BetaChannelService({
      logger: pino({ level: "silent" }),
      env: { PATH: "/usr/bin" },
      platform: "linux",
      homedir: makeDir(),
      tmpdir: makeDir(),
      selfChannel: "stable",
      isDocker: () => false,
      probeDaemon: async () => null,
      fetchImpl: gitlabFetch([], undefined, installScript("acme-daemon")),
      spawnScript: spawn.spawnScript,
    });
    service.setBroadcaster((msg) => messages.push(msg as never));
    service.install();
    await service.idle();
    expect(spawn.calls).toHaveLength(0);
    expect(
      messages.find((m) => m.type === "daemon.beta_channel.run.completed")?.payload.error,
    ).toContain("installs acme-daemon bundles, not acme-beta-daemon");
  });

  test("hands this daemon's release token to install.sh under the beta's names", async () => {
    const spawn = fakeSpawn();
    const service = new BetaChannelService({
      logger: pino({ level: "silent" }),
      env: { PATH: "/usr/bin", ACME_RELEASES_TOKEN: "glpat-read", ACME_HOME: "/stable" },
      platform: "linux",
      homedir: makeDir(),
      tmpdir: makeDir(),
      selfChannel: "stable",
      isDocker: () => false,
      probeDaemon: async () => null,
      fetchImpl: gitlabFetch([]),
      spawnScript: spawn.spawnScript,
    });
    service.install();
    await service.idle();
    expect(spawn.envs[0]).toMatchObject({
      ACME_BETA_RELEASES_TOKEN: "glpat-read",
      FROGG_RELEASES_TOKEN: "glpat-read",
    });
    expect(spawn.envs[0]?.ACME_RELEASES_TOKEN).toBeUndefined();
    expect(spawn.envs[0]?.ACME_HOME).toBeUndefined();
  });

  test("a private project without a token names the variable instead of the raw HTTP error", async () => {
    for (const status of [401, 403, 404]) {
      const denied = (async () => new Response("", { status })) as typeof fetch;
      await expect(fetchBetaRelease({ env: {}, fetchImpl: denied })).rejects.toThrow(
        `release check needs ACME_RELEASES_TOKEN (the project is private; HTTP ${status})`,
      );
    }
    const denied = (async () => new Response("", { status: 403 })) as typeof fetch;
    await expect(
      fetchBetaRelease({ env: { ACME_RELEASES_TOKEN: "glpat-bad" }, fetchImpl: denied }),
    ).rejects.toThrow("release check failed: HTTP 403");
    const broken = (async () => new Response("", { status: 500 })) as typeof fetch;
    await expect(fetchBetaRelease({ env: {}, fetchImpl: broken })).rejects.toThrow(
      "release check failed: HTTP 500",
    );
  });
});
