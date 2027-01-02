// node --test deploy/sandbox-gateway/test.mjs: the gateway and setup.mjs, with Cloudflare and Docker
// played here.
import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { after } from "node:test";
import { cloudflare, dns, gateway } from "./gateway.mjs";

const ID = "0123456789ab";
const TUNNEL = "11111111-2222-3333-4444-555555555555";
const TARGET = `${TUNNEL}.cfargotunnel.com`;
const HOST = "sandbox.example.com";
const PAGE = `${ID}-${HOST}`;
const listen = (server) =>
  new Promise((r) => server.listen(0, "127.0.0.1", () => r(server.address().port)));

// ----- Cloudflare -----

const zone = { id: "z1", name: "example.com", account: { id: "a1" } };
let state;
const calls = [];
const api = http.createServer(async (req, res) => {
  let text = "";
  for await (const part of req) text += part;
  const url = new URL(req.url, "http://x");
  const at = url.pathname;
  const say = (result, status = 200) =>
    res.writeHead(status, { "content-type": "application/json" }).end(
      JSON.stringify({
        success: status < 400,
        result,
        errors: [{ message: "no" }],
      }),
    );
  if (req.headers.authorization !== "Bearer TOKEN") return say(null, 403);
  if (req.method !== "GET") calls.push(`${req.method} ${at}`);
  if (at === "/zones") return say(url.searchParams.get("name") === zone.name ? [zone] : []);
  if (at === "/zones/z1/dns_records" && req.method === "GET") {
    const has = (k) => (r) => !url.searchParams.has(k) || r[k] === url.searchParams.get(k);
    return say(state.records.filter(has("name")).filter(has("content")).filter(has("type")));
  }
  if (at === "/zones/z1/dns_records") {
    state.records.push({ id: `r${state.next++}`, ...JSON.parse(text) });
    return say({});
  }
  if (req.method === "PATCH") {
    const record = state.records.find((r) => at.endsWith(`/${r.id}`));
    Object.assign(record, JSON.parse(text));
    return say({});
  }
  if (req.method === "DELETE") {
    const id = at.split("/").at(-1);
    state.records = state.records.filter((r) => r.id !== id);
    if (at.includes("cfd_tunnel")) state.tunnels = state.tunnels.filter((t) => t !== id);
    return say({});
  }
  if (at === "/accounts/a1/cfd_tunnel") {
    state.made = JSON.parse(text);
    state.tunnels.push(TUNNEL);
    return say({ id: TUNNEL });
  }
  return say(null, 404);
});
const fresh = (records = []) => {
  state = { records, tunnels: [], next: 0 };
  calls.length = 0;
};
fresh();
const apiUrl = `http://127.0.0.1:${await listen(api)}`;

// ----- the gateway -----

const records = dns(cloudflare({ api: apiUrl, token: "TOKEN" }), {
  zone: "z1",
  tunnel: TUNNEL,
});
const { front, admin, begin } = gateway({ host: HOST, key: "KEY" }, records);
const [frontPort, adminPort] = [await listen(front), await listen(admin)];

const seen = [];
const sandbox = http.createServer((req, res) => {
  seen.push(req);
  if (req.url === "/hang") return req.socket.destroy();
  res.writeHead(201, {
    "set-cookie": ["a=1", "b=2"],
    "content-type": "text/plain",
  });
  req.pipe(res);
});
sandbox.on("upgrade", (req, socket) => {
  seen.push(req);
  socket.write("HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\r\n");
  socket.pipe(socket);
});
const sandboxPort = await listen(sandbox);
const root = mkdtempSync(path.join(tmpdir(), "sandbox-gateway-"));
after(() => {
  for (const s of [api, front, admin, sandbox]) s.close().closeAllConnections();
  rmSync(root, { recursive: true, force: true });
});

const ask = (host, url, { method = "GET", headers = {}, body } = {}) =>
  new Promise((done, failed) => {
    const options = { host: "127.0.0.1", port: frontPort, path: url, method };
    const req = http.request({ ...options, headers: { host, ...headers } }, async (res) => {
      let text = "";
      for await (const part of res) text += part;
      done({ status: res.statusCode, headers: res.headers, text });
    });
    req.on("error", failed);
    req.end(body);
  });
const tell = async (method, where, body, key = "KEY") => {
  const reply = await fetch(`http://127.0.0.1:${adminPort}${where}`, {
    method,
    headers: { authorization: `Bearer ${key}` },
    ...(body ? { body: JSON.stringify(body) } : {}),
  });
  return { status: reply.status, ...(await reply.json()) };
};
const html = { headers: { accept: "text/html" } };

