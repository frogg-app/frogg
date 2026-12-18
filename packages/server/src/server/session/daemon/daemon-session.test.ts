import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, test } from "vitest";
import pino from "pino";
import {
  DaemonSession,
  type DaemonRuntimeConfig,
  type DaemonSessionHost,
} from "./daemon-session.js";
import type { DaemonWebSocketRuntimeDiagnosticSnapshot } from "./diagnostics.js";
import type { ProviderAvailability } from "../../agent/agent-manager.js";
import type { HubRelationshipManagement } from "../../hub/relationship-controller.js";
import type { SessionOutboundMessage } from "../../messages.js";
import type { DaemonConfigReloadResult } from "../../daemon-config-store.js";
import { createHostResources } from "../../host/host-resources.js";

const tempDirs: string[] = [];

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

function makeHome(): string {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "daemon-session-test-")));
  tempDirs.push(home);
  return home;
}

function restoreEnv(name: string, value: string | undefined): void {
  if (value === undefined) {
    delete process.env[name];
    return;
  }
  process.env[name] = value;
}

function makeSubsystem(overrides: {
  serverId?: string;
  daemonVersion?: string;
  daemonRuntimeConfig?: DaemonRuntimeConfig;
  listProviderAvailability?: () => Promise<ProviderAvailability[]>;
  getWebSocketRuntimeMetrics?: () => DaemonWebSocketRuntimeDiagnosticSnapshot | null;
  hubRelationships?: HubRelationshipManagement;
  reloadConfig?: () => DaemonConfigReloadResult;
}) {
  const emitted: SessionOutboundMessage[] = [];
  const restartIntents: Parameters<DaemonSessionHost["emitLifecycleIntent"]>[0][] = [];
  const host: DaemonSessionHost = {
    emit: (msg) => emitted.push(msg),
    emitLifecycleIntent: (intent) => restartIntents.push(intent),
  };
  const froggHome = makeHome();
  const subsystem = new DaemonSession({
    host,
    clientId: "client-1",
    froggHome,
    serverId: overrides.serverId,
    daemonVersion: overrides.daemonVersion,
    daemonRuntimeConfig: overrides.daemonRuntimeConfig,
    listAgents: () => [],
    listProjects: async () => [],
    listWorkspaces: async () => [],
    listProviderAvailability: overrides.listProviderAvailability ?? (async () => []),
    getWebSocketRuntimeMetrics: overrides.getWebSocketRuntimeMetrics,
    hubRelationships: overrides.hubRelationships,
    reloadConfig:
      overrides.reloadConfig ??
      (() => ({
        appliedPaths: [],
        restartRequiredPaths: [],
        overrideControlledPaths: [],
      })),
    logger: pino({ level: "silent" }),
  });
  return { subsystem, emitted, froggHome, restartIntents };
}

