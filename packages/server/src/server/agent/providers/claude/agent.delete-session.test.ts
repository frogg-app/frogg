import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { ClaudeAgentClient } from "./agent.js";
import { claudeProjectDirSync } from "./project-dir.js";

const SESSION_ID = "0f8fad5b-d9cb-469f-a165-70867728950e";
const OTHER_SESSION_ID = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

/**
 * Deleting a conversation removes exactly what the SDK's deleteSession removes, the
 * transcript and its own subagent directory, and only in the agent's account.
 */
describe("ClaudeAgentClient.deleteNativeSession", () => {
  let root: string;
  let cwd: string;
  let configDir: string;
  let client: ClaudeAgentClient;

  function projectDir(dir = configDir): string {
    return claudeProjectDirSync(cwd, { configDir: dir });
  }

  function writeSession(sessionId: string, dir = configDir): void {
    mkdirSync(path.join(projectDir(dir), sessionId, "subagents"), { recursive: true });
    writeFileSync(path.join(projectDir(dir), `${sessionId}.jsonl`), '{"type":"user"}\n');
    writeFileSync(path.join(projectDir(dir), sessionId, "subagents", "agent-a.jsonl"), "{}\n");
    for (const store of ["file-history", "session-env"]) {
      mkdirSync(path.join(dir, store, sessionId), { recursive: true });
      writeFileSync(path.join(dir, store, sessionId, "entry"), "x");
    }
  }

  function sessionFilesExist(sessionId: string, dir = configDir): boolean[] {
    return [
      existsSync(path.join(projectDir(dir), `${sessionId}.jsonl`)),
      existsSync(path.join(projectDir(dir), sessionId)),
      existsSync(path.join(dir, "file-history", sessionId)),
      existsSync(path.join(dir, "session-env", sessionId)),
    ];
  }

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "frogg-claude-delete-"));
    cwd = path.join(root, "workspace");
    configDir = path.join(root, ".claude-work");
    mkdirSync(cwd, { recursive: true });
    client = new ClaudeAgentClient({ logger: pino({ level: "silent" }) });
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  it("lists exactly what a delete removes, in every account, before deleting", async () => {
    const otherConfigDir = path.join(root, ".claude");
    writeSession(SESSION_ID);
    writeSession(OTHER_SESSION_ID);
    mkdirSync(path.join(otherConfigDir, "file-history", SESSION_ID), { recursive: true });
    const input = {
      handle: { provider: "claude", sessionId: SESSION_ID },
      cwd,
      configDir,
      otherConfigDirs: [otherConfigDir, path.join(root, ".claude-gone")],
    };

    const files = await client.listNativeSessionFiles(input);

    expect(files).toEqual([
      { path: path.join(projectDir(), `${SESSION_ID}.jsonl`), label: "transcript" },
      { path: path.join(projectDir(), SESSION_ID), label: "subagents" },
      { path: path.join(configDir, "file-history", SESSION_ID), label: "file-history" },
      { path: path.join(configDir, "session-env", SESSION_ID), label: "session-env" },
      { path: path.join(otherConfigDir, "file-history", SESSION_ID), label: "file-history" },
    ]);
    await client.deleteNativeSession(input);
    expect(files.filter((file) => existsSync(file.path))).toEqual([]);
    expect(await client.listNativeSessionFiles(input)).toEqual([]);
  });

  it("removes everything kept for the session, and nothing of any other session", async () => {
    writeSession(SESSION_ID);
    writeSession(OTHER_SESSION_ID);

    const result = await client.deleteNativeSession({
      handle: { provider: "claude", sessionId: SESSION_ID },
      cwd,
      configDir,
    });

    expect(result).toEqual({ gaps: [] });
    expect(sessionFilesExist(SESSION_ID)).toEqual([false, false, false, false]);
    expect(sessionFilesExist(OTHER_SESSION_ID)).toEqual([true, true, true, true]);
  });

  it("removes the copy an account transfer left in another account", async () => {
    const otherConfigDir = path.join(root, ".claude");
    writeSession(SESSION_ID);
    writeSession(SESSION_ID, otherConfigDir);
    writeSession(OTHER_SESSION_ID, otherConfigDir);

    await client.deleteNativeSession({
      handle: { provider: "claude", sessionId: SESSION_ID },
      cwd,
      configDir,
      otherConfigDirs: [otherConfigDir],
    });

    expect(sessionFilesExist(SESSION_ID, otherConfigDir)).toEqual([false, false, false, false]);
    expect(sessionFilesExist(OTHER_SESSION_ID, otherConfigDir)).toEqual([true, true, true, true]);
  });

  it("reports another account whose folder is gone instead of assuming it held no copy", async () => {
    writeSession(SESSION_ID);
    const missing = path.join(root, ".claude-gone");

    const result = await client.deleteNativeSession({
      handle: { provider: "claude", sessionId: SESSION_ID },
      cwd,
      configDir,
      otherConfigDirs: [missing],
    });

    expect(sessionFilesExist(SESSION_ID)).toEqual([false, false, false, false]);
    expect(result.gaps).toEqual([
      `Claude account folder ${missing} is missing, so a copy of this conversation there could not be checked.`,
    ]);
  });

  it("fails when the transcript is not in the agent's account", async () => {
    await expect(
      client.deleteNativeSession({
        handle: { provider: "claude", sessionId: SESSION_ID },
        cwd,
        configDir,
      }),
    ).rejects.toThrow(/No Claude transcript/);
  });

  it("refuses a session id that is not a UUID", async () => {
    await expect(
      client.deleteNativeSession({
        handle: { provider: "claude", sessionId: "../../etc" },
        cwd,
        configDir,
      }),
    ).rejects.toThrow(/invalid id/);
  });
});