test("a link leads to the sandbox's own host name, and that to the sandbox", async () => {
  const told = await tell("PUT", `/sandboxes/${ID}`, { port: sandboxPort });
  assert.deepEqual(told, {
    status: 200,
    link: `https://${HOST}/connect/${ID}`,
    page: `https://${PAGE}`,
  });
  assert.deepEqual(
    state.records.map((r) => [r.type, r.name, r.content, r.proxied]),
    [["CNAME", PAGE, TARGET, true]],
  );
  await tell("PUT", `/sandboxes/${ID}`, { port: sandboxPort });
  assert.equal(state.records.length, 1);

  const moved = await ask(HOST, `/connect/${ID}`);
  assert.deepEqual([moved.status, moved.headers.location], [302, `https://${PAGE}/`]);
  const headers = {
    origin: `https://${PAGE}`,
    cookie: "x=y",
    "x-forwarded-proto": "https",
  };
  const reply = await ask(PAGE, "/a?b=c", {
    method: "POST",
    headers,
    body: "hello",
  });
  assert.deepEqual([reply.status, reply.text], [201, "hello"]);
  assert.deepEqual(reply.headers["set-cookie"], ["a=1", "b=2"]);
  const got = seen.at(-1);
  assert.deepEqual([got.url, got.headers.host, got.headers.cookie], ["/a?b=c", PAGE, "x=y"]);
  assert.equal(got.headers.origin, headers.origin);
});

test("WebSockets pass both ways", async () => {
  const say = (host) =>
    new Promise((done) => {
      const socket = connect(frontPort, "127.0.0.1");
      let text = "";
      socket.on("data", (d) => {
        text += d;
        if (text.endsWith("\r\n\r\n") && text.includes(" 101 ")) socket.write("ping");
        if (text.endsWith("ping")) socket.end();
      });
      socket.on("close", () => done(text));
      socket.write(
        `GET /ws HTTP/1.1\r\nhost: ${host}\r\nupgrade: websocket\r\nconnection: Upgrade\r\n\r\n`,
      );
    });
  assert.match(await say(PAGE), /101 Switching Protocols[^]*ping$/);
  assert.match(await say(`aaaaaaaaaaaa-${HOST}`), /^HTTP\/1\.1 503/);
});

test("only the key can say where a sandbox is, and the tunnel cannot", async () => {
  assert.equal((await tell("PUT", `/sandboxes/${ID}`, { port: 5000 }, "wrong")).status, 401);
  assert.equal((await tell("PUT", "/sandboxes/nope", { port: 5000 })).status, 404);
  for (const port of [22, 70_000, "5000", null])
    assert.equal((await tell("PUT", `/sandboxes/${ID}`, { port })).status, 400);
  const headers = { authorization: "Bearer KEY" };
  const outside = await ask(HOST, `/sandboxes/${ID}`, {
    method: "DELETE",
    headers,
  });
  assert.equal(outside.status, 404);
  assert.equal((await ask(PAGE, "/")).status, 201);
});

test("stopped, broken and unknown ones look the same", async () => {
  const unknown = await ask(`aaaaaaaaaaaa-${HOST}`, "/", html);
  assert.equal(unknown.status, 503);
  assert.match(unknown.text, /http-equiv="refresh"/);
  assert.equal((await ask(PAGE, "/hang", html)).text, unknown.text);
  await tell("DELETE", `/sandboxes/${ID}`);
  assert.equal((await ask(PAGE, "/", html)).text, unknown.text);
  assert.match((await ask(PAGE, "/api/health")).headers["content-type"], /json/);
  // Stopped, its name stays; removed, it goes.
  assert.equal(state.records.length, 1);
  await tell("DELETE", `/sandboxes/${ID}/record`);
  assert.equal(state.records.length, 0);
});

test("a sandbox nobody repeats is forgotten", async (t) => {
  t.mock.timers.enable({ apis: ["Date"], now: Date.now() });
  await tell("PUT", `/sandboxes/${ID}`, { port: sandboxPort });
  t.mock.timers.tick(80_000);
  assert.equal((await ask(PAGE, "/")).status, 201);
  t.mock.timers.tick(20_000);
  assert.equal((await ask(PAGE, "/")).status, 503);
  await tell("DELETE", `/sandboxes/${ID}/record`);
});

test("names are made ahead of need, and not again after a restart", async () => {
  fresh();
  await begin();
  const spare = () => state.records.filter((r) => r.comment.endsWith("spare")).map((r) => r.name);
  const before = spare();
  assert.equal(before.length, 2);
  const again = gateway({ host: HOST, key: "KEY" }, records);
  await again.begin();
  assert.deepEqual(spare(), before);

  const { id } = await tell("POST", "/sandboxes");
  assert.equal(`${id}-${HOST}`, before[0]);
  for (let i = 0; i < 100 && spare().length < 2; i++) await new Promise((r) => setTimeout(r, 10));
  assert.ok(spare().length === 2 && !spare().includes(before[0]));
  calls.length = 0;
  await tell("PUT", `/sandboxes/${id}`, { port: sandboxPort });
  assert.deepEqual(calls, []);
  await tell("DELETE", `/sandboxes/${id}/record`);
  assert.deepEqual(
    state.records.map((r) => r.name),
    spare(),
  );
});

