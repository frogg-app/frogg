import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, it, expect, vi } from "vitest";
import { channelOfVersion } from "@frogg/protocol/release-version";
import {
  electronUpdaterChannel,
  isUpdateRateLimitError,
  writeElectronUpdateConfig,
  resolveElectronUpdateUrl,
  resolveElectronUpdateFeed as resolveFeed,
} from "./app-update-config.js";

const resolveElectronUpdateFeed = (input: Parameters<typeof resolveFeed>[0]) =>
  resolveFeed({ currentVersion: "0.6.9", fetchDescriptor: async () => null, ...input });

it("provides updater download cache metadata for an explicitly configured feed", () => {
  const root = mkdtempSync(path.join(tmpdir(), "electron-update-config-"));
  try {
    const file = writeElectronUpdateConfig(
      root,
      "https://updates.example/electron",
      "example-electron-updater",
    );
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual({
      provider: "generic",
      url: "https://updates.example/electron",
      updaterCacheDirName: "example-electron-updater",
    });
    expect(readdirSync(path.dirname(file))).toEqual(["app-update.yml"]);
    expect(() =>
      writeElectronUpdateConfig(root, "http://updates.example", "example-electron-updater"),
    ).toThrow("HTTPS");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

it("uses the production release feed unless an explicit override is configured", () => {
  expect(resolveElectronUpdateUrl(undefined, "https://github.com/frogg-app/frogg/releases")).toBe(
    "https://github.com/frogg-app/frogg/releases/latest/download",
  );
  expect(resolveElectronUpdateUrl(" https://updates.example.com/frogg ", null)).toBe(
    "https://updates.example.com/frogg",
  );
  expect(resolveElectronUpdateUrl(undefined, null)).toBeNull();
});

const releaseBase = "https://github.com/frogg-app/frogg/releases";

it("discovers beta tags independently of GitHub's stable latest download alias", async () => {
  const fetchReleases = vi.fn(async () => [
    { tag_name: "v0.6.0", draft: false },
    { tag_name: "v0.7.0-beta.2", draft: false },
    { tag_name: "v0.7.0-beta.1", draft: false },
    { tag_name: "v9.0.0", draft: true },
    { tag_name: "not-semver", draft: false },
  ]);
  await expect(
    resolveElectronUpdateFeed({ releaseBase, releaseChannel: "beta", fetchReleases }),
  ).resolves.toEqual({
    url: `${releaseBase}/download/v0.7.0-beta.2`,
    channel: "electron-beta",
  });
  expect(fetchReleases).toHaveBeenCalledWith(
    "https://api.github.com/repos/frogg-app/frogg/releases?per_page=100",
  );
});

it("keeps the beta app on betas when a newer stable release exists", async () => {
  // frogg beta is a separate install; a stable release carries none of its payloads.
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      fetchReleases: async () => [
        { tag_name: "v0.7.0-beta.2", draft: false },
        { tag_name: "v0.7.0", draft: false },
        { tag_name: "v0.7.1-acme.2", draft: false },
      ],
    }),
  ).resolves.toEqual({ url: `${releaseBase}/download/v0.7.0-beta.2`, channel: "electron-beta" });
});

it("orders betas numerically", async () => {
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      fetchReleases: async () => [
        { tag_name: "v0.7.0-beta.9", draft: false },
        { tag_name: "v0.7.0-beta.10", draft: false },
      ],
    }),
  ).resolves.toEqual({ url: `${releaseBase}/download/v0.7.0-beta.10`, channel: "electron-beta" });
});

it("keeps stable, explicit generic feeds, and disabled distributions out of beta discovery", async () => {
  const fetchReleases = vi.fn(async () => {
    throw new Error("unexpected discovery");
  });
  await expect(
    resolveElectronUpdateFeed({ releaseBase, releaseChannel: "stable", fetchReleases }),
  ).resolves.toEqual({
    url: `${releaseBase}/latest/download`,
    channel: "electron-latest",
  });
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      override: "https://updates.example.com",
      fetchReleases,
    }),
  ).resolves.toEqual({
    url: "https://updates.example.com",
    channel: "electron-beta",
  });
  await expect(
    resolveElectronUpdateFeed({ releaseBase: null, releaseChannel: "beta", fetchReleases }),
  ).resolves.toBeNull();
  expect(fetchReleases).not.toHaveBeenCalled();
});