describe("DaemonSession host resources", () => {
  test("reports an error payload when host resources are not wired", async () => {
    const { subsystem, emitted } = makeSubsystem({});
    await subsystem.handleStorageCleanRequest({
      type: "daemon.storage.clean.request",
      requestId: "r1",
      categoryId: "logs",
    });
    expect(emitted[0]).toMatchObject({
      type: "daemon.storage.clean.response",
      payload: { requestId: "r1", categoryId: "logs", bytesFreed: 0, error: expect.any(String) },
    });
  });

  test("lists storage and refuses to clean a size-only category", async () => {
    const froggHome = makeHome();
    const hostResources = createHostResources({
      froggHome,
      tmpRoot: froggHome,
      logger: pino({ level: "silent" }),
    });
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: { listen: null, getRelayConfig: () => null, hostResources },
    });
    await subsystem.handleStorageListRequest({
      type: "daemon.storage.list.request",
      requestId: "r1",
    });
    await subsystem.handleStorageCleanRequest({
      type: "daemon.storage.clean.request",
      requestId: "r2",
      categoryId: "agents",
    });
    const list = emitted.find((m) => m.type === "daemon.storage.list.response");
    expect(list?.type === "daemon.storage.list.response" && list.payload.error).toBeNull();
    expect(
      list?.type === "daemon.storage.list.response" && list.payload.categories.map((c) => c.id),
    ).toContain("worktrees");
    expect(emitted.find((m) => m.type === "daemon.storage.clean.response")).toMatchObject({
      payload: { requestId: "r2", error: expect.stringMatching(/not cleanable/) },
    });
  });

  test("reports the alert level alongside the storage sizes", async () => {
    const froggHome = makeHome();
    const hostResources = createHostResources({
      froggHome,
      tmpRoot: froggHome,
      logger: pino({ level: "silent" }),
    });
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: null,
        getRelayConfig: () => null,
        hostResources,
        // A threshold under anything measurable, so a fresh home still trips it.
        getStorageAlerts: () => ({
          enabled: true,
          warnBytes: 0,
          criticalBytes: 1024 ** 4,
          notifyAt: "warn",
        }),
      },
    });
    await subsystem.handleStorageListRequest({
      type: "daemon.storage.list.request",
      requestId: "r1",
    });
    const list = emitted.find((m) => m.type === "daemon.storage.list.response");
    expect(list?.type === "daemon.storage.list.response" && list.payload.alert).toMatchObject({
      level: "warn",
      criticalBytes: 1024 ** 4,
    });
  });

  test("a write-permission caller may clear stale worktrees but not the daemon's logs", async () => {
    const froggHome = makeHome();
    const hostResources = createHostResources({
      froggHome,
      tmpRoot: froggHome,
      logger: pino({ level: "silent" }),
      worktrees: {
        worktreesBaseRoot: join(froggHome, "worktrees"),
        froggHome,
        listRepoRoots: async () => [],
        listReferencedPaths: async () => [],
      },
    });
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: { listen: null, getRelayConfig: () => null, hostResources },
    });
    await subsystem.handleStorageCleanRequest(
      { type: "daemon.storage.clean.request", requestId: "r1", categoryId: "logs" },
      { canManageDaemon: false },
    );
    await subsystem.handleStorageCleanRequest(
      { type: "daemon.storage.clean.request", requestId: "r2", categoryId: "worktrees" },
      { canManageDaemon: false },
    );
    const responses = emitted.filter((m) => m.type === "daemon.storage.clean.response");
    expect(responses[0]).toMatchObject({
      payload: { requestId: "r1", error: expect.stringMatching(/daemon management permission/) },
    });
    expect(responses[1]).toMatchObject({ payload: { requestId: "r2", error: null } });
  });
});