test("a DNS record of someone else is left alone", async () => {
  fresh([{ id: "x", type: "A", name: PAGE, content: "192.0.2.1" }]);
  const told = await tell("PUT", `/sandboxes/${ID}`, { port: sandboxPort });
  assert.equal(told.status, 502);
  assert.match(told.error, /not ours/);
  await tell("DELETE", `/sandboxes/${ID}/record`);
  assert.deepEqual(calls, []);
});

// ----- setup.mjs -----

const bin = path.join(root, "bin");
const ran = path.join(root, "docker.log");
mkdirSync(bin);
writeFileSync(path.join(bin, "docker"), `#!/bin/sh\necho "$@" >> ${ran}\n`);
chmodSync(path.join(bin, "docker"), 0o755);
process.env.PATH = `${bin}:${process.env.PATH}`;
process.env.FROGG_CLOUDFLARE_API = apiUrl;
process.env.CLOUDFLARE_API_TOKEN = "TOKEN";
const { main } = await import("./setup.mjs");
const real = globalThis.fetch;

/** Runs the script; the public address is answered here. Returns what it printed. */
async function setup(...args) {
  const said = [];
  const { log } = console;
  console.log = (line) => said.push(line);
  globalThis.fetch = (url, init) =>
    String(url) === `https://${HOST}/`
      ? Promise.resolve(new Response("Frogg sandboxes"))
      : real(url, init);
  try {
    await main(["--yes", ...args]);
  } finally {
    console.log = log;
    globalThis.fetch = real;
  }
  return said.join("\n");
}

test("sets up the tunnel, the name and the gateway, and takes all of it back", async () => {
  const wildcard = {
    id: "w",
    type: "CNAME",
    name: "*.example.com",
    content: "other",
  };
  fresh([wildcard]);
  const home = path.join(root, "home");
  mkdirSync(home);
  await setup("--host", HOST, "--home", home, "--dry-run");
  assert.deepEqual([calls.length, existsSync(path.join(home, "guests"))], [0, false]);

  const said = await setup("--host", HOST, "--home", home);
  assert.deepEqual(
    state.records.map((r) => [r.name, r.content]),
    [
      ["*.example.com", "other"],
      [HOST, TARGET],
    ],
  );
  const file = (name) => path.join(home, "guests", name);
  const json = (name) => JSON.parse(readFileSync(file(name), "utf8"));
  const [settings, told] = [json("gateway/settings.json"), json("connect.json")];
  assert.deepEqual(told, {
    url: `http://127.0.0.1:${settings.adminPort}`,
    host: HOST,
    key: settings.key,
  });
  assert.equal(json("gateway/credentials.json").TunnelSecret, state.made.tunnel_secret);
  for (const name of ["connect.json", "gateway/settings.json", "gateway/credentials.json"])
    assert.equal(statSync(file(name)).mode & 0o777, 0o600, name);
  assert.equal(json("gateway/tunnel.json").metrics, "127.0.0.1:0");
  const started = readFileSync(ran, "utf8");
  for (const secret of ["TOKEN", settings.key, state.made.tunnel_secret])
    assert.ok(!said.includes(secret) && !started.includes(secret));

  // Again: the same tunnel, name and key.
  calls.length = 0;
  await setup("--host", HOST, "--home", home);
  assert.deepEqual(calls, []);
  assert.deepEqual(json("connect.json"), told);
  await assert.rejects(setup("--host", "box.example.com", "--home", home), /has its links at/);

  state.records.push({ id: "s", type: "CNAME", name: PAGE, content: TARGET });
  await setup("--remove", "--home", home);
  assert.deepEqual([state.records, state.tunnels], [[wildcard], []]);
  assert.ok(!existsSync(file("connect.json")) && !existsSync(file("gateway")));
});

test("stops before it changes anything that is not its own", async () => {
  fresh([{ id: "x", type: "A", name: HOST, content: "192.0.2.1" }]);
  const on = (host) => setup("--host", host, "--home", root);
  await assert.rejects(on(HOST), /has a DNS record already/);
  await assert.rejects(on("a.b.example.com"), /directly under example\.com/);
  await assert.rejects(on("sandbox.other.org"), /sees no domain/);
  assert.deepEqual(calls, []);
});
