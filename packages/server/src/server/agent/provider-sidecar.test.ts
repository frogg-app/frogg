import { PassThrough } from "node:stream";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import type { AgentStreamEvent } from "./agent-sdk-types.js";
import { createTestAgentClient } from "../test-utils/fake-agent-client.js";
import { runProviderSidecar } from "./provider-sidecar.js";

// Frogg Next's daemon names its home FROGG_NEXT_HOME, never FROGG_HOME.
vi.mock("@frogg/branding", async (original) => {
  const actual = await original<typeof import("@frogg/branding")>();
  return { ...actual, brand: { ...actual.brand, envPrefix: "FROGG_NEXT_" } };
});

interface Frame {
  id?: number;
  method?: string;
  params?: Record<string, unknown>;
  result?: Record<string, unknown>;
  error?: { message: string };
}

function startSidecar(client = createTestAgentClient("claude")) {
  const input = new PassThrough();
  const frames: Frame[] = [];
  const waiters: Array<() => void> = [];
  let nextId = 1;
  void runProviderSidecar("claude", {
    client,
    input,
    output: (line) => {
      frames.push(JSON.parse(line) as Frame);
      for (const wake of waiters.splice(0)) wake();
    },
    onClose: () => undefined,
  });
  const until = async (match: (frame: Frame) => boolean): Promise<Frame> => {
    for (;;) {
      const found = frames.find(match);
      if (found) return found;
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  const request = async (method: string, params: Record<string, unknown>) => {
    const id = nextId++;
    input.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    const reply = await until((frame) => frame.id === id);
    if (reply.error) throw new Error(reply.error.message);
    return reply.result ?? {};
  };
  const events = () =>
    frames
      .filter((frame) => frame.method === "session.event")
      .map((frame) => frame.params?.event as { type: string; request?: { id: string } });
  return { input, request, until, events };
}

describe("provider sidecar", () => {
  const dirs: string[] = [];
  let home: string;
  beforeEach(() => {
    home = mkdtempSync(path.join(tmpdir(), "sidecar-home-"));
    dirs.push(home);
    vi.stubEnv("FROGG_HOME", undefined);
    vi.stubEnv("FROGG_NEXT_HOME", home);
  });
  afterEach(() => {
    vi.unstubAllEnvs();
    for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  });

  test("runs a turn, relays a permission and reports persistence", async () => {
    const cwd = mkdtempSync(path.join(tmpdir(), "sidecar-"));
    dirs.push(cwd);
    const sidecar = startSidecar();
    await sidecar.request("session.open", {
      agentId: "a1",
      config: { provider: "claude", cwd, modeId: "default" },
    });
    await sidecar.request("session.turn", {
      agentId: "a1",
      prompt: "Run the Bash command `echo hello` and reply DONE.",
    });
    const asked = await sidecar.until(
      (frame) =>
        frame.method === "session.event" &&
        (frame.params?.event as { type?: string } | undefined)?.type === "permission_requested",
    );
    const requestId =
      (asked.params?.event as { request?: { id?: string } } | undefined)?.request?.id ?? "";
    await sidecar.request("session.permission", {
      agentId: "a1",
      requestId,
      response: { behavior: "allow" },
    });
    await sidecar.until(
      (frame) =>
        frame.method === "session.event" &&
        (frame.params?.event as { type?: string } | undefined)?.type === "turn_completed",
    );
    const types = sidecar.events().map((event) => event.type);
    expect(types).toContain("turn_started");
    expect(types).toContain("timeline");
    const { persistence } = await sidecar.request("session.persistence", { agentId: "a1" });
    expect(persistence).toMatchObject({ provider: "claude" });
    await sidecar.request("session.close", { agentId: "a1" });
    sidecar.input.end();
  });

  test("launches on the picked account, found through the branded home", async () => {
    writeFileSync(
      path.join(home, "config.json"),
      JSON.stringify({
        providerAccounts: {
          claude: {
            activeAccountId: "active",
            accounts: ["active", "picked"].map((id) => ({
              id,
              provider: "claude",
              name: id,
              configDir: `/acct/${id}`,
              linkedFolders: [],
              createdAt: "2026-01-01T00:00:00.000Z",
            })),
          },
        },
      }),
    );
    const client = createTestAgentClient("claude");
    const create = vi.spyOn(client, "createSession");
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "default" };
    await sidecar.request("session.open", { agentId: "a1", accountId: "picked", config });
    const env = { PROBE_X: "1", FROGG_AGENT_ID: "other" };
    await sidecar.request("session.open", { agentId: "a2", config, env });
    await sidecar.request("session.open", { agentId: "internal-1", config, internal: true });
    expect(create.mock.calls.map(([, , options]) => options)).toEqual([
      undefined,
      undefined,
      { persistSession: false, tools: false },
    ]);
    expect(create.mock.calls.map(([, launch]) => launch?.env).slice(0, 2)).toEqual([
      { CLAUDE_CONFIG_DIR: "/acct/picked", FROGG_AGENT_ID: "a1", FROGG_AGENT_CWD: home },
      {
        CLAUDE_CONFIG_DIR: "/acct/active",
        PROBE_X: "1",
        FROGG_AGENT_ID: "a2",
        FROGG_AGENT_CWD: home,
      },
    ]);
    sidecar.input.end();
  });

  test("lists commands for a chat with no session, and leaves none behind", async () => {
    const client = createTestAgentClient("claude");
    const create = client.createSession.bind(client);
    const close = vi.fn(async () => undefined);
    const options = vi.fn();
    vi.spyOn(client, "createSession").mockImplementation(async (config, launch, opts) => {
      options(opts);
      const session = await create(config, launch, opts);
      session.listCommands = async () => [{ name: "review", description: "", argumentHint: "" }];
      session.close = close;
      return session;
    });
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home };
    const { commands } = await sidecar.request("commands.list", { agentId: null, config });
    expect(commands).toMatchObject([{ name: "review" }]);
    expect(options).toHaveBeenCalledWith({ persistSession: false });
    expect(close).toHaveBeenCalledOnce();
    sidecar.input.end();
  });

  test("steers into a turn the session started itself", async () => {
    const client = createTestAgentClient("claude");
    const create = client.createSession.bind(client);
    let emit: ((event: AgentStreamEvent) => void) | undefined;
    const steer = vi.fn(async () => ({ status: "accepted" as const }));
    vi.spyOn(client, "createSession").mockImplementation(async (...args) => {
      const session = await create(...args);
      session.subscribe = (callback) => {
        emit = callback;
        return () => undefined;
      };
      session.steerActiveTurn = steer;
      return session;
    });
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "default" };
    await sidecar.request("session.open", { agentId: "a1", config });
    emit?.({ type: "turn_started", provider: "claude", turnId: "autonomous-1" });
    const reply = await sidecar.request("session.steer", { agentId: "a1", prompt: "hello" });
    expect(reply).toEqual({ status: "accepted" });
    expect(steer).toHaveBeenCalledWith(
      "hello",
      expect.objectContaining({ expectedTurnId: "autonomous-1" }),
    );
    sidecar.input.end();
  });

  test("applies changed settings to an open session", async () => {
    const client = createTestAgentClient("claude");
    const create = client.createSession.bind(client);
    const calls: unknown[][] = [];
    vi.spyOn(client, "createSession").mockImplementation(async (...args) => {
      const session = await create(...args);
      const setMode = session.setMode.bind(session);
      session.setMode = async (mode) => {
        calls.push(["mode", mode]);
        if (mode === "nope") throw new Error("Invalid mode");
        return await setMode(mode);
      };
      session.setModel = async (model) => void calls.push(["model", model]);
      session.setThinkingOption = async (option) => {
        calls.push(["thinking", option]);
        return { type: "info", message: "next turn" };
      };
      session.setFeature = async (id, value) => void calls.push(["feature", id, value]);
      return session;
    });
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "bypassPermissions", model: "m1" };
    // The change arrives while the session is still opening.
    const opened = sidecar.request("session.open", { agentId: "a1", config });
    const reply = await sidecar.request("session.configure", {
      agentId: "a1",
      changes: {
        featureValues: { fast_mode: true },
        thinkingOptionId: "high",
        modeId: "default",
        model: "m2",
      },
    });
    await opened;
    expect(reply).toEqual({ notice: { type: "info", message: "next turn" } });
    expect(calls.splice(0)).toEqual([
      ["model", "m2"],
      ["mode", "default"],
      ["thinking", "high"],
      ["feature", "fast_mode", true],
    ]);
    // Reopening for the next turn applies only what the session was not asked for yet.
    const next = {
      ...config,
      model: "m2",
      modeId: "plan",
      thinkingOptionId: "high",
      featureValues: { fast_mode: true },
    };
    await sidecar.request("session.open", { agentId: "a1", config: next });
    await sidecar.request("session.open", { agentId: "a1", config: next });
    expect(calls.splice(0)).toEqual([["mode", "plan"]]);
    await expect(
      sidecar.request("session.configure", { agentId: "a1", changes: { modeId: "nope" } }),
    ).rejects.toThrow("Invalid mode");
    // A refused change does not block the ones after it.
    await sidecar.request("session.configure", { agentId: "a1", changes: { model: null } });
    expect(calls.at(-1)).toEqual(["model", null]);
    sidecar.input.end();
  });

  test("resumes an open session to change what only a launch can", async () => {
    const client = createTestAgentClient("claude");
    const create = vi.spyOn(client, "createSession");
    const resume = vi.spyOn(client, "resumeSession");
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "default" };
    const spoken = { ...config, systemPrompt: "Speak" };
    const open = async (params: Record<string, unknown>) =>
      await sidecar.request("session.open", { agentId: "a1", ...params });
    const { persistence } = await open({ config });
    const live = persistence as { sessionId: string };
    const handle = { provider: "claude", sessionId: "older", metadata: { cwd: home } };
    await open({ config, handle });
    expect(resume).not.toHaveBeenCalled();

    await open({ config: spoken, handle });
    await open({ config: spoken, handle });
    expect(resume).toHaveBeenCalledTimes(1);
    expect(resume.mock.calls[0]?.[0].sessionId).toBe(live.sessionId);
    expect(resume.mock.calls[0]?.[1]).toMatchObject({ systemPrompt: "Speak" });

    // Turned off again, also when the handle still remembers the prompt.
    await sidecar.request("session.close", { agentId: "a1" });
    const remembers = { ...handle, metadata: { cwd: home, systemPrompt: "Speak" } };
    await open({ config, handle: remembers });
    expect(resume.mock.calls[1]?.[0].metadata).toEqual({ cwd: home });

    // Nothing stored to resume: it starts over.
    await open({ config: { ...config, mcpServers: { x: { type: "http", url: "u" } } } });
    expect(create).toHaveBeenCalledTimes(2);
    expect(resume).toHaveBeenCalledTimes(2);
    sidecar.input.end();
  });

  test("resumes an open session when Claude's compaction window changes", async () => {
    const client = createTestAgentClient("claude");
    const resume = vi.spyOn(client, "resumeSession");
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "default" };
    const windowed = {
      ...config,
      providerOptions: { settings: { autoCompactWindow: 1_000_000 } },
    };
    const handle = {
      provider: "claude",
      sessionId: "older",
      metadata: { cwd: home, providerOptions: windowed.providerOptions },
    };
    const open = async (params: Record<string, unknown>) =>
      await sidecar.request("session.open", { agentId: "a1", handle, ...params });
    await open({ config });
    // An earlier launch's window does not outlive the setting.
    expect(resume.mock.calls[0]?.[0].metadata).toEqual({
      cwd: home,
      providerOptions: { settings: {} },
    });
    await open({ config: windowed });
    await open({ config: windowed });
    expect(resume).toHaveBeenCalledTimes(2);
    expect(resume.mock.calls[1]?.[1]).toMatchObject(windowed);
    sidecar.input.end();
  });

  test("opens a session just for a rewind, unless a turn takes it over", async () => {
    const client = createTestAgentClient("claude");
    const resume = client.resumeSession.bind(client);
    const rewound: string[] = [];
    const closed = vi.fn();
    let hold: Promise<void> | undefined;
    const resumed = vi.spyOn(client, "resumeSession").mockImplementation(async (...args) => {
      const session = await resume(...args);
      const close = session.close.bind(session);
      Object.assign(session, {
        capabilities: { ...session.capabilities, supportsRewindFiles: true },
        revertFiles: async ({ messageId }: { messageId: string }) => {
          await hold;
          if (messageId === "nope") throw new Error("No checkpoint");
          rewound.push(messageId);
        },
        close: async () => {
          closed();
          await close();
        },
      });
      return session;
    });
    const sidecar = startSidecar(client);
    const config = { provider: "claude", cwd: home, modeId: "default" };
    const open = { agentId: "a1", config, handle: { provider: "claude", sessionId: "s1" } };
    const rewind = { ...open, messageId: "m1", mode: "files" };

    await sidecar.request("session.rewind", rewind);
    expect(rewound).toEqual(["m1"]);
    expect(closed).toHaveBeenCalledTimes(1);
    await expect(
      sidecar.request("session.rewind", { ...rewind, messageId: "nope" }),
    ).rejects.toThrow("No checkpoint");
    expect(closed).toHaveBeenCalledTimes(2);

    // A turn opens the session while the rewind still holds it: one session, left open.
    let release = () => {};
    hold = new Promise((resolve) => (release = resolve));
    const rewinding = sidecar.request("session.rewind", rewind);
    await sidecar.request("session.open", open);
    release();
    await rewinding;
    expect(resumed).toHaveBeenCalledTimes(3);
    expect(closed).toHaveBeenCalledTimes(2);
    await sidecar.request("session.rewind", rewind);
    expect(resumed).toHaveBeenCalledTimes(3);
    expect(closed).toHaveBeenCalledTimes(2);
    sidecar.input.end();
  });

  test("a conversation rewind reports the session it moved to", async () => {
    const client = createTestAgentClient("claude");
    const resume = client.resumeSession.bind(client);
    vi.spyOn(client, "resumeSession").mockImplementation(async (...args) => {
      const session = await resume(...args);
      let current = "s1";
      return Object.assign(session, {
        capabilities: {
          ...session.capabilities,
          supportsRewindConversation: true,
          supportsRewindFiles: true,
        },
        revertFiles: async () => undefined,
        revertConversation: async ({ messageId }: { messageId: string }) => {
          current = messageId === "first" ? "fresh" : "fork";
        },
        describePersistence: () => ({ provider: "claude", sessionId: current }),
        streamHistory: async function* (): AsyncGenerator<AgentStreamEvent> {
          if (current !== "fork") return;
          yield {
            type: "timeline",
            provider: "claude",
            item: { type: "assistant_message", text: "kept" },
          };
        },
      });
    });
    const sidecar = startSidecar(client);
    const rewind = async (messageId: string, mode: string) =>
      await sidecar.request("session.rewind", {
        agentId: "a1",
        config: { provider: "claude", cwd: home },
        handle: { provider: "claude", sessionId: "s1" },
        messageId,
        mode,
      });
    expect(await rewind("second", "conversation")).toEqual({
      persistence: { provider: "claude", sessionId: "fork" },
    });
    expect(await rewind("first", "conversation")).toEqual({ persistence: null });
    expect(await rewind("first", "files")).toEqual({
      persistence: { provider: "claude", sessionId: "s1" },
    });
    sidecar.input.end();
  });

  test("answers unknown methods with an error", async () => {
    const sidecar = startSidecar();
    await expect(sidecar.request("nope", {})).rejects.toThrow("Unknown nope");
    sidecar.input.end();
  });
});