describe("DaemonSession", () => {
  test("security posture returns the live findings", () => {
    const posture = { findings: [{ id: "unclaimed", severity: "warning", fixAction: "claim" }] };
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: null,
        getRelayConfig: () => null,
        getSecurityPosture: () => posture,
      },
    });
    subsystem.handleGetSecurityPostureRequest({
      type: "daemon.get_security_posture.request",
      requestId: "req-sp",
    });
    expect(emitted).toEqual([
      {
        type: "daemon.get_security_posture.response",
        payload: { requestId: "req-sp", posture, error: null },
      },
    ]);
  });

  test("security posture reports an error without bootstrap wiring", () => {
    const { subsystem, emitted } = makeSubsystem({});
    subsystem.handleGetSecurityPostureRequest({
      type: "daemon.get_security_posture.request",
      requestId: "req-sp",
    });
    expect(emitted[0]).toMatchObject({
      payload: { requestId: "req-sp", posture: null, error: expect.any(String) },
    });
  });

  test("config reload returns the daemon-owned classification", () => {
    const { subsystem, emitted } = makeSubsystem({
      reloadConfig: () => ({
        appliedPaths: ["daemon.browserTools.enabled"],
        restartRequiredPaths: ["daemon.listen"],
        overrideControlledPaths: ["app.baseUrl"],
      }),
    });

    subsystem.handleConfigReloadRequest({
      type: "daemon.config.reload.request",
      requestId: "reload-1",
    });

    expect(emitted).toEqual([
      {
        type: "daemon.config.reload.response",
        payload: {
          requestId: "reload-1",
          appliedPaths: ["daemon.browserTools.enabled"],
          restartRequiredPaths: ["daemon.listen"],
          overrideControlledPaths: ["app.baseUrl"],
        },
      },
    ]);
  });

  test("config reload failures return a correlated RPC error", () => {
    const { subsystem, emitted } = makeSubsystem({
      reloadConfig: () => {
        throw new Error("Invalid config");
      },
    });

    subsystem.handleConfigReloadRequest({
      type: "daemon.config.reload.request",
      requestId: "reload-2",
    });

    expect(emitted).toEqual([
      {
        type: "rpc_error",
        payload: {
          requestId: "reload-2",
          requestType: "daemon.config.reload.request",
          error: "Invalid config",
          code: "handler_error",
        },
      },
    ]);
  });
  test("Hub relationship command failures return correlated RPC errors", async () => {
    const { subsystem, emitted } = makeSubsystem({
      hubRelationships: {
        connect: async () => {
          throw new Error("Hub rejected enrollment (401)");
        },
        status: () => ({
          state: "not_connected",
          daemonId: null,
          hubOrigin: null,
          scopes: [],
          connectedAt: null,
          lastError: null,
        }),
        disconnect: async () => {
          throw new Error("Hub revocation failed (503)");
        },
      },
    });

    await subsystem.handleHubRelationshipRequest({
      type: "hub.management.daemon.connect.request",
      requestId: "connect-1",
      hubUrl: "https://hub.test",
      token: "token",
    });
    await subsystem.handleHubRelationshipRequest({
      type: "hub.management.daemon.disconnect.request",
      requestId: "disconnect-1",
      force: false,
    });

    expect(emitted).toEqual([
      {
        type: "rpc_error",
        payload: {
          requestId: "connect-1",
          requestType: "hub.management.daemon.connect.request",
          error: "Hub rejected enrollment (401)",
          code: "handler_error",
        },
      },
      {
        type: "rpc_error",
        payload: {
          requestId: "disconnect-1",
          requestType: "hub.management.daemon.disconnect.request",
          error: "Hub revocation failed (503)",
          code: "handler_error",
        },
      },
    ]);
  });

  test("status reports identity, runtime config, and providers with errors normalized to null", async () => {
    const { subsystem, emitted } = makeSubsystem({
      serverId: "srv-1",
      daemonVersion: "1.2.3",
      daemonRuntimeConfig: { listen: "127.0.0.1:9999", getRelayConfig: () => null },
      listProviderAvailability: async () => [
        { provider: "claude", available: true, error: null },
        { provider: "codex", available: false, error: "boom" },
      ],
    });

    await subsystem.handleGetStatusRequest({ type: "daemon.get_status.request", requestId: "s-1" });

    expect(emitted).toEqual([
      {
        type: "daemon.get_status.response",
        payload: {
          requestId: "s-1",
          serverId: "srv-1",
          version: "1.2.3",
          pid: process.pid,
          nodePath: process.execPath,
          startedAt: null,
          listen: "127.0.0.1:9999",
          relay: null,
          providers: [
            { provider: "claude", available: true, error: null },
            { provider: "codex", available: false, error: "boom" },
          ],
        },
      },
    ]);
  });

  test("status falls back to null fields and an empty provider list when listing rejects", async () => {
    const { subsystem, emitted } = makeSubsystem({
      serverId: "srv-1",
      daemonVersion: "1.2.3",
      daemonRuntimeConfig: { listen: "127.0.0.1:9999", getRelayConfig: () => null },
      listProviderAvailability: async () => {
        throw new Error("provider listing failed");
      },
    });

    await subsystem.handleGetStatusRequest({ type: "daemon.get_status.request", requestId: "s-2" });

    expect(emitted).toEqual([
      {
        type: "daemon.get_status.response",
        payload: {
          requestId: "s-2",
          serverId: "srv-1",
          version: "1.2.3",
          pid: process.pid,
          nodePath: process.execPath,
          startedAt: null,
          listen: null,
          relay: null,
          providers: [],
        },
      },
    ]);
  });

  test("pairing offer is empty when relay is disabled", async () => {
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: "127.0.0.1:9999",
        getRelayConfig: () => ({
          enabled: false,
          endpoint: "relay.example.test:443",
          publicEndpoint: "relay.example.test:443",
          useTls: true,
          publicUseTls: true,
        }),
      },
    });

    await subsystem.handleGetPairingOfferRequest({
      type: "daemon.get_pairing_offer.request",
      requestId: "p-1",
    });

    expect(emitted).toEqual([
      {
        type: "daemon.get_pairing_offer.response",
        payload: { requestId: "p-1", url: "", qr: null, relayEnabled: false },
      },
    ]);
  });

  test("pairing offer mints a real connection URL when relay is enabled", async () => {
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: "127.0.0.1:9999",
        appBaseUrl: "https://app.example.test",
        getRelayConfig: () => ({
          enabled: true,
          endpoint: "relay.example.test:443",
          publicEndpoint: "relay.example.test:443",
          useTls: true,
          publicUseTls: true,
        }),
      },
    });

    await subsystem.handleGetPairingOfferRequest({
      type: "daemon.get_pairing_offer.request",
      requestId: "p-2",
    });

    expect(emitted).toHaveLength(1);
    const message = emitted[0];
    expect(message.type).toBe("daemon.get_pairing_offer.response");
    if (message.type !== "daemon.get_pairing_offer.response") {
      throw new Error("expected a pairing offer response");
    }
    expect(message.payload.requestId).toBe("p-2");
    expect(message.payload.relayEnabled).toBe(true);
    expect(message.payload.url.startsWith("https://app.example.test")).toBe(true);
    expect(typeof message.payload.qr).toBe("string");
  });

  test("pairing offer reads relay state at request time", async () => {
    let enabled = false;
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: "127.0.0.1:9999",
        appBaseUrl: "https://app.example.test",
        getRelayConfig: () => ({
          enabled,
          endpoint: "relay.example.test:443",
          publicEndpoint: "relay.example.test:443",
          useTls: true,
          publicUseTls: true,
        }),
      },
    });

    await subsystem.handleGetPairingOfferRequest({
      type: "daemon.get_pairing_offer.request",
      requestId: "disabled",
    });
    enabled = true;
    await subsystem.handleGetPairingOfferRequest({
      type: "daemon.get_pairing_offer.request",
      requestId: "enabled",
    });

    const pairingResponses = emitted.filter(
      (message) => message.type === "daemon.get_pairing_offer.response",
    );
    expect(pairingResponses[0]?.payload.relayEnabled).toBe(false);
    expect(pairingResponses[1]?.payload.relayEnabled).toBe(true);
    expect(pairingResponses[1]?.payload.url).toContain("/code/");
  });

  test("diagnostics includes a log tail and redacts connection secrets", async () => {
    const { subsystem, emitted, froggHome } = makeSubsystem({
      serverId: "srv-1",
      daemonVersion: "1.2.3",
      daemonRuntimeConfig: {
        listen: "127.0.0.1:9999",
        getRelayConfig: () => ({
          enabled: true,
          endpoint: "relay.secret.test:443",
          publicEndpoint: "relay.secret.test:443",
          useTls: true,
          publicUseTls: true,
        }),
      },
    });
    writeFileSync(
      join(froggHome, "daemon.log"),
      "first line\nrelay.secret.test:443 token=super-secret frogg://pairing-secret\n",
    );

    await subsystem.handleDiagnosticsRequest({ type: "diagnostics.request", requestId: "d-1" });

    expect(emitted).toHaveLength(1);
    const message = emitted[0];
    expect(message.type).toBe("diagnostics.response");
    if (message.type !== "diagnostics.response") {
      throw new Error("expected diagnostics response");
    }
    expect(message.payload.requestId).toBe("d-1");
    expect(message.payload.diagnostic).toContain("Daemon log tail");
    expect(message.payload.diagnostic).toContain("first line");
    expect(message.payload.diagnostic).not.toContain("relay.secret.test:443");
    expect(message.payload.diagnostic).not.toContain("super-secret");
    expect(message.payload.diagnostic).not.toContain("pairing-secret");
  });

  test("diagnostics includes the PATH and shell visible to the daemon", async () => {
    const originalPath = process.env.PATH;
    const originalShell = process.env.SHELL;
    const originalComSpec = process.env.ComSpec;
    const originalCOMSPEC = process.env.COMSPEC;
    try {
      process.env.PATH = "/opt/frogg-test/bin:/usr/bin";
      process.env.SHELL = "/bin/frogg-test-shell";
      delete process.env.ComSpec;
      delete process.env.COMSPEC;

      const { subsystem, emitted } = makeSubsystem({});

      await subsystem.handleDiagnosticsRequest({ type: "diagnostics.request", requestId: "d-env" });

      expect(emitted).toHaveLength(1);
      const message = emitted[0];
      expect(message.type).toBe("diagnostics.response");
      if (message.type !== "diagnostics.response") {
        throw new Error("expected diagnostics response");
      }
      expect(message.payload.diagnostic).toContain("PATH: /opt/frogg-test/bin:/usr/bin");
      expect(message.payload.diagnostic).toContain("Shell: SHELL=/bin/frogg-test-shell");
    } finally {
      restoreEnv("PATH", originalPath);
      restoreEnv("SHELL", originalShell);
      restoreEnv("ComSpec", originalComSpec);
      restoreEnv("COMSPEC", originalCOMSPEC);
    }
  });

  test("diagnostics includes the last flushed websocket runtime metrics", async () => {
    const { subsystem, emitted } = makeSubsystem({
      getWebSocketRuntimeMetrics: () => ({
        collectedAt: "2026-01-02T03:04:05.000Z",
        windowMs: 30_000,
        uptimeSeconds: 12.345,
        memory: {
          rss: 1024 * 1024 * 64,
          heapTotal: 1024 * 1024 * 32,
          heapUsed: 1024 * 1024 * 12,
          external: 1024 * 1024 * 3,
          arrayBuffers: 1024 * 512,
        },
        final: false,
        sessions: {
          activeConnections: 2,
          externalSessionKeys: 3,
          reconnectGraceSessions: 1,
        },
        sockets: {
          activeSockets: 2,
          pendingConnections: 1,
        },
        counters: {
          connectedAwaitingHello: 1,
          helloResumed: 0,
          helloNew: 2,
          pendingDisconnected: 0,
          sessionDisconnectedWaitingReconnect: 0,
          sessionSocketDisconnectedAttached: 0,
          sessionCleanup: 0,
          validationFailed: 0,
          binaryBeforeHelloRejected: 0,
          pendingMessageRejectedBeforeHello: 0,
          missingConnectionForMessage: 0,
          unexpectedHelloOnActiveConnection: 0,
          relayExternalSocketAttached: 0,
          originRejected: 0,
          hostRejected: 0,
        },
        inboundMessageTypesTop: [["session", 4]],
        inboundSessionRequestTypesTop: [["diagnostics.request", 2]],
        outboundMessageTypesTop: [["session_message", 5]],
        outboundSessionMessageTypesTop: [["diagnostics.response", 2]],
        outboundAgentStreamTypesTop: [["timeline:message", 3]],
        outboundAgentStreamAgentsTop: [["agent-1", 3]],
        outboundBinaryFrameTypesTop: [["binary", 1]],
        bufferedAmount: {
          p95: 128,
          max: 256,
        },
        eventLoopDelay: {
          p50Ms: 1,
          p99Ms: 4,
          maxMs: 7,
        },
        runtime: {
          inflightRequests: 1,
          peakInflightRequests: 3,
          terminalSubscriptionCount: 4,
          terminalDirectorySubscriptionCount: 5,
          checkoutDiffTargetCount: 6,
          checkoutDiffSubscriptionCount: 7,
          checkoutDiffWatcherCount: 8,
          checkoutDiffFallbackRefreshTargetCount: 9,
        },
        latency: [
          {
            type: "diagnostics.request",
            count: 2,
            minMs: 3,
            maxMs: 7,
            p50Ms: 4,
            totalMs: 11,
          },
        ],
        agents: {
          total: 10,
          byLifecycle: {
            idle: 8,
            running: 2,
          },
          withActiveForegroundTurn: 2,
          timelineStats: {
            totalItems: 42,
            maxItemsPerAgent: 12,
          },
        },
      }),
    });

    await subsystem.handleDiagnosticsRequest({ type: "diagnostics.request", requestId: "d-2" });

    expect(emitted).toHaveLength(1);
    const message = emitted[0];
    expect(message.type).toBe("diagnostics.response");
    if (message.type !== "diagnostics.response") {
      throw new Error("expected diagnostics response");
    }
    expect(message.payload.diagnostic).toContain("WebSocket runtime metrics");
    expect(message.payload.diagnostic).toContain("Collected at: 2026-01-02T03:04:05.000Z");
    expect(message.payload.diagnostic).toContain("Process uptime: 12s");
    expect(message.payload.diagnostic).toContain(
      "Process memory: rss=64.0 MiB, heap=12.0 MiB / 32.0 MiB",
    );
    expect(message.payload.diagnostic).toContain(
      "Sessions: active=2, externalKeys=3, reconnectGrace=1",
    );
    expect(message.payload.diagnostic).toContain(
      "Latency: diagnostics.request count=2 p50=4ms max=7ms total=11ms",
    );
    expect(message.payload.diagnostic).toContain("Inbound session requests: diagnostics.request=2");
    expect(message.payload.diagnostic).toContain(
      "Checkout diff: targets=6, subscriptions=7, watchers=8, fallbackRefreshTargets=9",
    );
    expect(message.payload.diagnostic).toContain("Agent lifecycle: idle=8, running=2");
  });
});