it("surfaces release discovery failures and rejects insecure overrides", async () => {
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      fetchReleases: async () => [],
    }),
  ).rejects.toThrow("No published beta release");
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      fetchReleases: async () => {
        throw new Error("offline");
      },
    }),
  ).rejects.toThrow("offline");
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      override: "http://updates.example.com",
    }),
  ).rejects.toThrow("HTTPS");
});

function descriptor(version = "0.6.9", minimumClientVersion = "0.6.0") {
  return {
    schemaVersion: 1,
    version,
    channel: version.includes("-") ? "beta" : "stable",
    updatePaths: {
      "electron-updater": {
        mode: "automatic",
        minimumClientVersion,
        channel: version.includes("-") ? "electron-beta" : "electron-latest",
      },
    },
  };
}

it("pins discovery through the product-level release.json", async () => {
  const fetchDescriptor = vi.fn(async () => descriptor());
  await expect(
    resolveElectronUpdateFeed({ releaseBase, releaseChannel: "stable", fetchDescriptor }),
  ).resolves.toEqual({ url: `${releaseBase}/download/v0.6.9`, channel: "electron-latest" });
  expect(fetchDescriptor).toHaveBeenCalledWith(`${releaseBase}/latest/download/release.json`);
});

it("rejects incompatible descriptors and propagates discovery failures", async () => {
  for (const raw of [{}, { ...descriptor(), schemaVersion: 2 }, descriptor("0.7.0-beta.1")]) {
    await expect(
      resolveElectronUpdateFeed({
        releaseBase,
        releaseChannel: "stable",
        fetchDescriptor: async () => raw,
      }),
    ).rejects.toThrow();
  }
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "stable",
      fetchDescriptor: async () => {
        throw new Error("offline");
      },
    }),
  ).rejects.toThrow("offline");
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "beta",
      fetchReleases: async () => [{ tag_name: "v0.6.9-beta.2", draft: false }],
      fetchDescriptor: async () => descriptor("0.6.9-beta.1"),
    }),
  ).rejects.toThrow("does not match");
});

it("requires a manual migration when the supported path raises its minimum client version", async () => {
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "stable",
      currentVersion: "0.6.9",
      fetchDescriptor: async () => descriptor("0.8.0", "0.7.0"),
    }),
  ).rejects.toThrow("manual upgrade");
});

it("ignores unrelated future protocols while retaining this client's valid update path", async () => {
  const release = descriptor();
  const raw = {
    ...release,
    updatePaths: {
      ...release.updatePaths,
      "future-updater": { mode: "automatic", metadata: "future.json" },
    },
  };
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "stable",
      fetchDescriptor: async () => raw,
    }),
  ).resolves.toEqual({ url: `${releaseBase}/download/v0.6.9`, channel: "electron-latest" });
});

it("honors explicit migration instructions after the application architecture changes", async () => {
  const raw = {
    schemaVersion: 1,
    version: "0.8.0",
    channel: "stable",
    updatePaths: {
      "electron-updater": {
        mode: "manual",
        message: "Download the new installer from the release page.",
      },
      "future-updater": { mode: "automatic", metadata: "future.json" },
    },
  };
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "stable",
      fetchDescriptor: async () => raw,
    }),
  ).rejects.toThrow("Download the new installer");
  await expect(
    resolveElectronUpdateFeed({
      releaseBase,
      releaseChannel: "stable",
      fetchDescriptor: async () => ({
        ...raw,
        updatePaths: { "future-updater": raw.updatePaths["future-updater"] },
      }),
    }),
  ).rejects.toThrow("no compatible automatic update path");
});

describe("isUpdateRateLimitError", () => {
  it("recognises electron-updater and release-discovery 429s only", () => {
    expect(
      isUpdateRateLimitError(Object.assign(new Error("HTTP error"), { statusCode: 429 })),
    ).toBe(true);
    expect(isUpdateRateLimitError(new Error('429 "method: GET url: https://github.com/x"'))).toBe(
      true,
    );
    expect(isUpdateRateLimitError(new Error("Release discovery failed (429)."))).toBe(true);
    expect(isUpdateRateLimitError(new Error("Release discovery failed (404)."))).toBe(false);
    expect(isUpdateRateLimitError(new Error("version 1.4290.0"))).toBe(false);
    expect(isUpdateRateLimitError(null)).toBe(false);
  });
});

