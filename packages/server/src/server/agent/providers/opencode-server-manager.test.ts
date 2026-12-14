import type { ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer, type ServerResponse } from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { Writable } from "node:stream";
import pino, { type Logger } from "pino";
import { afterEach, describe, expect, test, vi } from "vitest";

import { findExecutable } from "../../../executable-resolution/executable-resolution.js";
import { createTestLogger } from "../../../test-utils/test-logger.js";
import type {
  ManagedProcessRecord,
  ManagedProcessRecordInput,
  ManagedProcessRegistry,
  ManagedProcessReapResult,
} from "../../managed-processes/managed-processes.js";
import type { ProcessTerminator, TreeKillTarget } from "../../../utils/tree-kill.js";
import {
  OpenCodeServerManager,
  type OpenCodeCommandPrefixResolver,
  type OpenCodePortAllocator,
  type OpenCodeServerAuthVerifier,
  type OpenCodeServerProcessSpawner,
} from "./opencode/server-manager.js";

afterEach(() => {
  vi.useRealTimers();
});

describe("OpenCodeServerManager generations", () => {
  test("logs generation lifecycle transitions", async () => {
    const { logger, records } = createCapturingLogger();
    const { manager } = createTestManager([4081, 4082], { logger });

    const first = await manager.acquireCurrent();
    const second = await manager.acquireNew();
    await second.release();
    await first.release();
    await manager.shutdown();

    expect(records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ msg: "OpenCode server generation started", port: 4081 }),
        expect.objectContaining({ msg: "OpenCode server generation retired", port: 4081 }),
        expect.objectContaining({ msg: "OpenCode server generation started", port: 4082 }),
        expect.objectContaining({ msg: "OpenCode server generation released", port: 4082 }),
        expect.objectContaining({ msg: "OpenCode server generation exited", port: 4081 }),
      ]),
    );
  });
  test("shares one real SDK event stream across acquisitions until generation shutdown", async () => {
    const responses: ServerResponse[] = [];
    let requestCount = 0;
    const upstream = createServer((_request, response) => {
      requestCount += 1;
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.flushHeaders();
      responses.push(response);
    });
    await new Promise<void>((resolve) => upstream.listen(0, "127.0.0.1", resolve));
    const address = upstream.address();
    if (!address || typeof address === "string") throw new Error("Missing upstream address");
    const { manager } = createTestManager([address.port]);

    const first = await manager.acquireCurrent();
    const second = await manager.acquireCurrent();
    expect(first.events).toBe(second.events);
    await vi.waitFor(() => expect(responses).toHaveLength(1));
    responses[0]?.write(
      `data: ${JSON.stringify({ directory: "/workspace", payload: { type: "server.connected", properties: {} } })}\n\n`,
    );
    await first.events.ready();
    expect(requestCount).toBe(1);

    await first.release();
    expect(requestCount).toBe(1);
    await second.release();
    expect(requestCount).toBe(1);
    await manager.shutdown();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  });

  test("uses an explicit base environment for the server process", async () => {
    const baseEnv = { HOME: "/isolated/home", PATH: "/isolated/bin" };
    const { manager, runtime } = createTestManager([4091], { baseEnv });

    const acquisition = await manager.acquireCurrent();

    expect(runtime.spawnCalls[0]?.options.baseEnv).toEqual(baseEnv);
    await acquisition.release();
  });

  test("rotation creates a new current server without killing a referenced old server", async () => {
    const { manager, runtime } = createTestManager([4101, 4102]);

    const oldAcquisition = await manager.acquireCurrent();
    const newAcquisition = await manager.acquireNew();

    expect(oldAcquisition.server.url).toBe("http://127.0.0.1:4101");
    expect(newAcquisition.server.url).toBe("http://127.0.0.1:4102");
    expect(runtime.terminatedPorts).toEqual([]);

    await newAcquisition.release();
    await oldAcquisition.release();

    expect(runtime.terminatedPorts).toEqual([4102, 4101]);
  });

  test("new acquisitions after rotation use the new server", async () => {
    const { manager, runtime } = createTestManager([4201, 4202]);

    const oldAcquisition = await manager.acquireCurrent();
    const rotatedAcquisition = await manager.acquireNew();
    const nextAcquisition = await manager.acquireCurrent();

    expect(nextAcquisition.server.url).toBe("http://127.0.0.1:4202");
    expect(runtime.terminatedPorts).toEqual([]);

    await rotatedAcquisition.release();
    expect(runtime.terminatedPorts).toEqual([]);
    await nextAcquisition.release();
    await oldAcquisition.release();
  });

  test("concurrent new-server acquisitions share one fresh generation", async () => {
    const { manager, runtime } = createTestManager([4251, 4252, 4253]);

    const initialAcquisition = await manager.acquireCurrent();
    await initialAcquisition.release();

    const [modelsAcquisition, modesAcquisition] = await Promise.all([
      manager.acquireNew(),
      manager.acquireNew(),
    ]);

    expect(modelsAcquisition.server.url).toBe("http://127.0.0.1:4252");
    expect(modesAcquisition.server.url).toBe("http://127.0.0.1:4252");
    expect(runtime.launchedPorts).toEqual([4251, 4252]);

    await modesAcquisition.release();
    await modelsAcquisition.release();
  });

  test("release is idempotent", async () => {
    const { manager, runtime } = createTestManager([4301, 4302]);

    const oldAcquisition = await manager.acquireCurrent();
    const newAcquisition = await manager.acquireNew();
    await newAcquisition.release();

    await oldAcquisition.release();
    await oldAcquisition.release();

    expect(runtime.terminatedPorts).toEqual([4302, 4301]);
  });

  test("shutdown kills current and retired servers", async () => {
    const { manager, runtime } = createTestManager([4401, 4402]);

    await manager.acquireCurrent();
    await manager.acquireNew();

    await manager.shutdown();

    expect(runtime.terminatedPorts).toEqual([4402, 4401]);
  });

  test("shutdown still signals a process after an earlier kill signal if it has not exited", async () => {
    const { manager, runtime } = createTestManager([4451]);

    await manager.acquireCurrent();
    runtime.processForPort(4451).markKillSignalSent();

    await manager.shutdown();

    expect(runtime.terminatedPorts).toEqual([4451]);
  });

  test("startup timeout kills the spawned server and removes its managed-process record", async () => {
    vi.useFakeTimers();
    const { manager, runtime } = createTestManager([4471], { autoAnnounce: false });

    const acquisition = manager.acquireCurrent();
    const failure = expect(acquisition).rejects.toThrow("OpenCode server startup timeout");
    await runtime.settle();

    await vi.advanceTimersByTimeAsync(30_000);

    await failure;
    expect(runtime.terminatedPorts).toEqual([4471]);
    expect(await runtime.managedProcesses.list()).toEqual([]);
  });

  test("aborted acquisition transfers no reference and leaves startup reusable", async () => {
    const { manager, runtime } = createTestManager([4477], { autoAnnounce: false });
    const controller = new AbortController();

    const abortedAcquisition = manager.acquireCurrent(controller.signal);
    await runtime.settle();
    controller.abort(new Error("catalog refresh expired"));

    await expect(abortedAcquisition).rejects.toThrow("catalog refresh expired");
    runtime.processForPort(4477).announceListening();

    const nextAcquisition = await manager.acquireCurrent();
    expect(nextAcquisition.server.url).toBe("http://127.0.0.1:4477");
    expect(runtime.launchedPorts).toEqual([4477]);

    await nextAcquisition.release();
    expect(runtime.terminatedPorts).toEqual([4477]);
  });

  test("shutdown kills a server that is still starting", async () => {
    const { manager, runtime } = createTestManager([4472], { autoAnnounce: false });

    const acquisition = manager.acquireCurrent();
    await runtime.settle();

    await manager.shutdown();

    await expect(acquisition).rejects.toThrow("OpenCode server exited with code null");
    expect(runtime.terminatedPorts).toEqual([4472]);
    expect(await runtime.managedProcesses.list()).toEqual([]);
  });

  test("dedicated server startup is protected from retired cleanup", async () => {
    const { manager, runtime } = createTestManager([4473, 4474], { autoAnnounce: false });

    const currentStart = manager.acquireCurrent();
    await runtime.settle();
    runtime.processForPort(4473).announceListening();
    const currentAcquisition = await currentStart;

    const dedicatedStart = manager.acquireDedicated({ TEST_ENV: "custom" });
    await runtime.settle();

    await currentAcquisition.release();
    expect(runtime.terminatedPorts).toEqual([4473]);

    runtime.processForPort(4474).announceListening();
    const dedicatedAcquisition = await dedicatedStart;

    expect(dedicatedAcquisition.server.url).toBe("http://127.0.0.1:4474");

    await dedicatedAcquisition.release();
    expect(runtime.terminatedPorts).toEqual([4473, 4474]);
  });

  test("acquireExisting keeps a retired dedicated server alive until every reference releases", async () => {
    const { manager, runtime } = createTestManager([4475]);

    const dedicatedAcquisition = await manager.acquireDedicated({ FROGG_AGENT_ID: "parent" });
    const existingAcquisition = manager.acquireExisting(dedicatedAcquisition.server.url);

    expect(existingAcquisition?.server.url).toBe("http://127.0.0.1:4475");

    await dedicatedAcquisition.release();
    expect(runtime.terminatedPorts).toEqual([]);

    await existingAcquisition?.release();
    expect(runtime.terminatedPorts).toEqual([4475]);
  });

  test("acquireExisting returns null for unknown or dead server urls", async () => {
    const { manager, runtime } = createTestManager([4476]);

    const acquisition = await manager.acquireDedicated({ FROGG_AGENT_ID: "parent" });
    const url = acquisition.server.url;

    expect(manager.acquireExisting("http://127.0.0.1:9999")).toBe(null);

    await acquisition.release();
    expect(runtime.terminatedPorts).toEqual([4476]);
    expect(manager.acquireExisting(url)).toBe(null);
  });

  test("repeated rotations leave zero unreferenced retired servers", async () => {
    const { manager, runtime } = createTestManager([4501, 4502, 4503]);

    const firstAcquisition = await manager.acquireCurrent();
    const secondAcquisition = await manager.acquireNew();
    await secondAcquisition.release();
    const thirdAcquisition = await manager.acquireNew();
    await thirdAcquisition.release();
    await firstAcquisition.release();

    expect(runtime.terminatedPorts).toEqual([4502, 4503, 4501]);
  });

  test("final release detaches the terminating generation before a concurrent acquire", async () => {
    const { manager, runtime } = createTestManager([4551, 4552]);

    const first = await manager.acquireCurrent();
    const release = first.release();
    const next = await manager.acquireCurrent();

    await release;
    expect(next.server.url).toBe("http://127.0.0.1:4552");
    expect(runtime.terminatedPorts).toEqual([4551]);

    await next.release();
  });
});