describe("DaemonSession self-update RPCs", () => {
  test("answer not updatable when the daemon has no update service wired", async () => {
    const { subsystem, emitted } = makeSubsystem({ daemonVersion: "0.1.13" });
    await subsystem.handleUpdateCheckRequest({
      type: "daemon.update.check.request",
      requestId: "check-1",
      channel: "beta",
    });
    await subsystem.handleUpdateStartRequest({
      type: "daemon.update.start.request",
      requestId: "start-1",
    });
    subsystem.handleUpdateGetStatusRequest({
      type: "daemon.update.get_status.request",
      requestId: "status-1",
    });
    expect(emitted).toEqual([
      {
        type: "daemon.update.check.response",
        payload: {
          requestId: "check-1",
          updatable: false,
          reason: "Self-update is not available on this daemon.",
          currentVersion: "0.1.13",
          channel: "beta",
          latestVersion: null,
          updateAvailable: false,
          releaseUrl: null,
          error: null,
        },
      },
      {
        type: "daemon.update.start.response",
        payload: {
          requestId: "start-1",
          accepted: false,
          runId: null,
          targetVersion: null,
          error: "Self-update is not available on this daemon.",
        },
      },
      {
        type: "daemon.update.get_status.response",
        payload: {
          requestId: "status-1",
          updatable: false,
          reason: "Self-update is not available on this daemon.",
          currentVersion: "0.1.13",
          installDir: null,
          run: null,
          lastResult: null,
        },
      },
    ]);
  });

  test("delegate to the update service and correlate its answers", async () => {
    const calls: string[] = [];
    const update = {
      installInfo: { runningRoot: null },
      async check(input: { channel?: string }) {
        calls.push(`check:${input.channel}`);
        return {
          updatable: true,
          reason: null,
          currentVersion: "0.1.13",
          channel: "stable" as const,
          latestVersion: "0.1.14",
          updateAvailable: true,
          releaseUrl: null,
          error: null,
        };
      },
      async start(input: { version?: string }) {
        calls.push(`start:${input.version}`);
        return { accepted: true, runId: "run-1", targetVersion: "0.1.14", error: null };
      },
      status() {
        return {
          updatable: true,
          reason: null,
          currentVersion: "0.1.13",
          installDir: "/opt/frogg",
          run: null,
          lastResult: {
            from: "0.1.12",
            to: "0.1.13",
            status: "applied" as const,
            reason: null,
            at: "2026-09-03T00:00:00.000Z",
          },
        };
      },
    };
    const { subsystem, emitted } = makeSubsystem({
      daemonVersion: "0.1.13",
      daemonRuntimeConfig: {
        listen: "0.0.0.0:9993",
        update: update as unknown as DaemonRuntimeConfig["update"],
        getRelayConfig: () => null,
      },
    });
    await subsystem.handleUpdateCheckRequest({
      type: "daemon.update.check.request",
      requestId: "check-2",
    });
    await subsystem.handleUpdateStartRequest({
      type: "daemon.update.start.request",
      requestId: "start-2",
      version: "0.1.14",
    });
    subsystem.handleUpdateGetStatusRequest({
      type: "daemon.update.get_status.request",
      requestId: "status-2",
    });
    expect(calls).toEqual(["check:undefined", "start:0.1.14"]);
    expect(emitted.map((msg) => msg.type)).toEqual([
      "daemon.update.check.response",
      "daemon.update.start.response",
      "daemon.update.get_status.response",
    ]);
    expect(emitted[1]).toMatchObject({
      payload: { requestId: "start-2", accepted: true, runId: "run-1" },
    });
    expect(emitted[2]).toMatchObject({
      payload: {
        requestId: "status-2",
        installDir: "/opt/frogg",
        lastResult: { status: "applied" },
      },
    });
  });
});

