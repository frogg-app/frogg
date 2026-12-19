import { describe, expect, it } from "vitest";
import { PluginLogs } from "./plugin-logs.js";

describe("PluginLogs", () => {
  it("returns only lines after the cursor, per plugin", async () => {
    const logs = new PluginLogs();
    logs.append("a", "info", "one");
    logs.append("b", "info", "other");
    logs.append("a", "error", "two", { err: new Error("boom") });
    const first = await logs.read("a");
    expect(first.entries.map((e) => e.message)).toEqual(["one", "two"]);
    expect(first.entries[1]!.detail).toContain("boom");
    expect((await logs.read("a", first.next)).entries).toEqual([]);
    expect((await logs.read("a", first.next)).next).toBe(first.next);
  });

  it("wakes a waiting reader on the next line, and times out empty", async () => {
    const logs = new PluginLogs();
    const waiting = logs.read("a", 0, 5_000);
    logs.append("b", "info", "not yours");
    logs.append("a", "info", "hello");
    expect((await waiting).entries.map((e) => e.message)).toEqual(["hello"]);
    expect((await logs.read("a", 99, 0)).entries).toHaveLength(1);
    expect((await logs.read("c", 0, 5)).entries).toEqual([]);
  });

  it("keeps a bounded history and survives unserializable detail", async () => {
    const logs = new PluginLogs();
    const loop: Record<string, unknown> = {};
    loop.self = loop;
    for (let i = 0; i < 600; i++) logs.append("a", "debug", `l${i}`);
    logs.append("a", "warn", "loop", loop);
    const { entries } = await logs.read("a");
    expect(entries).toHaveLength(500);
    expect(entries.at(-1)!.detail).toBe("[object Object]");
  });

  it("releases readers when the plugin is dropped or the host stops", async () => {
    const logs = new PluginLogs();
    const dropped = logs.read("a", 0, 5_000);
    logs.drop("a");
    expect((await dropped).entries).toEqual([]);
    const closed = logs.read("a", 0, 5_000);
    logs.close();
    expect((await closed).entries).toEqual([]);
  });
});