describe("GitLab distribution feed", () => {
  const updateFeedBase =
    "https://git.example.test/api/v4/projects/studio%2Ftools%2Facme/packages/generic/acme-updates";

  it("routes each build to its own channel's generic package without GitHub lookups", async () => {
    const fetchReleases = vi.fn();
    const fetchDescriptor = vi.fn();
    for (const buildChannel of ["stable", "beta"] as const) {
      // The release-channel setting does not move a GitLab build off its own channel.
      await expect(
        resolveFeed({
          releaseBase: "https://git.example.test/studio/tools/acme/-/releases",
          releaseChannel: buildChannel === "beta" ? "stable" : "beta",
          gitlab: { updateFeedBase, buildChannel },
          fetchReleases,
          fetchDescriptor,
        }),
      ).resolves.toEqual({
        url: `${updateFeedBase}/${buildChannel}/`,
        channel: buildChannel === "beta" ? "electron-beta" : "electron-latest",
      });
    }
    expect(fetchReleases).not.toHaveBeenCalled();
    expect(fetchDescriptor).not.toHaveBeenCalled();
    expect(
      resolveElectronUpdateUrl(undefined, null, {
        updateFeedBase: `${updateFeedBase}/`,
        buildChannel: "beta",
      }),
    ).toBe(`${updateFeedBase}/beta/`);
  });

  it("FROGG_ELECTRON_UPDATE_URL still overrides the GitLab feed", async () => {
    const gitlab = { updateFeedBase, buildChannel: "stable" as const };
    expect(resolveElectronUpdateUrl("https://mirror.example/feed", null, gitlab)).toBe(
      "https://mirror.example/feed",
    );
    await expect(
      resolveElectronUpdateFeed({
        override: "https://mirror.example/feed",
        releaseBase: null,
        releaseChannel: "stable",
        gitlab,
      }),
    ).resolves.toEqual({ url: "https://mirror.example/feed", channel: "electron-latest" });
  });

  it("refuses a non-HTTPS GitLab feed", async () => {
    await expect(
      resolveFeed({
        releaseBase: null,
        releaseChannel: "stable",
        gitlab: { updateFeedBase: "http://git.example/feed", buildChannel: "stable" },
      }),
    ).rejects.toThrow("HTTPS");
  });

  it("sets the channel explicitly for stamped GitLab versions, never gl.yml", async () => {
    // `gl-release-channel.mjs stamp` writes the tag's full version into the app, so the running
    // app reports 1.6.6-acme.1 or 1.6.6-beta.2. electron-release-manifests.mjs names the feed files
    // after channelOfVersion of that same version.
    const cases = [
      { version: "1.6.6-acme.1", buildChannel: "stable", files: ["electron-latest.yml"] },
      { version: "1.6.6-acme.12", buildChannel: "stable", files: ["electron-latest-linux.yml"] },
      { version: "1.6.6-beta.2", buildChannel: "beta", files: ["electron-beta.yml"] },
    ] as const;
    for (const { version, buildChannel, files } of cases) {
      expect(channelOfVersion(version)).toBe(buildChannel);
      const gitlab = { updateFeedBase, buildChannel };
      for (const releaseChannel of ["stable", "beta"] as const) {
        const channel = electronUpdaterChannel({ releaseChannel, gitlab });
        expect(channel).toBe(buildChannel === "beta" ? "electron-beta" : "electron-latest");
        const feed = await resolveFeed({
          releaseBase: null,
          releaseChannel,
          gitlab,
          currentVersion: version,
        });
        expect(feed?.channel).toBe(channel);
        const override = await resolveFeed({
          override: "https://mirror.example/feed",
          releaseBase: null,
          releaseChannel,
          gitlab,
          currentVersion: version,
        });
        expect(override?.channel).toBe(channel);
        for (const file of files) {
          expect(file.startsWith(channel)).toBe(true);
          expect(file).not.toMatch(/^gl/);
        }
      }
    }
    expect(electronUpdaterChannel({ releaseChannel: "beta" })).toBe("electron-beta");
    expect(electronUpdaterChannel({ releaseChannel: "stable", gitlab: null })).toBe(
      "electron-latest",
    );
  });
});
