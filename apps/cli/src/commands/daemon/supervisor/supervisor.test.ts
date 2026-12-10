import { createHash, randomBytes, scryptSync } from "node:crypto";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { createSessions, resolveCredential, verifyPassword } from "./auth.js";
import {
  channelOf,
  cpuPercent,
  createCollector,
  parseDu,
  parseJournal,
  parseProcessTree,
  parseSystemctlShow,
  readDevices,
  type CollectDeps,
  type Snapshot,
} from "./collect.js";
import { defaultSupervisorListen, parseSupervisorArgs } from "./main.js";
import { createSupervisorServer, type SupervisorAction } from "./server.js";

function scryptHash(password: string): string {
  const salt = randomBytes(16);
  const hash = scryptSync(password, salt, 32, { N: 1024, r: 8, p: 1 });
  return `scrypt$1024$8$1$${salt.toString("base64url")}$${hash.toString("base64url")}`;
}

let home: string;
beforeEach(() => {
  home = mkdtempSync(path.join(os.tmpdir(), "frogg-supervisor-"));
});
afterEach(() => rmSync(home, { recursive: true, force: true }));

function writeSecrets(): void {
  writeFileSync(
    path.join(home, "config.json"),
    JSON.stringify({ version: 1, daemon: { auth: { password: scryptHash("hunter22") } } }),
  );
  const sha = (s: string) => createHash("sha256").update(s).digest("hex");
  writeFileSync(
    path.join(home, "principals.json"),
    JSON.stringify({
      version: 2,
      principals: [
        {
          id: "p1",
          label: "Phone",
          createdAt: "2026-12-01T00:00:00Z",
          permissions: [],
          credentials: [
            {
              id: "c1",
              sha256: sha("viewer-key"),
              createdAt: "x",
              name: "Pixel",
              role: "viewer",
              lastSeenAt: new Date(Date.now() - 30_000).toISOString(),
            },
            {
              id: "c2",
              sha256: sha("owner-key"),
              createdAt: "x",
              name: "Laptop",
              lastSeenAt: "2026-11-01T00:00:00Z",
            },
          ],
        },
      ],
    }),
  );
  writeFileSync(path.join(home, "local-token"), "local-secret\n");
}

describe("parsers", () => {
  it("reads systemctl show and journal lifecycle events", () => {
    expect(parseSystemctlShow("ActiveState=active\nNRestarts=3\n")).toEqual({
      ActiveState: "active",
      NRestarts: "3",
    });
    const line = (msg: string, pid = "1") =>
      JSON.stringify({ MESSAGE: msg, __REALTIME_TIMESTAMP: "1765000000000000", _PID: pid });
    const { history, tail } = parseJournal(
      [
        line("frogg.service: Watchdog timeout (limit 30s)!"),
        line("frogg.service: Main process exited, code=killed, status=6/ABRT"),
        line("frogg.service: Scheduled restart job, restart counter is at 2."),
        line("Started frogg.service - Frogg daemon."),
        line("listening on 127.0.0.1:6767", "4242"),
      ].join("\n"),
    );
    expect(history.map((e) => e.kind)).toEqual(["watchdog", "crashed", "restart", "started"]);
    expect(tail).toHaveLength(5);
  });

  it("keeps only the daemon's process tree and tags agents", () => {
    const ps = [
      "  10     1  1.0  2000 01:00 /usr/bin/frogg-daemond",
      "  11    10 20.0 90000 00:30 node /x/claude --print",
      "  12    11  0.5  1000 00:10 bash -c npm test",
      "  99     1  9.0  5000 05:00 firefox",
    ].join("\n");
    const rows = parseProcessTree(ps, 10);
    expect(rows.map((r) => [r.pid, r.role])).toEqual([
      [11, "agent"],
      [10, "daemon"],
      [12, "child"],
    ]);
    expect(parseProcessTree(ps, null)).toEqual([]);
  });

  it("computes cpu, du rows and channels", () => {
    expect(cpuPercent("cpu 100 0 100 800 0", "cpu 150 0 150 900 0")).toBe(50);
    expect(parseDu("10\t/w/a\n30\t/w/b\n")).toEqual([
      { name: "b", bytes: 30 * 1024 },
      { name: "a", bytes: 10 * 1024 },
    ]);
    expect(channelOf("1.6.14-next.42")).toBe("next");
    expect(channelOf("1.6.14-beta.3")).toBe("beta");
    expect(channelOf("1.6.14")).toBe("stable");
  });

  it("lists devices, owner when no role is recorded", () => {
    writeSecrets();
    const devices = readDevices(home, Date.now());
    expect(devices.map((d) => [d.name, d.role, d.online])).toEqual([
      ["Pixel", "viewer", true],
      ["Laptop", "owner", false],
    ]);
  });

  it("derives the supervisor port from the daemon listen target", () => {
    expect(defaultSupervisorListen("127.0.0.1:6767")).toBe("127.0.0.1:6768");
    expect(defaultSupervisorListen("0.0.0.0:9000")).toBe("0.0.0.0:9001");
    expect(defaultSupervisorListen("unix:///tmp/frogg.sock")).toBeNull();
    expect(defaultSupervisorListen("6767")).toBe("127.0.0.1:6768");
    expect(parseSupervisorArgs(["--listen=0.0.0.0:1", "--home", "/h", "--allow-actions"])).toEqual({
      listen: "0.0.0.0:1",
      home: "/h",
      allowActions: true,
    });
  });
});

