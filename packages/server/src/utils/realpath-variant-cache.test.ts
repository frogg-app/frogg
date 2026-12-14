import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { RealpathVariantCache } from "./realpath-variant-cache.js";

describe("RealpathVariantCache", () => {
  const dirs: string[] = [];
  afterEach(() => {
    for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  });

  function makeLinkedRoot() {
    const base = realpathSync(mkdtempSync(join(tmpdir(), "realpath-variant-cache-")));
    dirs.push(base);
    const real = join(base, "real");
    mkdirSync(join(real, ".git"), { recursive: true });
    const link = join(base, "link");
    symlinkSync(real, link);
    return { real, link };
  }

  it("matches lexically before the root has resolved", () => {
    const cache = new RealpathVariantCache();
    expect(cache.relativePath("/repo", ["/repo/src/a.ts"])).toBe("src/a.ts");
    expect(cache.isInside("/repo/.git", ["/repo/src/a.ts"])).toBe(false);
    expect(cache.matches("/repo", ["/repo/"])).toBe(true);
  });

  it("maps watcher event paths onto the resolved spelling of the watch root", async () => {
    const { real, link } = makeLinkedRoot();
    const cache = new RealpathVariantCache();
    await cache.prime(link);

    const candidates = cache.candidateVariants(link, join(link, ".git", "HEAD"));
    expect(candidates).toEqual([join(link, ".git", "HEAD"), join(real, ".git", "HEAD")]);
    expect(cache.relativePath(join(real, ".git"), candidates)).toBe("HEAD");
    expect(cache.matches(real, cache.candidateVariants(link, link))).toBe(true);
  });

  it("matches a resolved root against its symlinked spelling", async () => {
    const { real, link } = makeLinkedRoot();
    const cache = new RealpathVariantCache();
    await cache.prime(link);
    expect(cache.isInside(link, [join(real, "src", "a.ts")])).toBe(true);
  });
});
