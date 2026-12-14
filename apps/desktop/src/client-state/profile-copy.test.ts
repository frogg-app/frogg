import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { copyLocalStorage, describeCopyError } from "./profile-copy.js";

const roots: string[] = [];

function scratch(): string {
  const root = mkdtempSync(path.join(os.tmpdir(), "profile-copy-test-"));
  roots.push(root);
  return root;
}

afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});

describe("copyLocalStorage", () => {
  it("copies the nested leveldb folder without its LOCK file", () => {
    const root = scratch();
    const source = path.join(root, "profile", "Local Storage");
    mkdirSync(path.join(source, "leveldb"), { recursive: true });
    for (const name of ["LOCK", "CURRENT", "MANIFEST-000001", "000003.log", "000005.ldb"]) {
      writeFileSync(path.join(source, "leveldb", name), name);
    }
    const target = path.join(root, "copy", "Local Storage");
    copyLocalStorage(source, target);
    expect(readdirSync(path.join(target, "leveldb")).sort()).toEqual([
      "000003.log",
      "000005.ldb",
      "CURRENT",
      "MANIFEST-000001",
    ]);
  });
});

describe("describeCopyError", () => {
  const source = path.join(os.tmpdir(), "Acme Electron", "Local Storage");

  it("names the other app when a source file is in use", () => {
    const error = Object.assign(new Error("EBUSY: resource busy or locked"), {
      code: "EBUSY",
      path: path.join(source, "leveldb", "000003.log"),
    });
    expect(describeCopyError(error, source, "Acme")).toBe(
      `Could not copy ${source}: a file in it is in use (EBUSY). ` +
        "Acme may still be running; close it and try again",
    );
  });

  it("reports other failures as they are", () => {
    const error = Object.assign(new Error("EPERM: operation not permitted"), {
      code: "EPERM",
      path: path.join(os.tmpdir(), "frogg-client-state-x", "Local Storage"),
    });
    expect(describeCopyError(error, source, "Acme")).toBe(
      `Could not copy ${source}: EPERM: operation not permitted`,
    );
  });
});