describe("daemon.service.*", () => {
  test("reports unavailable without wiring", () => {
    const { subsystem, emitted } = makeSubsystem({});
    subsystem.handleServiceGetStatusRequest({
      type: "daemon.service.get_status.request",
      requestId: "r1",
    });
    expect(emitted[0]).toMatchObject({
      type: "daemon.service.get_status.response",
      payload: { requestId: "r1", status: null },
    });
  });

  test("install responds before handing off", async () => {
    const order: string[] = [];
    const service = {
      status: () => {
        throw new Error("unused");
      },
      prepare: () => ({ accepted: true, restarting: true, error: null }),
      handOff: () => order.push("handOff"),
    };
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: null,
        getRelayConfig: () => null,
        service: service as never,
      },
    });
    subsystem.handleServiceInstallRequest({
      type: "daemon.service.install.request",
      requestId: "r2",
    });
    order.push(`emitted:${emitted.length}`);
    expect(emitted[0]).toMatchObject({
      type: "daemon.service.install.response",
      payload: { requestId: "r2", accepted: true, restarting: true, error: null },
    });
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(order).toEqual(["emitted:1", "handOff"]);
  });

  test("a refused install never hands off", async () => {
    let handedOff = false;
    const service = {
      prepare: () => ({ accepted: false, restarting: false, error: "nope" }),
      handOff: () => {
        handedOff = true;
      },
    };
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: { listen: null, getRelayConfig: () => null, service: service as never },
    });
    subsystem.handleServiceInstallRequest({
      type: "daemon.service.install.request",
      requestId: "r3",
    });
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(emitted[0]).toMatchObject({ payload: { accepted: false, error: "nope" } });
    expect(handedOff).toBe(false);
  });
});

