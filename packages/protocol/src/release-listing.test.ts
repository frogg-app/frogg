import { describe, expect, it } from "vitest";
import {
  fetchWithScopedToken,
  gitLabRequestHeaders,
  isGitLabHostUrl,
  parseSha256Sums,
  readGitLabReleases,
  selectGitLabBetaRelease,
} from "./release-listing.js";

const PKG = "https://git.example.test/api/v4/projects/a%2Fb/packages/generic";

const listing = [
  {
    tag_name: "v1.5.45-acme.5",
    released_at: "2026-09-01T00:00:00Z",
    _links: { self: "https://git.example.test/a/b/-/releases/v1.5.45-acme.5" },
    assets: {
      links: [
        {
          name: "install.sh",
          url: "https://ignored.test/x",
          direct_asset_url: `${PKG}/acme/1.5.45-acme.5/install.sh`,
        },
        { name: "insecure", url: "http://git.example.test/insecure" },
      ],
    },
  },
  {
    tag_name: "v1.6.6-beta.4",
    assets: { links: [{ name: "SHA256SUMS", url: `${PKG}/acme-beta/1.6.6-beta.4/SHA256SUMS` }] },
  },
  { tag_name: "v1.6.6-beta.10", assets: { links: [] } },
  { tag_name: "v1.7.0-beta.1", upcoming_release: true, assets: { links: [] } },
  { tag_name: "nightly-build", assets: { links: [] } },
];

describe("readGitLabReleases", () => {
  it("classifies channels, orders by version and maps https asset links", () => {
    const releases = readGitLabReleases(listing);
    expect(releases.map((r) => [r.version, r.channel])).toEqual([
      ["1.6.6-beta.10", "beta"],
      ["1.6.6-beta.4", "beta"],
      ["1.5.45-acme.5", "stable"],
    ]);
    const stable = releases[2]!;
    expect(stable.assets).toEqual([
      { name: "install.sh", url: `${PKG}/acme/1.5.45-acme.5/install.sh` },
    ]);
    expect(stable.htmlUrl).toContain("/-/releases/v1.5.45-acme.5");
    expect(() => readGitLabReleases({ message: "401 Unauthorized" })).toThrow();
  });

  it("selects the newest beta or an exact beta version", () => {
    expect(selectGitLabBetaRelease(listing)?.tag).toBe("v1.6.6-beta.10");
    expect(selectGitLabBetaRelease(listing, "v1.6.6-beta.4")?.assets[0]?.name).toBe("SHA256SUMS");
    expect(selectGitLabBetaRelease(listing, "1.5.45-acme.5")).toBeNull();
  });
});

describe("GitLab request helpers", () => {
  it("sends the token only when given and scopes it to the host", () => {
    expect(gitLabRequestHeaders("t")["PRIVATE-TOKEN"]).toBe("t");
    expect(gitLabRequestHeaders(null)["PRIVATE-TOKEN"]).toBeUndefined();
    expect(isGitLabHostUrl(`${PKG}/x`, "https://git.example.test")).toBe(true);
    expect(isGitLabHostUrl("https://git.example.test.evil/x", "https://git.example.test")).toBe(
      false,
    );
  });

  it("drops PRIVATE-TOKEN when a redirect leaves the origin", async () => {
    const seen: [string, string | null][] = [];
    const fetchImpl = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      seen.push([url, new Headers(init?.headers).get("PRIVATE-TOKEN")]);
      if (url.endsWith("/a"))
        return new Response(null, { status: 302, headers: { location: "/b" } });
      if (url.endsWith("/b"))
        return new Response(null, { status: 302, headers: { location: "https://blob.test/c" } });
      return new Response("ok");
    }) as typeof fetch;
    const response = await fetchWithScopedToken(fetchImpl, "https://git.example.test/a", {
      headers: { "PRIVATE-TOKEN": "t" },
    });
    expect(await response.text()).toBe("ok");
    expect(seen).toEqual([
      ["https://git.example.test/a", "t"],
      ["https://git.example.test/b", "t"],
      ["https://blob.test/c", null],
    ]);
  });

  it("parses sha256sum output", () => {
    const sums = parseSha256Sums(`${"a".repeat(64)}  ./one.sh\n${"B".repeat(64)} *two.dmg\njunk\n`);
    expect(sums.get("one.sh")).toBe("a".repeat(64));
    expect(sums.get("two.dmg")).toBe("b".repeat(64));
  });
});
