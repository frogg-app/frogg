import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createTestLogger } from "../../../test-utils/test-logger.js";
import { asInternals as castInternals } from "../../test-utils/class-mocks.js";
import { CodexAppServerAgentClient } from "./codex-app-server-agent.js";
import { CodexAppServerRpcError } from "./codex/app-server-transport.js";
import { codexHomeHasThreadRollout } from "./codex/native-session-delete.js";

const THREAD = "019a2b3c-4d5e-7f60-8a9b-0c1d2e3f4a5b";

function fakeChild(): ChildProcessWithoutNullStreams {
  const child = new EventEmitter() as ChildProcessWithoutNullStreams;
  child.exitCode = 0;
  child.signalCode = null;
  child.stdin = new PassThrough();
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = vi.fn(() => true) as ChildProcessWithoutNullStreams["kill"];
  return child;
}

/**
 * A Codex client whose app-server is started with `CODEX_HOME=<home>`: `thread/delete`
 * answers as Codex does, deleting when the home holds a rollout of the thread and
 * "thread not found" otherwise. Each call records the home it ran against.
 */
function createProvider(options: { threadDelete?: (home: string) => Promise<unknown> } = {}) {
  const deletes: string[] = [];
  const disposed: string[] = [];
  let pendingHome: string | undefined;
  const provider = new CodexAppServerAgentClient(createTestLogger(), undefined, {
    _createCodexClient: () => {
      const home = pendingHome!;
      return {
        request: async (method: string, params?: unknown) => {
          if (method !== "thread/delete") return {};
          expect(params).toEqual({ threadId: THREAD });
          deletes.push(home);
          if (options.threadDelete) return options.threadDelete(home);
          if (!(await codexHomeHasThreadRollout(home, THREAD))) {
            throw new CodexAppServerRpcError(`thread not found: ${THREAD}`, -32600, undefined);
          }
          return {};
        },
        notify: () => {},
        dispose: async () => {
          disposed.push(home);
        },
      };
    },
  });
  castInternals<{
    spawnAppServer: (env?: Record<string, string>) => Promise<ChildProcessWithoutNullStreams>;
  }>(provider).spawnAppServer = async (env) => {
    pendingHome = env?.CODEX_HOME;
    return fakeChild();
  };
  return { provider, deletes, disposed };
}

describe("CodexAppServerAgentClient.deleteNativeSession", () => {
  let root: string;
  let accountHome: string;
  let otherHome: string;
  let unrelatedHome: string;

  beforeEach(() => {
    root = mkdtempSync(path.join(os.tmpdir(), "codex-delete-"));
    accountHome = path.join(root, "account-a");
    otherHome = path.join(root, "account-b");
    unrelatedHome = path.join(root, "account-c");
    for (const home of [accountHome, otherHome, unrelatedHome]) mkdirSync(home);
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  function writeRollout(home: string, relativeDir: string): void {
    mkdirSync(path.join(home, relativeDir), { recursive: true });
    writeFileSync(
      path.join(home, relativeDir, `rollout-2026-11-17T10-00-00-${THREAD}.jsonl`),
      "{}\n",
    );
  }

  it("deletes through Codex in the agent's own home and each other home holding the thread", async () => {
    writeRollout(accountHome, "sessions/2026/11/17");
    writeRollout(otherHome, "archived_sessions");
    const { provider, deletes, disposed } = createProvider();

    const result = await provider.deleteNativeSession({
      handle: { provider: "codex", sessionId: THREAD, nativeHandle: THREAD },
      cwd: "/workspace",
      configDir: accountHome,
      otherConfigDirs: [otherHome, unrelatedHome, accountHome],
    });

    expect(result).toEqual({ gaps: [] });
    // The home without a rollout of the thread is not asked; the own home is asked once.
    expect(deletes).toEqual([accountHome, otherHome]);
    expect(disposed).toEqual([accountHome, otherHome]);
  });

  it("treats a thread its own home does not know as a conversation that never started", async () => {
    const { provider, deletes } = createProvider();

    await expect(
      provider.deleteNativeSession({
        handle: { provider: "codex", sessionId: THREAD },
        cwd: "/workspace",
        configDir: accountHome,
      }),
    ).resolves.toEqual({ gaps: [] });
    expect(deletes).toEqual([accountHome]);
  });

  it("reports another account's missing folder instead of skipping it silently", async () => {
    writeRollout(accountHome, "sessions/2026/11/17");
    const missing = path.join(root, "gone");
    const { provider } = createProvider();

    const result = await provider.deleteNativeSession({
      handle: { provider: "codex", sessionId: THREAD },
      cwd: "/workspace",
      configDir: accountHome,
      otherConfigDirs: [missing],
    });

    expect(result.gaps).toEqual([
      `Codex account folder ${missing} is missing, so a copy of this conversation there could not be checked.`,
    ]);
  });

  it("uses CODEX_HOME from the provider's environment when no account is in use", async () => {
    writeRollout(accountHome, "sessions/2026/11/17");
    const deletes: string[] = [];
    let pendingHome: string | undefined;
    const provider = new CodexAppServerAgentClient(
      createTestLogger(),
      { env: { CODEX_HOME: accountHome } },
      {
        _createCodexClient: () => {
          const home = pendingHome!;
          return {
            request: async (method: string) => {
              if (method === "thread/delete") deletes.push(home);
              return {};
            },
            notify: () => {},
            dispose: async () => {},
          };
        },
      },
    );
    castInternals<{
      spawnAppServer: (env?: Record<string, string>) => Promise<ChildProcessWithoutNullStreams>;
    }>(provider).spawnAppServer = async (env) => {
      pendingHome = env?.CODEX_HOME;
      return fakeChild();
    };

    expect(provider.defaultConfigDir()).toBe(accountHome);
    await provider.deleteNativeSession({
      handle: { provider: "codex", sessionId: THREAD },
      cwd: "/workspace",
    });
    expect(deletes).toEqual([accountHome]);
  });

  it("fails with Codex's reason when Codex refuses, so the agent is kept", async () => {
    const { provider } = createProvider({
      threadDelete: async () => {
        throw new CodexAppServerRpcError(
          `cannot delete thread ${THREAD}: forked history still references it`,
          -32600,
          undefined,
        );
      },
    });

    await expect(
      provider.deleteNativeSession({
        handle: { provider: "codex", sessionId: THREAD },
        cwd: "/workspace",
        configDir: accountHome,
      }),
    ).rejects.toThrow(
      `Codex could not delete conversation ${THREAD} in ${accountHome}: cannot delete thread ${THREAD}: forked history still references it`,
    );
  });

  it("names the Codex version needed when Codex does not know thread/delete", async () => {
    const { provider } = createProvider({
      threadDelete: async () => {
        throw new CodexAppServerRpcError(
          "Invalid request: unknown variant `thread/delete`, expected one of `initialize`",
          -32600,
          undefined,
        );
      },
    });

    await expect(
      provider.deleteNativeSession({
        handle: { provider: "codex", sessionId: THREAD },
        cwd: "/workspace",
        configDir: accountHome,
      }),
    ).rejects.toThrow("needs Codex 0.140.0 or later");
  });

  it("refuses an id that is not a Codex thread id without starting Codex", async () => {
    const { provider, deletes } = createProvider();

    await expect(
      provider.deleteNativeSession({
        handle: { provider: "codex", sessionId: "../../etc" },
        cwd: "/workspace",
        configDir: accountHome,
      }),
    ).rejects.toThrow('Refusing to delete Codex thread with invalid id "../../etc".');
    expect(deletes).toEqual([]);
  });
});