describe("OpenCodeServerManager server authentication", () => {
  test("gives every generation its own password through the spawn env only", async () => {
    const { logger, records } = createCapturingLogger();
    const { manager, runtime } = createTestManager([4701, 4702], {
      logger,
      baseEnv: { OPENCODE_SERVER_PASSWORD: "from-base", OPENCODE_SERVER_USERNAME: "base" },
      runtimeSettings: { env: { OPENCODE_SERVER_PASSWORD: "from-settings" } },
    });

    const first = await manager.acquireCurrent();
    const second = await manager.acquireNew();

    const passwords = runtime.spawnCalls.map(
      (call) => call.options.envOverlay?.OPENCODE_SERVER_PASSWORD,
    );
    expect(passwords).toHaveLength(2);
    for (const password of passwords) {
      expect(password).toMatch(/^[A-Za-z0-9_-]{43}$/);
    }
    expect(passwords[0]).not.toBe(passwords[1]);
    expect(
      runtime.spawnCalls.map((call) => call.options.envOverlay?.OPENCODE_SERVER_USERNAME),
    ).toEqual(["opencode", "opencode"]);
    expect(first.server.authorization).toBe(basicAuthorization(passwords[0]!));
    expect(second.server.authorization).toBe(basicAuthorization(passwords[1]!));
    expect(runtime.authCheckedUrls).toEqual(["http://127.0.0.1:4701", "http://127.0.0.1:4702"]);

    await second.release();
    await first.release();
    await manager.shutdown();

    const recorded = JSON.stringify([
      records,
      await runtime.managedProcesses.list(),
      runtime.spawnCalls.map((call) => call.args),
    ]);
    for (const password of passwords) {
      expect(recorded).not.toContain(password);
    }
    expect(recorded).not.toContain(first.server.authorization);
  });

  test("daemon-wide env rides the shared spawn and the scrub target stays the password alone", async () => {
    const { manager, runtime } = createTestManager([4731], {
      resolveServerEnv: () => ({ PATH: "/cli/dir:/usr/bin", FROGG_CLI: "/cli/dir/frogg" }),
    });

    const acquisition = await manager.acquireCurrent();

    const overlay = runtime.spawnCalls[0]?.options.envOverlay;
    expect(overlay?.PATH).toBe("/cli/dir:/usr/bin");
    expect(overlay?.FROGG_CLI).toBe("/cli/dir/frogg");
    expect(overlay?.OPENCODE_SERVER_PASSWORD).toMatch(/^[A-Za-z0-9_-]{43}$/);
    await acquisition.release();
  });

  test("daemon-wide env cannot replace the server password", async () => {
    const { manager, runtime } = createTestManager([4732], {
      resolveServerEnv: () => ({ OPENCODE_SERVER_PASSWORD: "daemon" }),
    });

    const acquisition = await manager.acquireCurrent();

    expect(runtime.spawnCalls[0]?.options.envOverlay?.OPENCODE_SERVER_PASSWORD).not.toBe("daemon");
    await acquisition.release();
  });

  test("a failing daemon-wide env resolver fails the spawn instead of starting without it", async () => {
    const { manager, runtime } = createTestManager([4733], {
      resolveServerEnv: () => {
        throw new Error("FROGG_CLI is set to /nope, which does not exist");
      },
    });

    await expect(manager.acquireCurrent()).rejects.toThrow(/does not exist/);
    expect(runtime.spawnCalls).toHaveLength(0);
  });

  test("dedicated launch env cannot replace the server password", async () => {
    const { manager, runtime } = createTestManager([4711]);

    const acquisition = await manager.acquireDedicated({ OPENCODE_SERVER_PASSWORD: "launch" });

    const password = runtime.spawnCalls[0]?.options.envOverlay?.OPENCODE_SERVER_PASSWORD;
    expect(password).not.toBe("launch");
    expect(acquisition.server.authorization).toBe(basicAuthorization(password!));
    await acquisition.release();
  });

  test("acquireExisting hands out the same credentials as the original acquisition", async () => {
    const { manager } = createTestManager([4721]);

    const first = await manager.acquireCurrent();
    const existing = manager.acquireExisting(first.server.url);

    expect(existing?.server).toEqual(first.server);
    await existing?.release();
    await first.release();
  });

  test("the event stream authenticates with the generation's credentials", async () => {
    const authorizations: Array<string | undefined> = [];
    const upstream = createServer((request, response) => {
      authorizations.push(request.headers.authorization);
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.flushHeaders();
    });
    await new Promise<void>((resolve) => upstream.listen(0, "127.0.0.1", resolve));
    const address = upstream.address();
    if (!address || typeof address === "string") throw new Error("Missing upstream address");
    const { manager } = createTestManager([address.port]);

    const acquisition = await manager.acquireCurrent();
    await vi.waitFor(() => expect(authorizations).toHaveLength(1));
    expect(authorizations[0]).toBe(acquisition.server.authorization);

    await acquisition.release();
    await manager.shutdown();
    upstream.closeAllConnections();
    await new Promise<void>((resolve) => upstream.close(() => resolve()));
  });

  test("startup fails and kills the server when the auth check fails", async () => {
    const { manager, runtime } = createTestManager([4731], {
      verifyServerAuth: async () => {
        throw new Error("auth not enforced");
      },
    });

    await expect(manager.acquireCurrent()).rejects.toThrow("auth not enforced");
    expect(runtime.terminatedPorts).toEqual([4731]);
    expect(await runtime.managedProcesses.list()).toEqual([]);
  });

  test("the built-in auth check accepts only a server that answers 401 without credentials", async () => {
    for (const [status, outcome] of [
      [401, "accepted"],
      [200, "rejected"],
    ] as const) {
      // The event stream connects concurrently (with credentials), so only the
      // health probe's own request is checked.
      const healthProbeAuthorizations: Array<string | undefined> = [];
      const upstream = createServer((request, response) => {
        if (request.url === "/global/health") {
          healthProbeAuthorizations.push(request.headers.authorization);
          response.writeHead(status).end();
          return;
        }
        response.writeHead(200, { "content-type": "text/event-stream" });
        response.flushHeaders();
      });
      await new Promise<void>((resolve) => upstream.listen(0, "127.0.0.1", resolve));
      const address = upstream.address();
      if (!address || typeof address === "string") throw new Error("Missing upstream address");
      const { manager } = createTestManager([address.port], { verifyServerAuth: "real" });

      const result = await manager.acquireCurrent().then(
        async (acquisition) => {
          await acquisition.release();
          return "accepted";
        },
        (error: Error) => {
          expect(error.message).toContain("accepted a request without credentials (HTTP 200)");
          return "rejected";
        },
      );
      expect(result).toBe(outcome);
      expect(healthProbeAuthorizations).toEqual([undefined]);

      await manager.shutdown();
      upstream.closeAllConnections();
      await new Promise<void>((resolve) => upstream.close(() => resolve()));
    }
  });
});

