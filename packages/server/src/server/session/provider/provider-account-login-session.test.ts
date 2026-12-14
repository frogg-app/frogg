import { describe, expect, it, vi } from "vitest";

import type { ProviderAccountLoginEvent } from "@frogg/protocol/messages";

import type { SessionOutboundMessage } from "../../messages.js";
import type { ProviderAccountStore } from "../../provider-accounts/provider-account-store.js";
import { createTestLogger } from "../../../test-utils/test-logger.js";
import { ProviderAccountLoginSession } from "./provider-account-login-session.js";

function setup(provider = "claude") {
  const emitted: SessionOutboundMessage[] = [];
  const processes: Array<{
    id: string;
    accountId: string;
    isRunning: boolean;
    start: ReturnType<typeof vi.fn>;
    submit: ReturnType<typeof vi.fn>;
    cancel: ReturnType<typeof vi.fn>;
    onEvent: (event: ProviderAccountLoginEvent) => void;
  }> = [];
  const changed = vi.fn();
  const session = new ProviderAccountLoginSession({
    emit: (msg) => emitted.push(msg),
    store: {} as ProviderAccountStore,
    logger: createTestLogger(),
    onProviderAccountsChanged: changed,
    resolveTarget: (accountId) => (accountId === "known" ? { provider, env: {} } : null),
    createProcess: (options) => {
      const process = {
        id: `login-${processes.length + 1}`,
        accountId: options.accountId,
        isRunning: true,
        start: vi.fn(async () => {}),
        submit: vi.fn(),
        cancel: vi.fn(),
        onEvent: options.onEvent,
      };
      processes.push(process);
      return process;
    },
  });
  return { session, emitted, processes, changed };
}

describe("ProviderAccountLoginSession", () => {
  it("starts a sign-in and relays its events", async () => {
    const { session, emitted, processes, changed } = setup();
    await session.handleProviderAccountLoginStartRequest({
      type: "provider.account.login.start.request",
      accountId: "known",
      requestId: "r1",
    });
    expect(emitted[0]).toEqual({
      type: "provider.account.login.start.response",
      payload: { requestId: "r1", loginId: "login-1", error: null },
    });

    processes[0]!.onEvent({ kind: "url", url: "https://claude.ai/oauth/authorize?x" });
    processes[0]!.onEvent({
      kind: "exit",
      exitCode: 0,
      status: { loggedIn: true },
      cancelled: false,
    });
    expect(emitted.slice(1).map((msg) => msg.type)).toEqual([
      "provider.account.login.event",
      "provider.account.login.event",
    ]);
    expect(changed).toHaveBeenCalledTimes(1);
  });

  it("rejects unknown accounts and providers without an inline sign-in", async () => {
    const unknown = setup();
    await unknown.session.handleProviderAccountLoginStartRequest({
      type: "provider.account.login.start.request",
      accountId: "missing",
      requestId: "r1",
    });
    expect(unknown.emitted[0]).toMatchObject({ payload: { loginId: null } });

    const codex = setup("codex");
    await codex.session.handleProviderAccountLoginStartRequest({
      type: "provider.account.login.start.request",
      accountId: "known",
      requestId: "r1",
    });
    expect(codex.emitted[0]).toMatchObject({ payload: { loginId: null } });
    expect(codex.processes).toHaveLength(0);
  });

  it("submits to the running sign-in, cancels the previous one on restart and on dispose", async () => {
    const { session, emitted, processes } = setup();
    const start = (requestId: string) =>
      session.handleProviderAccountLoginStartRequest({
        type: "provider.account.login.start.request",
        accountId: "known",
        requestId,
      });
    await start("r1");
    await session.handleProviderAccountLoginSubmitRequest({
      type: "provider.account.login.submit.request",
      loginId: "login-1",
      code: "abc",
      requestId: "r2",
    });
    expect(processes[0]!.submit).toHaveBeenCalledWith("abc");
    expect(emitted.at(-1)).toMatchObject({ payload: { error: null } });

    await start("r3");
    expect(processes[0]!.cancel).toHaveBeenCalled();

    await session.handleProviderAccountLoginSubmitRequest({
      type: "provider.account.login.submit.request",
      loginId: "login-1",
      code: "abc",
      requestId: "r4",
    });
    expect(emitted.at(-1)).toMatchObject({ payload: { error: expect.any(String) } });

    session.dispose();
    expect(processes[1]!.cancel).toHaveBeenCalled();
  });
});