describe("DaemonSession branch hygiene RPCs", () => {
  test("errors when branch hygiene is not wired", async () => {
    const { subsystem, emitted } = makeSubsystem({});
    await subsystem.handleBranchesGetReportRequest({
      type: "project.branches.get_report.request",
      requestId: "r1",
      cwd: "/repo",
    });
    expect(emitted[0]).toMatchObject({
      type: "project.branches.get_report.response",
      payload: { requestId: "r1", cwd: "/repo", report: null, error: expect.any(String) },
    });
  });

  test("reports, deletes with confirmRemote and updates settings", async () => {
    const calls: unknown[] = [];
    const settings = { autoCleanLocal: false, threshold: 10, intervalMinutes: 360 };
    const branchHygiene = {
      report: async (cwd: string, opts: unknown) => {
        calls.push(["report", cwd, opts]);
        return {
          cwd,
          repoRoot: "/repo",
          generatedAt: "2026-12-16T00:00:00.000Z",
          remote: "origin",
          bases: ["origin/main"],
          ghAvailable: true,
          items: [],
          counts: { merged: 0, gone: 0, stale: 0, active: 0, protected: 0, worktrees: 0 },
          cleanable: 0,
        };
      },
      getSettings: async () => settings,
      delete: async (cwd: string, ids: string[], opts: unknown) => {
        calls.push(["delete", cwd, ids, opts]);
        return ids.map((id) => ({ id, ok: true, error: null }));
      },
      updateSettings: async (_cwd: string, patch: object) => ({ ...settings, ...patch }),
    };
    const { subsystem, emitted } = makeSubsystem({
      daemonRuntimeConfig: {
        listen: null,
        getRelayConfig: () => null,
        hostResources: { branchHygiene } as unknown as NonNullable<
          DaemonRuntimeConfig["hostResources"]
        >,
      },
    });
    await subsystem.handleBranchesGetReportRequest({
      type: "project.branches.get_report.request",
      requestId: "r1",
      cwd: "/repo/sub",
      refresh: false,
    });
    await subsystem.handleBranchesDeleteRequest({
      type: "project.branches.delete.request",
      requestId: "r2",
      cwd: "/repo",
      ids: ["remote:origin/x"],
      confirmRemote: true,
    });
    await subsystem.handleBranchesUpdateSettingsRequest({
      type: "project.branches.update_settings.request",
      requestId: "r3",
      cwd: "/repo",
      settings: { autoCleanLocal: true },
    });
    expect(calls).toEqual([
      ["report", "/repo/sub", { refresh: false, onProgress: expect.any(Function) }],
      ["delete", "/repo", ["remote:origin/x"], { confirmRemote: true }],
    ]);
    expect(emitted.map((m) => m.type)).toEqual([
      "project.branches.get_report.response",
      "project.branches.delete.response",
      "project.branches.update_settings.response",
    ]);
    expect(emitted[0]).toMatchObject({
      payload: { error: null, report: { repoRoot: "/repo" }, settings },
    });
    expect(emitted[1]).toMatchObject({
      payload: { results: [{ id: "remote:origin/x", ok: true }] },
    });
    expect(emitted[2]).toMatchObject({ payload: { settings: { autoCleanLocal: true } } });
  });
});
