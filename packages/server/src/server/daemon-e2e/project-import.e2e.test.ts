import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { mkdtempSync, readFileSync, realpathSync } from "fs";
import { tmpdir } from "os";
import path from "path";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

// project.import.* from a client upload: stage files and a Claude export, preview, commit,
// then list and read the saved history. Judged in the parity run.

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60000);

const b64 = (text: string) => Buffer.from(text).toString("base64");

const transcript = [
  {
    type: "user",
    sessionId: "s1",
    uuid: "a",
    message: { role: "user", content: "Fix the bug" },
  },
  {
    type: "assistant",
    sessionId: "s1",
    uuid: "b",
    message: { role: "assistant", content: [{ type: "text", text: "Fixed." }] },
  },
]
  .map((row) => JSON.stringify(row))
  .join("\n");

describe("project import", () => {
  test("uploads, previews, commits and reads history", async () => {
    const parent = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-import-")));
    const cwd = path.join(parent, "imported");
    const prepared = await ctx.client.projectImportPrepare({
      source: "client",
      cwd,
    });
    expect(prepared).toMatchObject({ error: null, cwd, projectId: null });
    const importId = prepared.importId!;

    const upload = (p: string, kind: "code" | "conversation", text: string) =>
      ctx.client.projectImportUpload({
        importId,
        path: p,
        kind,
        offset: 0,
        contentBase64: b64(text),
        complete: true,
      });
    expect((await upload("src/a.txt", "code", "hello")).error).toBeNull();
    expect((await upload("chat.jsonl", "conversation", transcript)).error).toBeNull();
    expect((await upload(".env", "code", "SECRET=1")).error).toMatch(/excluded import path/);

    const preview = await ctx.client.projectImportPreview(importId);
    expect(preview).toMatchObject({ error: null, fileCount: 2 });
    expect(preview.sessions).toEqual([
      expect.objectContaining({
        provider: "claude",
        title: "Fix the bug",
        mode: "transcript",
        messageCount: 2,
        sourcePath: "chat.jsonl",
      }),
    ]);
    const sessionId = preview.sessions![0].id;

    const committed = await ctx.client.projectImportCommit(importId, [sessionId]);
    expect(committed).toMatchObject({
      error: null,
      importedTranscriptIds: [sessionId],
      skippedTranscriptIds: [],
      failures: [],
    });
    expect(readFileSync(path.join(cwd, "src/a.txt"), "utf8")).toBe("hello");
    const projectId = committed.projectId!;

    const list = await ctx.client.projectImportList(projectId);
    expect(list.conversations).toEqual([
      { id: sessionId, provider: "claude", title: "Fix the bug" },
    ]);
    const read = await ctx.client.projectImportRead(projectId, sessionId);
    expect(read).toMatchObject({
      title: "Fix the bug",
      nextOffset: null,
      messages: [
        { role: "user", text: "Fix the bug" },
        { role: "assistant", text: "Fixed." },
      ],
    });
  });

  test("cancel discards the import", async () => {
    const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-import-")));
    const prepared = await ctx.client.projectImportPrepare({
      source: "daemon",
      cwd,
    });
    expect(prepared.cwd).toBe(cwd);
    const importId = prepared.importId!;
    const rejected = await ctx.client.projectImportUpload({
      importId,
      path: "a.txt",
      kind: "code",
      offset: 0,
      contentBase64: b64("x"),
      complete: true,
    });
    expect(rejected.error).toMatch(/does not accept uploads/);
    expect((await ctx.client.projectImportCancel(importId)).error).toBeNull();
    expect((await ctx.client.projectImportPreview(importId)).error).toMatch(/Import expired/);
  });
});

type ChatsRequest = (params: {
  message: { type: string } & Record<string, unknown>;
}) => Promise<Record<string, unknown> & { error: string | null }>;

describe("archived chats", () => {
  test("searches and reads a chat after its workspace is archived", async () => {
    const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-chats-")));
    const opened = await ctx.client.openProject(cwd);
    const workspaceId = opened.workspace!.id;
    const agent = await ctx.client.createAgent({
      provider: "codex",
      model: "gpt-5.4-mini",
      thinkingOptionId: "low",
      cwd,
      title: "Archived chat",
      workspaceId,
    });
    await ctx.client.sendMessage(agent.id, "Say 'zebra crossing' and nothing else");
    await ctx.client.waitForFinish(agent.id, 120000);
    const archived = await ctx.client.archiveWorkspace(workspaceId);
    expect(archived.error).toBeNull();

    // No typed client method yet; the Rust client calls these directly.
    const request = (
      ctx.client as unknown as { sendNamespacedCorrelatedSessionRequest: ChatsRequest }
    ).sendNamespacedCorrelatedSessionRequest.bind(ctx.client);
    const found = await request({
      message: { type: "archive.chats.search.request", query: "ZEBRA", limit: 10 },
    });
    expect(found).toMatchObject({
      error: null,
      chats: [{ workspaceId, agentId: agent.id, title: "Archived chat", provider: "codex" }],
    });
    const none = await request({
      message: { type: "archive.chats.search.request", query: "absent-term" },
    });
    expect(none.chats).toEqual([]);
    const read = await request({
      message: { type: "archive.chats.get_transcript.request", workspaceId, agentId: agent.id },
    });
    expect(read).toMatchObject({ error: null, chat: { agentId: agent.id } });
    expect(read.messages).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ role: "user", text: "Say 'zebra crossing' and nothing else" }),
      ]),
    );
  });
});