describe("collector", () => {
  it("reports a down daemon without failing", async () => {
    const deps: CollectDeps = {
      exec: async (program) => {
        if (program === "systemctl") {
          return "ActiveState=failed\nSubState=failed\nMainPID=0\nNRestarts=4\nLoadState=loaded\n";
        }
        return program === "du" ? `100\t${home}\n` : "";
      },
      fetchJson: async () => null,
      now: () => Date.parse("2026-12-10T12:00:00Z"),
      readProcStat: () => "cpu 1 0 1 8 0",
      platform: "linux",
    };
    const snap = await createCollector(
      {
        froggHome: home,
        unit: "frogg",
        daemonBase: "http://127.0.0.1:1",
        cliVersion: "1.0.0-next.1",
      },
      deps,
    )();
    expect(snap.daemon.up).toBe(false);
    expect(snap.daemon.restartCount).toBe(4);
    expect(snap.daemon.uptimeSeconds).toBeNull();
    expect(snap.clients.daemonUp).toBe(false);
    expect(snap.version.channel).toBe("next");
    expect(snap.storage.froggHomeBytes).toBe(100 * 1024);
  });
});

describe("auth", () => {
  it("accepts the password, device keys and the local token from loopback only", () => {
    writeSecrets();
    const src = { froggHome: home };
    expect(resolveCredential(src, "hunter22", false)).toBe("owner");
    expect(resolveCredential(src, "viewer-key", false)).toBe("viewer");
    expect(resolveCredential(src, "owner-key", false)).toBe("owner");
    expect(resolveCredential(src, "local-secret", true)).toBe("owner");
    expect(resolveCredential(src, "local-secret", false)).toBeNull();
    expect(resolveCredential(src, "wrong", true)).toBeNull();
    expect(verifyPassword("x", "garbage")).toBe(false);
  });

  it("rejects tampered and expired sessions", () => {
    let now = 1000;
    const sessions = createSessions(() => now);
    const cookie = sessions.issue("viewer");
    expect(sessions.verify(cookie)).toBe("viewer");
    const [body, mac] = cookie.split(".");
    const forged = Buffer.from(JSON.stringify({ role: "owner", exp: 1e15 })).toString("base64url");
    expect(sessions.verify(`${forged}.${mac}`)).toBeNull();
    expect(sessions.verify(`${body}.x`)).toBeNull();
    now += 13 * 60 * 60 * 1000;
    expect(sessions.verify(cookie)).toBeNull();
  });
});

describe("server", () => {
  const actions: SupervisorAction[] = [];
  async function start(allowActions: boolean) {
    writeSecrets();
    const server = createSupervisorServer({
      froggHome: home,
      brandName: "Frogg",
      cliName: "frogg",
      allowActions,
      collect: async () => ({ generatedAt: "now" }) as unknown as Snapshot,
      runAction: async (a) => {
        actions.push(a);
        return null;
      },
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    return { server, base };
  }
  async function login(base: string, secret: string) {
    const res = await fetch(`${base}/login`, {
      method: "POST",
      body: new URLSearchParams({ secret }),
      redirect: "manual",
    });
    return res.headers.get("set-cookie")?.split(";")[0] ?? null;
  }

  it("gates the page and API behind a login", async () => {
    const { server, base } = await start(false);
    try {
      expect((await fetch(`${base}/`, { redirect: "manual" })).status).toBe(303);
      expect((await fetch(`${base}/api/snapshot`)).status).toBe(401);
      expect(await login(base, "nope")).toBeNull();
      const cookie = await login(base, "viewer-key");
      expect(cookie).toMatch(/^frogg_supervisor=/);
      const snap = await fetch(`${base}/api/snapshot`, { headers: { cookie: cookie! } });
      expect(await snap.json()).toMatchObject({ role: "viewer", actions: false });
      const page = await fetch(`${base}/`, { headers: { cookie: cookie! } });
      expect(page.headers.get("content-security-policy")).toContain("frame-ancestors 'none'");
      expect(await page.text()).toContain('id="daemon"');
    } finally {
      server.close();
    }
  });

  it("keeps actions off by default, owner-only and same-origin when on", async () => {
    actions.length = 0;
    const off = await start(false);
    try {
      const owner = await login(off.base, "hunter22");
      const res = await fetch(`${off.base}/api/action/restart`, {
        method: "POST",
        headers: { cookie: owner!, "x-frogg-supervisor": "1" },
      });
      expect(res.status).toBe(403);
    } finally {
      off.server.close();
    }
    const on = await start(true);
    try {
      const viewer = await login(on.base, "viewer-key");
      const owner = await login(on.base, "hunter22");
      const post = (cookie: string, headers: Record<string, string> = {}) =>
        fetch(`${on.base}/api/action/stop`, {
          method: "POST",
          headers: { cookie, "x-frogg-supervisor": "1", ...headers },
        });
      expect((await post(viewer!)).status).toBe(403);
      expect((await post(owner!, { origin: "https://evil.example" })).status).toBe(403);
      expect(
        (await fetch(`${on.base}/api/action/stop`, { method: "POST", headers: { cookie: owner! } }))
          .status,
      ).toBe(403);
      expect((await post(owner!)).status).toBe(200);
      expect(actions).toEqual(["stop"]);
    } finally {
      on.server.close();
    }
  });

  it("says how to set a password when there is nothing to sign in with", async () => {
    mkdirSync(home, { recursive: true });
    const server = createSupervisorServer({
      froggHome: home,
      brandName: "Frogg",
      cliName: "frogg",
      allowActions: false,
      collect: async () => ({}) as Snapshot,
      runAction: async () => null,
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    try {
      const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
      expect(await (await fetch(`${base}/login`)).text()).toContain("daemon set-password");
    } finally {
      server.close();
    }
  });
});