describe("OpenCodeServerManager managed process ledger", () => {
  test("records helper server starts and removes the record on process exit", async () => {
    const { manager, runtime } = createTestManager([4601]);

    await manager.acquireCurrent();

    expect(await runtime.managedProcesses.list()).toEqual([
      {
        id: "managed-process-1",
        owner: { provider: "opencode", kind: "helper-server" },
        pid: 14601,
        command: "opencode",
        args: ["serve", "--port", "4601"],
        metadata: { port: 4601 },
        identity: { commandLine: null, startedAt: null },
        createdAt: "test-created-at",
      },
    ]);

    runtime.processForPort(4601).exitNormally();
    await runtime.settle();

    expect(await runtime.managedProcesses.list()).toEqual([]);
  });

  test("removes helper server records on shutdown", async () => {
    const { manager, runtime } = createTestManager([4602]);

    await manager.acquireCurrent();

    await manager.shutdown();

    expect(runtime.terminatedPorts).toEqual([4602]);
    expect(await runtime.managedProcesses.list()).toEqual([]);
  });

  test("starts helper server from opencode-home", async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "opencode-server-home-"));
    const opencodeHomeDir = path.join(tempDir, "opencode-home");
    try {
      const { manager, runtime } = createTestManager([4603], { opencodeHomeDir });

      const acquisition = await manager.acquireCurrent();

      expect(runtime.spawnCalls).toEqual([
        expect.objectContaining({
          command: "opencode",
          args: ["serve", "--port", "4603"],
          options: expect.objectContaining({ cwd: opencodeHomeDir }),
        }),
      ]);

      await acquisition.release();
      await manager.shutdown();
    } finally {
      rmSync(tempDir, { recursive: true, force: true });
    }
  });
});

