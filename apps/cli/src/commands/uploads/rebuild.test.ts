import { describe, expect, it } from "vitest";
import { describeRebuild, toUploadRebuildRows } from "./rebuild.js";

const plan = {
  mode: "backfill" as const,
  uploads: [
    {
      uploadId: "u-sent",
      fileName: "a.pdf",
      size: 2048,
      status: "conversation" as const,
      agentIds: ["agent-123456789"],
      devices: [],
    },
    {
      uploadId: "u-draft",
      fileName: "b.pdf",
      size: 10,
      status: "draft" as const,
      agentIds: [],
      devices: ["Laptop"],
    },
    {
      uploadId: "u-free",
      fileName: "c.pdf",
      size: 1024,
      status: "reclaimable" as const,
      agentIds: [],
      devices: [],
    },
  ],
  unauditable: [
    {
      agentId: "a-kimi",
      title: "Kimi run",
      provider: "kimi",
      reason: "kimi cannot search its conversations",
    },
  ],
  scanErrors: [],
  devicesNotReporting: [{ label: "Old phone (mobile)", lastSeenAt: "2026-11-01T00:00:00.000Z" }],
  trackingSince: "2026-11-01T00:00:00.000Z",
};

describe("uploads rebuild output", () => {
  it("shows each upload, what holds it, and what was deleted", () => {
    expect(
      toUploadRebuildRows(plan, ["u-free"]).map((row) => [row.upload, row.status, row.heldBy]),
    ).toEqual([
      ["u-sent", "conversation", "agent agent-12"],
      ["u-draft", "draft", "draft on Laptop"],
      ["u-free", "deleted", "-"],
    ]);
  });

  it("names every reason a file may still be in use before asking for --yes", () => {
    const lines = describeRebuild(plan, { applied: false, deleted: [], acceptUnaudited: false });
    expect(lines).toContain(
      "Could not search kimi agent Kimi run: kimi cannot search its conversations.",
    );
    expect(
      lines.some((line) => line.includes("Old phone (mobile)") && line.includes("does not report")),
    ).toBe(true);
    expect(lines.at(-1)).toBe(
      "1 file(s), 1.0 KB, are mentioned nowhere and held by no draft. Re-run with --yes to delete them (and --accept-unaudited, given the agents above).",
    );
  });

  it("explains a recovery deletes nothing", () => {
    const lines = describeRebuild(
      { ...plan, mode: "recovery" },
      { applied: true, deleted: [], acceptUnaudited: false },
    );
    expect(lines[0]).toMatch(/recovery: nothing is deleted this time/);
  });
});
