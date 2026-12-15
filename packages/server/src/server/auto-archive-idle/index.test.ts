import { describe, expect, it, vi } from "vitest";
import pino from "pino";

import { runAutoArchiveIdleSweep, selectIdleAgentsToArchive } from "./index.js";

const DAY = 24 * 60 * 60 * 1000;
const NOW = Date.parse("2026-12-15T12:00:00.000Z");
const ago = (days: number) => new Date(NOW - days * DAY).toISOString();
const rec = (id: string, lastActivityAt: string | undefined, extra: object = {}) => ({
  id,
  updatedAt: ago(0),
  lastActivityAt,
  ...extra,
});

describe("selectIdleAgentsToArchive", () => {
  it("is off for 0, null and undefined days", () => {
    const records = [rec("a", ago(100))];
    for (const days of [0, null, undefined, -1]) {
      expect(
        selectIdleAgentsToArchive({
          records,
          days,
          now: NOW,
          isBusy: () => false,
        }),
      ).toEqual([]);
    }
  });

  it("archives only agents idle longer than the threshold", () => {
    const records = [
      rec("old", ago(8)),
      rec("recent", ago(6)),
      rec("edge", ago(7)),
      rec("just-past", new Date(NOW - 7 * DAY - 1).toISOString()),
    ];
    expect(
      selectIdleAgentsToArchive({
        records,
        days: 7,
        now: NOW,
        isBusy: () => false,
      }),
    ).toEqual(["old", "just-past"]);
  });

  it("falls back to updatedAt when lastActivityAt is missing", () => {
    const records = [
      { id: "a", updatedAt: ago(4) },
      { id: "b", updatedAt: ago(2) },
    ];
    expect(
      selectIdleAgentsToArchive({
        records,
        days: 3,
        now: NOW,
        isBusy: () => false,
      }),
    ).toEqual(["a"]);
  });

  it("skips archived, internal and running agents", () => {
    const records = [
      rec("archived", ago(30), { archivedAt: ago(1) }),
      rec("internal", ago(30), { internal: true }),
      rec("running", ago(30)),
      rec("idle", ago(30)),
    ];
    expect(
      selectIdleAgentsToArchive({
        records,
        days: 1,
        now: NOW,
        isBusy: (id) => id === "running",
      }),
    ).toEqual(["idle"]);
  });
});

describe("runAutoArchiveIdleSweep", () => {
  it("archives selected agents and continues past failures", async () => {
    const archive = vi.fn(async (id: string) => {
      if (id === "bad") throw new Error("boom");
    });
    const archived = await runAutoArchiveIdleSweep({
      getDays: () => 3,
      listRecords: async () => [rec("bad", ago(10)), rec("good", ago(10)), rec("new", ago(1))],
      isBusy: () => false,
      archive,
      logger: pino({ level: "silent" }),
      now: () => NOW,
    });
    expect(archive).toHaveBeenCalledTimes(2);
    expect(archived).toEqual(["good"]);
  });

  it("does nothing when off", async () => {
    const listRecords = vi.fn(async () => [rec("a", ago(100))]);
    const archive = vi.fn();
    await runAutoArchiveIdleSweep({
      getDays: () => 0,
      listRecords,
      isBusy: () => false,
      archive,
      logger: pino({ level: "silent" }),
    });
    expect(listRecords).not.toHaveBeenCalled();
    expect(archive).not.toHaveBeenCalled();
  });
});
