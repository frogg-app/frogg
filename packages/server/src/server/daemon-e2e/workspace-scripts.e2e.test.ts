import { afterEach, beforeEach, expect, test } from "vitest";
import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";

import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";
import { createMessageCollector, type MessageCollector } from "../test-utils/message-collector.js";
import { isPlatform } from "../../test-utils/platform.js";

// Workspace scripts over the wire: list, start a service and reach it through the daemon's
// service proxy by Host, run a plain script to completion, stop the service. Runs against
// Node, and against the Rust front with native workspaces (parity mode rust:workspaces).

let ctx: DaemonTestContext;
let collector: MessageCollector;
let repo: string;

const SERVICE = [
  "node -e \"require('http').createServer((q,s)=>s.end('svc:'+q.headers['x-forwarded-host']))",
  '.listen(Number(process.env.FROGG_PORT), process.env.HOST)"',
].join("");

beforeEach(async () => {
  repo = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-scripts-")));
  const git = (...args: string[]) => execFileSync("git", args, { cwd: repo, stdio: "ignore" });
  git("init", "-q", "-b", "main");
  git("config", "user.email", "t@t");
  git("config", "user.name", "t");
  writeFileSync(
    path.join(repo, "frogg.json"),
    JSON.stringify({
      scripts: {
        web: { type: "service", command: SERVICE },
        hello: { command: "echo hello-from-script" },
      },
    }),
  );
  git("add", ".");
  git("commit", "-qm", "init");
  ctx = await createDaemonTestContext();
  collector = createMessageCollector(ctx.client);
});

afterEach(async () => {
  collector.unsubscribe();
  await ctx.cleanup();
  rmSync(repo, { recursive: true, force: true });
});

function getViaHost(port: number, host: string): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const request = http.request(
      { host: "127.0.0.1", port, path: "/", headers: { host } },
      (response) => {
        let body = "";
        response.setEncoding("utf8");
        response.on("data", (chunk: string) => (body += chunk));
        response.on("end", () => resolve({ status: response.statusCode ?? 0, body }));
      },
    );
    request.on("error", reject);
    request.end();
  });
}

async function waitFor<T>(label: string, probe: () => Promise<T | null>, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await probe().catch(() => null);
    if (value !== null) return value;
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

test.skipIf(isPlatform("win32"))(
  "lists, starts, proxies and stops workspace scripts",
  async () => {
    const opened = await ctx.client.openProject(repo);
    const workspaceId = opened.workspace?.id;
    expect(workspaceId, opened.error ?? "no workspace").toBeTruthy();
    if (!workspaceId) return;

    const listed = await ctx.client.listWorkspaceScripts(workspaceId);
    expect(listed.error).toBeNull();
    expect(listed.scripts.map((s) => [s.scriptName, s.type, s.lifecycle])).toEqual([
      ["hello", "script", "stopped"],
      ["web", "service", "stopped"],
    ]);

    const started = await ctx.client.startWorkspaceScriptWithStatus(workspaceId, "web");
    expect(started.error).toBeNull();
    expect(started.script?.lifecycle).toBe("running");
    expect(started.script?.terminalId).toBeTruthy();
    expect(typeof started.script?.port).toBe("number");
    const hostname = started.script!.hostname;
    expect(hostname.endsWith(".localhost")).toBe(true);

    const authority = `${hostname}:${ctx.daemon.port}`;
    const proxied = await waitFor("the service through the proxy", async () => {
      const response = await getViaHost(ctx.daemon.port, authority);
      return response.status === 200 ? response : null;
    });
    expect(proxied.body).toBe(`svc:${authority}`);

    const again = await ctx.client.startWorkspaceScriptWithStatus(workspaceId, "web");
    expect(again.error).toBe("Script 'web' is already running");

    const hello = await ctx.client.startWorkspaceScript(workspaceId, "hello");
    expect(hello.error).toBeNull();
    expect(hello.terminalId).toBeTruthy();
    // Whether a finished plain script reads as stopped depends on the shell's integration,
    // so only its terminal is checked here.
    const { scripts: afterHello } = await ctx.client.listWorkspaceScripts(workspaceId);
    expect(afterHello.find((s) => s.scriptName === "hello")?.terminalId).toBe(hello.terminalId);

    expect(
      collector.messages.some(
        (m) => m.type === "script_status_update" && m.payload.workspaceId === workspaceId,
      ),
    ).toBe(true);

    const stopped = await ctx.client.stopWorkspaceScript(workspaceId, "web");
    expect(stopped.error).toBeNull();
    expect(stopped.script?.lifecycle).toBe("stopped");
    expect((await getViaHost(ctx.daemon.port, authority)).status).toBe(404);

    const notRunning = await ctx.client.stopWorkspaceScript(workspaceId, "web");
    expect(notRunning.error).toBe("Script 'web' is not running");
    const missing = await ctx.client.startWorkspaceScriptWithStatus(workspaceId, "nope");
    expect(missing.error).toBe("Script 'nope' is not configured in frogg.json");
  },
  60_000,
);
