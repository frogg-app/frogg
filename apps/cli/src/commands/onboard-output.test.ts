import { brand } from "@frogg/branding";
import { describe, expect, test } from "vitest";
import { desktopDownloadUrl } from "./onboard-output.js";

describe("desktopDownloadUrl", () => {
  const github = {
    ...brand.distribution,
    provider: "github" as const,
    releaseBase: "https://github.com/acme/studio/releases/",
  };
  const gitlab = {
    ...brand.distribution,
    provider: "gitlab" as const,
    releaseBase: "https://git.example/acme/studio/-/releases",
  };

  test("a stable GitHub build links to the Latest release", () => {
    expect(desktopDownloadUrl(github, "stable")).toBe(
      "https://github.com/acme/studio/releases/latest",
    );
  });

  test("a beta build never links to Latest, which is the stable release", () => {
    expect(desktopDownloadUrl(github, "beta")).toBe("https://github.com/acme/studio/releases");
  });

  test("GitLab has no stable-only latest page, so both channels link to the releases list", () => {
    for (const channel of ["stable", "beta"] as const) {
      expect(desktopDownloadUrl(gitlab, channel)).toBe(
        "https://git.example/acme/studio/-/releases",
      );
    }
  });

  test("no release base, no link", () => {
    expect(desktopDownloadUrl({ ...github, releaseBase: null }, "stable")).toBeNull();
  });
});
