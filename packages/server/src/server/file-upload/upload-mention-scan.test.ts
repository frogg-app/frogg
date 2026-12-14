import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { ClaudeAgentClient } from "../agent/providers/claude/agent.js";
import { CodexAppServerAgentClient } from "../agent/providers/codex-app-server-agent.js";
import { scanTextStores } from "./upload-mention-scan.js";

const SESSION = "0f8fad5b-d9cb-469f-a165-70867728950e";
const THREAD = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

describe("upload mention scans", () => {
  let root: string;
  const write = (relative: string, text: string) => {
    const target = path.join(root, relative);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, text);
  };
  const byId = (mentions: Array<{ uploadId: string; sessionId: string | null }>) =>
    [...mentions].sort((a, b) =>
      `${a.uploadId}${a.sessionId}`.localeCompare(`${b.uploadId}${b.sessionId}`),
    );

  const savedEnv = { claude: process.env.CLAUDE_CONFIG_DIR, codex: process.env.CODEX_HOME };

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "frogg-upload-scan-"));
    // Each provider also searches its own default folder; point it inside the test root, never
    // at this machine's real transcripts.
    process.env.CLAUDE_CONFIG_DIR = path.join(root, ".claude-default");
    process.env.CODEX_HOME = path.join(root, "codex-default");
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
    if (savedEnv.claude === undefined) delete process.env.CLAUDE_CONFIG_DIR;
    else process.env.CLAUDE_CONFIG_DIR = savedEnv.claude;
    if (savedEnv.codex === undefined) delete process.env.CODEX_HOME;
    else process.env.CODEX_HOME = savedEnv.codex;
  });

  it("finds ids in raw text, reports unsearchable files, and treats a missing root as empty", async () => {
    write("store/a.jsonl", '{"text":"Path: \\/home\\/u\\/uploads\\/upload_a\\/x.pdf"}');
    write("store/b.zst", "binary");
    const result = await scanTextStores(
      ["upload_a", "upload_b"],
      [
        {
          roots: [path.join(root, "store"), path.join(root, "missing")],
          classify: (file) => (file.endsWith(".jsonl") ? "scan" : "unreadable"),
          sessionIdOf: () => "s-1",
        },
      ],
    );
    expect(result.mentions).toEqual([{ uploadId: "upload_a", sessionId: "s-1" }]);
    expect(result.errors).toEqual([
      expect.stringMatching(/Cannot search .*b\.zst: not plain text/),
    ]);
  });

  it("Claude: searches every account, maps transcripts and subagent files to their session", async () => {
    write(`.claude-a/projects/-repo/${SESSION}.jsonl`, "Path: .../upload_main/spec.pdf");
    write(`.claude-a/projects/-repo/${SESSION}/subagents/agent-1.jsonl`, "upload_sub");
    write(".claude-a/projects/-repo/memory/notes.md", "upload_memory");
    write(`.claude-b/projects/-repo/${SESSION}.jsonl`, "upload_copy");
    const client = new ClaudeAgentClient({ logger: pino({ level: "silent" }) });

    const result = await client.scanNativeSessionsForUploads({
      uploadIds: ["upload_main", "upload_sub", "upload_memory", "upload_copy", "upload_none"],
      configDirs: [path.join(root, ".claude-a"), path.join(root, ".claude-b")],
    });

    expect(result.errors).toEqual([]);
    expect(byId(result.mentions)).toEqual(
      byId([
        { uploadId: "upload_main", sessionId: SESSION },
        { uploadId: "upload_sub", sessionId: SESSION },
        { uploadId: "upload_memory", sessionId: null },
        { uploadId: "upload_copy", sessionId: SESSION },
      ]),
    );
  });

  it("Codex: searches live and archived rollouts, maps each to its thread, flags compressed ones", async () => {
    write(`codex/sessions/2026/11/01/rollout-2026-11-01T10-00-00-${THREAD}.jsonl`, "upload_live");
    write(`codex/archived_sessions/rollout-2026-10-01T10-00-00-${THREAD}.jsonl`, "upload_old");
    write("codex/archived_sessions/rollout-old.jsonl.zst", "?");
    const client = new CodexAppServerAgentClient(pino({ level: "silent" }));

    const result = await client.scanNativeSessionsForUploads({
      uploadIds: ["upload_live", "upload_old"],
      configDirs: [path.join(root, "codex")],
    });

    expect(byId(result.mentions)).toEqual(
      byId([
        { uploadId: "upload_live", sessionId: THREAD },
        { uploadId: "upload_old", sessionId: THREAD },
      ]),
    );
    expect(result.errors).toEqual([
      expect.stringMatching(/rollout-old\.jsonl\.zst: not plain text/),
    ]);
  });
});
