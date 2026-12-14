import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { CodexAppServerRpcError } from "./app-server-transport.js";
import {
  codexHomeHasThreadRollout,
  isCodexRolloutOfThread,
  isCodexThreadNotFoundError,
  isCodexUnknownMethodError,
} from "./native-session-delete.js";

const THREAD = "019a2b3c-4d5e-7f60-8a9b-0c1d2e3f4a5b";
const OTHER = "019a2b3c-4d5e-7f60-8a9b-ffffffffffff";

describe("isCodexRolloutOfThread", () => {
  it("matches the thread's plain, compressed and reverted rollouts", () => {
    expect(isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${THREAD}.jsonl`, THREAD)).toBe(
      true,
    );
    expect(isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${THREAD}.jsonl.zst`, THREAD)).toBe(
      true,
    );
    expect(
      isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${THREAD}_${OTHER}.jsonl`, THREAD),
    ).toBe(true);
    expect(
      isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${THREAD.toUpperCase()}.jsonl`, THREAD),
    ).toBe(true);
  });

  it("does not match another thread, a rollout reverted from another thread, or other files", () => {
    expect(isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${OTHER}.jsonl`, THREAD)).toBe(
      false,
    );
    // The thread id after `_` is another thread's rollout id, not this thread.
    expect(
      isCodexRolloutOfThread(`rollout-2026-11-17T10-00-00-${OTHER}_${THREAD}.jsonl`, THREAD),
    ).toBe(false);
    expect(isCodexRolloutOfThread(`${THREAD}.jsonl`, THREAD)).toBe(false);
    expect(isCodexRolloutOfThread("session_index.jsonl", THREAD)).toBe(false);
  });
});

describe("codexHomeHasThreadRollout", () => {
  let home: string;

  beforeEach(() => {
    home = mkdtempSync(path.join(os.tmpdir(), "codex-home-"));
  });

  afterEach(() => {
    rmSync(home, { recursive: true, force: true });
  });

  function writeRollout(relativeDir: string, fileName: string): void {
    mkdirSync(path.join(home, relativeDir), { recursive: true });
    writeFileSync(path.join(home, relativeDir, fileName), "{}\n");
  }

  it("finds an active rollout in the dated sessions tree", async () => {
    writeRollout("sessions/2026/11/17", `rollout-2026-11-17T10-00-00-${THREAD}.jsonl`);
    await expect(codexHomeHasThreadRollout(home, THREAD)).resolves.toBe(true);
  });

  it("finds an archived, compressed rollout", async () => {
    writeRollout("archived_sessions", `rollout-2026-11-17T10-00-00-${THREAD}.jsonl.zst`);
    await expect(codexHomeHasThreadRollout(home, THREAD)).resolves.toBe(true);
  });

  it("is false for a home holding only other threads, or no sessions at all", async () => {
    await expect(codexHomeHasThreadRollout(home, THREAD)).resolves.toBe(false);
    writeRollout("sessions/2026/11/17", `rollout-2026-11-17T10-00-00-${OTHER}.jsonl`);
    writeFileSync(path.join(home, "session_index.jsonl"), `{"id":"${THREAD}"}\n`);
    await expect(codexHomeHasThreadRollout(home, THREAD)).resolves.toBe(false);
  });
});

describe("Codex thread/delete errors", () => {
  it("recognises Codex's not-found answer for this thread only", () => {
    const error = new CodexAppServerRpcError(`thread not found: ${THREAD}`, -32600, undefined);
    expect(isCodexThreadNotFoundError(error, THREAD)).toBe(true);
    expect(isCodexThreadNotFoundError(error, OTHER)).toBe(false);
    expect(
      isCodexThreadNotFoundError(
        new Error(`cannot delete thread ${THREAD}: forked history still references it`),
        THREAD,
      ),
    ).toBe(false);
  });

  it("recognises a Codex too old to know thread/delete", () => {
    const old = new CodexAppServerRpcError(
      "Invalid request: unknown variant `thread/delete`, expected one of `initialize`, `thread/start`",
      -32600,
      undefined,
    );
    expect(isCodexUnknownMethodError(old)).toBe(true);
    // Newer Codex sends method-not-found for features that need SQLite state; not an old Codex.
    expect(
      isCodexUnknownMethodError(
        new CodexAppServerRpcError(
          "thread/delete is unavailable without sqlite state",
          -32601,
          undefined,
        ),
      ),
    ).toBe(false);
  });
});
