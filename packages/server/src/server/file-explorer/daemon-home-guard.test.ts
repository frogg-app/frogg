import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { DaemonHomeGuard } from "./daemon-home-guard.js";

function setup() {
  const home = mkdtempSync(path.join(tmpdir(), "guard-home-"));
  mkdirSync(path.join(home, "prompt-images"));
  writeFileSync(path.join(home, "prompt-images", "abc.png"), "x");
  writeFileSync(path.join(home, "config.json"), "{}");
  return { home, guard: new DaemonHomeGuard({ froggHome: home }) };
}

describe("DaemonHomeGuard", () => {
  it("lets a single stored chat image be read, and nothing else in the home", async () => {
    const { home, guard } = setup();
    const image = path.join(home, "prompt-images", "abc.png");
    expect(await guard.isProtected(image, { readFile: true })).toBe(false);
    expect(await guard.isProtected(image)).toBe(true);
    expect(
      await guard.isProtected(path.join(home, "prompt-images"), {
        readFile: true,
      }),
    ).toBe(true);
    expect(
      await guard.isProtected(path.join(home, "config.json"), {
        readFile: true,
      }),
    ).toBe(true);
    expect(
      await guard.isProtected(path.join(home, "prompt-images", "..", "config.json"), {
        readFile: true,
      }),
    ).toBe(true);
  });

  it("assertReadable allows the image but assertAccessible does not", async () => {
    const { home, guard } = setup();
    await expect(guard.assertReadable(home, "prompt-images/abc.png")).resolves.toBeUndefined();
    await expect(guard.assertAccessible(home, "prompt-images/abc.png")).rejects.toThrow();
  });
});
