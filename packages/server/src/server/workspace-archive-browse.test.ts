import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test } from "vitest";

import type { StoredAgentRecord } from "./agent/agent-storage.js";
import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import {
  listMinimalTranscripts,
  ownedUploadDirs,
  readArchive,
  readArchivedChat,
  restoreSessionsFromArchive,
  searchMinimalTranscripts,
  toMinimalSession,
  writeArchiveBundle,
  type ArchiveBundle,
} from "./workspace-archive-bundle.js";

const cleanupPaths: string[] = [];
afterEach(() => {
  for (const p of cleanupPaths.splice(0)) rmSync(p, { recursive: true, force: true });
});

function home(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "archive-browse-"));
  cleanupPaths.push(dir);
  return dir;
}

function rec(id: string, title: string): StoredAgentRecord {
  return {
    id,
    provider: "claude",
    cwd: "/tmp/x",
    workspaceId: "ws-1",
    createdAt: "2026-12-01T00:00:00.000Z",
    updatedAt: "2026-12-01T00:00:00.000Z",
    title,
    labels: {},
    lastStatus: "closed",
  } as StoredAgentRecord;
}

function rows(froggHome: string): AgentTimelineRow[] {
  const image = path.join(froggHome, "uploads", "upload_img1", "shot.png");
  return [
    {
      seq: 1,
      timestamp: "2026-12-01T00:00:01.000Z",
      item: {
        type: "user_message",
        text: "Why does the login redirect loop?",
        images: [{ path: image, mimeType: "image/png" }],
      },
    },
    { seq: 2, timestamp: "2026-12-01T00:00:02.000Z", item: { type: "reasoning", text: "secret" } },
    {
      seq: 3,
      timestamp: "2026-12-01T00:00:03.000Z",
      item: {
        type: "tool_call",
        callId: "c1",
        name: "Read",
        status: "completed",
        error: null,
        detail: { type: "unknown", input: null, output: null },
      },
    },
    {
      seq: 4,
      timestamp: "2026-12-01T00:00:04.000Z",
      item: { type: "assistant_message", text: "The cookie " },
    },
    {
      seq: 5,
      timestamp: "2026-12-01T00:00:05.000Z",
      item: { type: "assistant_message", text: "domain is wrong." },
    },
  ];
}

function bundle(froggHome: string): ArchiveBundle {
  return {
    version: 1,
    workspaceId: "ws-1",
    archivedAt: "2026-12-10T12:00:00.000Z",
    workspace: { cwd: "/tmp/x", branch: "fix-login", title: "Fix login" },
    agents: [
      { record: rec("agent-a", "Login loop"), timeline: rows(froggHome) },
      { record: rec("agent-b", "Docs pass"), timeline: [] },
    ],
  };
}

describe("minimal transcript", () => {
  test("keeps user and assistant text only and joins streamed chunks", () => {
    const h = home();
    const s = toMinimalSession(bundle(h).agents[0]!);
    expect(s.messages).toEqual([
      {
        role: "user",
        text: "Why does the login redirect loop?",
        timestamp: "2026-12-01T00:00:01.000Z",
      },
      {
        role: "assistant",
        text: "The cookie domain is wrong.",
        timestamp: "2026-12-01T00:00:04.000Z",
      },
    ]);
  });
});

describe("minimal transcript splits", () => {
  test("a tool call between assistant rows starts a new reply", () => {
    const t = (seq: number, item: AgentTimelineRow["item"]): AgentTimelineRow => ({
      seq,
      timestamp: `2026-12-01T00:00:0${seq}.000Z`,
      item,
    });
    const s = toMinimalSession({
      record: rec("a", "x"),
      timeline: [
        t(1, { type: "assistant_message", text: "Reading files." }),
        t(2, { type: "reasoning", text: "hmm" }),
        t(3, { type: "assistant_message", text: "Now I see it." }),
      ],
    });
    expect(s.messages.map((m) => m.text)).toEqual(["Reading files.", "Now I see it."]);
  });
});

describe("archive zip", () => {
  test("holds session data and attachments; restore puts both back", async () => {
    const h = home();
    const uploadDir = path.join(h, "uploads", "upload_img1");
    mkdirSync(uploadDir, { recursive: true });
    writeFileSync(path.join(uploadDir, "shot.png"), "PNGDATA");

    const written = await writeArchiveBundle({ froggHome: h, bundle: bundle(h) });
    expect(existsSync(path.join(written.dir, "session.zip"))).toBe(true);
    expect(existsSync(path.join(written.dir, "transcript.json"))).toBe(true);
    expect(ownedUploadDirs(h, written.attachments)).toEqual([uploadDir]);

    const archive = await readArchive(h, "ws-1");
    expect(archive?.bundle.agents).toHaveLength(2);
    expect(archive?.attachments).toHaveLength(1);

    // Archive deletes the session records and the upload; restore brings them back.
    rmSync(uploadDir, { recursive: true });
    const records = new Map<string, StoredAgentRecord>([["agent-b", rec("agent-b", "kept")]]);
    const restored = await restoreSessionsFromArchive(
      {
        froggHome: h,
        hasRecord: async (id) => records.has(id),
        upsertRecord: async (r) => void records.set(r.id, r),
      },
      "ws-1",
    );
    expect(restored).toEqual(["agent-a"]);
    expect(records.get("agent-a")?.archivedAt).toBe("2026-12-10T12:00:00.000Z");
    expect(records.get("agent-b")?.title).toBe("kept");
    expect(readFileSync(path.join(uploadDir, "shot.png"), "utf8")).toBe("PNGDATA");
  });
});

describe("browse and search", () => {
  test("search matches every term across messages, case-insensitive, with a snippet", async () => {
    const h = home();
    await writeArchiveBundle({ froggHome: h, bundle: bundle(h) });
    const all = await listMinimalTranscripts(h);
    expect(searchMinimalTranscripts(all, "", 50).map((c) => c.agentId)).toEqual([
      "agent-a",
      "agent-b",
    ]);
    const hits = searchMinimalTranscripts(all, "COOKIE domain", 50);
    expect(hits.map((c) => c.agentId)).toEqual(["agent-a"]);
    expect(hits[0]?.snippet).toContain("cookie domain");
    expect(hits[0]?.branch).toBe("fix-login");
    expect(searchMinimalTranscripts(all, "cookie nowhere", 50)).toEqual([]);
    // Tool calls and reasoning are not searchable.
    expect(searchMinimalTranscripts(all, "secret", 50)).toEqual([]);
  });

  test("reads one chat read-only", async () => {
    const h = home();
    await writeArchiveBundle({ froggHome: h, bundle: bundle(h) });
    const chat = await readArchivedChat(h, "ws-1", "agent-a");
    expect(chat?.chat.title).toBe("Login loop");
    expect(chat?.messages.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(await readArchivedChat(h, "ws-1", "missing")).toBeNull();
  });
});