describe.runIf(process.platform === "win32")(
  "OpenCodeServerManager Windows OpenCode npm install",
  () => {
    test("starts the helper server from opencode.exe instead of the npm opencode.cmd shim", async () => {
      const detectedOpenCode = await findExecutable("opencode");
      expect(detectedOpenCode, "Windows CI must install opencode-ai before server tests").not.toBe(
        null,
      );
      expect(path.extname(detectedOpenCode!).toLowerCase()).toBe(".cmd");

      const tempDir = mkdtempSync(path.join(os.tmpdir(), "opencode-real-windows-"));
      const opencodeHomeDir = path.join(tempDir, "opencode-home");
      const managedProcesses = new FakeManagedProcesses();
      const manager = new OpenCodeServerManager({
        logger: createTestLogger(),
        managedProcesses,
        resolveHomeDir: () => opencodeHomeDir,
      });
      let acquiredPort: number | null = null;

      try {
        const acquisition = await manager.acquireDedicated({
          OPENCODE_AUTH_CONTENT: "{}",
          OPENCODE_DISABLE_AUTOUPDATE: "1",
          OPENCODE_DISABLE_AUTOCOMPACT: "1",
          OPENCODE_DISABLE_MODELS_FETCH: "1",
          OPENCODE_DISABLE_PROJECT_CONFIG: "1",
          OPENCODE_PURE: "1",
          OPENCODE_TEST_HOME: path.join(tempDir, "test-home"),
        });
        acquiredPort = acquisition.server.port;

        const records = await managedProcesses.list();
        expect(records).toHaveLength(1);
        const record = records[0]!;
        expect(path.extname(record.command).toLowerCase()).toBe(".exe");
        expect(path.normalize(record.command).toLowerCase()).toContain(
          path.normalize("node_modules/opencode-ai/bin/opencode.exe").toLowerCase(),
        );
        expect(record.command.toLowerCase()).not.toBe(detectedOpenCode!.toLowerCase());
        expect(record.args).toEqual(["serve", "--port", String(acquiredPort)]);
      } finally {
        await manager.shutdown().catch(() => undefined);
        if (acquiredPort !== null) {
          await waitForClosedPort(acquiredPort, 5_000);
        }
        rmSync(tempDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
      }
    }, 60_000);
  },
);

function createTestManager(
  ports: number[],
  options: {
    autoAnnounce?: boolean;
    baseEnv?: Record<string, string>;
    opencodeHomeDir?: string;
    logger?: Logger;
    runtimeSettings?: { env?: Record<string, string> };
    /** "real" keeps the manager's own HTTP check instead of the recording fake. */
    verifyServerAuth?: OpenCodeServerAuthVerifier | "real";
    resolveServerEnv?: () => Record<string, string>;
  } = {},
): {
  manager: OpenCodeServerManager;
  runtime: FakeOpenCodeServerRuntime;
} {
  const { opencodeHomeDir } = options;
  const runtime = new FakeOpenCodeServerRuntime(ports, {
    autoAnnounce: options.autoAnnounce ?? true,
  });
  return {
    manager: new OpenCodeServerManager({
      logger: options.logger ?? createTestLogger(),
      baseEnv: options.baseEnv,
      runtimeSettings: options.runtimeSettings,
      resolveServerEnv: options.resolveServerEnv,
      managedProcesses: runtime.managedProcesses,
      portAllocator: runtime.allocatePort,
      resolveCommandPrefix: runtime.resolveCommandPrefix,
      ...(opencodeHomeDir ? { resolveHomeDir: () => opencodeHomeDir } : {}),
      spawnServerProcess: runtime.spawnServerProcess,
      terminateProcess: runtime.terminateProcess,
      ...(options.verifyServerAuth === "real"
        ? {}
        : { verifyServerAuth: options.verifyServerAuth ?? runtime.verifyServerAuth }),
    }),
    runtime,
  };
}

function basicAuthorization(password: string): string {
  return `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`;
}

function createCapturingLogger(): { logger: Logger; records: Array<Record<string, unknown>> } {
  const records: Array<Record<string, unknown>> = [];
  const stream = new Writable({
    write(chunk, _encoding, callback) {
      records.push(JSON.parse(chunk.toString()) as Record<string, unknown>);
      callback();
    },
  });
  return { logger: pino({ level: "info" }, stream), records };
}

class FakeOpenCodeServerRuntime {
  readonly managedProcesses = new FakeManagedProcesses();
  readonly terminatedPorts: number[] = [];
  readonly authCheckedUrls: string[] = [];
  readonly spawnCalls: Array<{
    command: string;
    args: string[];
    options: Parameters<OpenCodeServerProcessSpawner>[2];
  }> = [];
  private readonly ports: number[];
  private readonly autoAnnounce: boolean;
  private readonly processesByChild = new Map<ChildProcess, FakeOpenCodeProcess>();
  private readonly processesByPort = new Map<number, FakeOpenCodeProcess>();

  constructor(ports: number[], options: { autoAnnounce: boolean }) {
    this.ports = [...ports];
    this.autoAnnounce = options.autoAnnounce;
  }

  get launchedPorts(): number[] {
    return Array.from(this.processesByPort.keys());
  }

  readonly allocatePort: OpenCodePortAllocator = async () => {
    const port = this.ports.shift();
    if (!port) {
      throw new Error("No fake OpenCode port available");
    }
    return port;
  };

  readonly verifyServerAuth: OpenCodeServerAuthVerifier = async (url) => {
    this.authCheckedUrls.push(url);
  };

  readonly resolveCommandPrefix: OpenCodeCommandPrefixResolver = async () => ({
    command: "opencode",
    args: [],
  });

  readonly spawnServerProcess: OpenCodeServerProcessSpawner = (command, args, options) => {
    this.spawnCalls.push({ command, args, options });
    const port = Number(args.at(-1));
    const process = new FakeOpenCodeProcess({ port, pid: 10_000 + port });
    this.processesByChild.set(process.child, process);
    this.processesByPort.set(port, process);
    if (this.autoAnnounce) {
      queueMicrotask(() => process.announceListening());
    }
    return process.child;
  };

  readonly terminateProcess: ProcessTerminator = async (target: TreeKillTarget) => {
    const process = this.processForChild(target as ChildProcess);
    this.terminatedPorts.push(process.port);
    process.exitBySignal("SIGTERM");
    return "terminated";
  };

  processForPort(port: number): FakeOpenCodeProcess {
    const process = this.processesByPort.get(port);
    if (!process) {
      throw new Error(`No fake OpenCode process for port ${port}`);
    }
    return process;
  }

  async settle(): Promise<void> {
    await Promise.resolve();
    await Promise.resolve();
  }

  private processForChild(child: ChildProcess): FakeOpenCodeProcess {
    const process = this.processesByChild.get(child);
    if (!process) {
      throw new Error("Unknown fake OpenCode process");
    }
    return process;
  }
}

class FakeOpenCodeProcess extends EventEmitter {
  readonly stdout = new EventEmitter();
  readonly stderr = new EventEmitter();
  readonly child: ChildProcess;
  readonly port: number;
  readonly pid: number;
  killed = false;
  exitCode: number | null = null;
  signalCode: NodeJS.Signals | null = null;

  constructor(options: { port: number; pid: number }) {
    super();
    this.port = options.port;
    this.pid = options.pid;
    this.child = this as unknown as ChildProcess;
  }

  announceListening(): void {
    this.stdout.emit("data", Buffer.from("listening on"));
  }

  exitNormally(): void {
    this.exitCode = 0;
    this.emit("exit", 0, null);
  }

  exitBySignal(signal: NodeJS.Signals): void {
    this.killed = true;
    this.signalCode = signal;
    this.emit("exit", null, signal);
  }

  markKillSignalSent(): void {
    this.killed = true;
  }

  kill(signal?: NodeJS.Signals): boolean {
    this.exitBySignal(signal ?? "SIGTERM");
    return true;
  }
}

class FakeManagedProcesses implements ManagedProcessRegistry {
  private records: ManagedProcessRecord[] = [];

  async record(input: ManagedProcessRecordInput): Promise<ManagedProcessRecord> {
    const record: ManagedProcessRecord = {
      id: `managed-process-${this.records.length + 1}`,
      ...input,
      metadata: input.metadata ?? {},
      identity: { commandLine: null, startedAt: null },
      createdAt: "test-created-at",
    };
    this.records.push(record);
    return record;
  }

  async remove(id: string): Promise<void> {
    this.records = this.records.filter((record) => record.id !== id);
  }

  async list(): Promise<ManagedProcessRecord[]> {
    return this.records;
  }

  async reapStale(): Promise<ManagedProcessReapResult> {
    return {
      checked: 0,
      dead: 0,
      mismatched: 0,
      removed: 0,
      terminated: 0,
      errors: [],
    };
  }
}

async function waitForClosedPort(port: number, timeoutMs: number): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!(await canConnectToPort(port))) {
      return;
    }
    await sleep(100);
  }
  throw new Error(`OpenCode helper server still accepts connections on port ${port}`);
}

function canConnectToPort(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const socket = net.createConnection({ host: "127.0.0.1", port });
    let settled = false;
    const settle = (connected: boolean) => {
      if (settled) {
        return;
      }
      settled = true;
      socket.destroy();
      resolve(connected);
    };

    socket.once("connect", () => settle(true));
    socket.once("error", () => settle(false));
    socket.setTimeout(500, () => settle(false));
  });
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}
