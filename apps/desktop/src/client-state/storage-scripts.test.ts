import { describe, expect, it } from "vitest";

import { readEntriesScript, readKeysScript, writeKeysScript } from "./storage-scripts.js";

/** A Web Storage stand-in that can refuse a write, as a full quota does. */
class FakeStorage {
  readonly values = new Map<string, string>();
  failOn: string | null = null;

  get length(): number {
    return this.values.size;
  }
  key(index: number): string | null {
    return [...this.values.keys()][index] ?? null;
  }
  getItem(key: string): string | null {
    return this.values.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    if (key === this.failOn) throw new Error("QuotaExceededError");
    this.values.set(key, value);
  }
  removeItem(key: string): void {
    this.values.delete(key);
  }
}

function run<T>(script: string, storage: FakeStorage): T {
  // oxlint-disable-next-line no-new-func -- the scripts are page source text by design
  return new Function("localStorage", `return ${script};`)(storage) as T;
}

describe("storage page scripts", () => {
  it("reads every key under the prefix, and named keys", () => {
    const storage = new FakeStorage();
    storage.values.set("p:a", "1");
    storage.values.set("p:b", "2");
    storage.values.set("other", "3");
    expect(run(readEntriesScript("p:"), storage)).toEqual({ a: "1", b: "2" });
    expect(run(readKeysScript("p:", ["a", "missing"]), storage)).toEqual({ a: "1", missing: null });
  });

  it("writes and removes keys", () => {
    const storage = new FakeStorage();
    storage.values.set("p:gone", "x");
    const outcome = run(
      writeKeysScript("p:", { kept: "new", gone: null }, { kept: null, gone: "x" }),
      storage,
    );
    expect(outcome).toEqual({ ok: true });
    expect(Object.fromEntries(storage.values)).toEqual({ "p:kept": "new" });
  });

  it("puts every key back when a write part-way fails", () => {
    const storage = new FakeStorage();
    storage.values.set("p:layout", "old layout");
    storage.failOn = "p:drafts";
    const outcome = run<{ ok: boolean; message: string }>(
      writeKeysScript(
        "p:",
        { layout: "new layout", drafts: "new drafts" },
        { layout: "old layout", drafts: null },
      ),
      storage,
    );
    expect(outcome.ok).toBe(false);
    expect(outcome.message).toMatch(/QuotaExceededError/);
    expect(Object.fromEntries(storage.values)).toEqual({ "p:layout": "old layout" });
  });

  it("says so when even putting things back fails", () => {
    const storage = new FakeStorage();
    storage.values.set("p:layout", "old layout");
    storage.failOn = "p:layout";
    const outcome = run<{ ok: boolean; restored?: boolean }>(
      writeKeysScript("p:", { layout: "new layout" }, { layout: "old layout" }),
      storage,
    );
    expect(outcome).toMatchObject({ ok: false, restored: false });
  });
});
