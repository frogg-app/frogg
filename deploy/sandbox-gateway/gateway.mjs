// The sandbox gateway: a small service on the computer that runs Frogg's sandboxes. Everything for
//
//   https://sandbox.example.com/connect/<id>   the link to share; sends the browser to
//   https://<id>-sandbox.example.com/          that sandbox's page
//
// comes in through one Cloudflare tunnel, and this passes it on to the right sandbox. Frogg says
// on a second port, which only this computer reaches, where each sandbox is. This
// also makes the sandboxes' DNS records, two ahead of need, and deletes a removed sandbox's.
//
// Each sandbox has a host name of its own on purpose. Whoever is in a sandbox can change its page,
// and on a shared host name that page could read the sign-in of every other sandbox.
//
// setup.mjs installs it. Node 20 or newer, nothing else.
import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { readFileSync } from "node:fs";
import http from "node:http";
import { connect } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ID = /^[0-9a-f]{12}$/;
/** Frogg repeats where a sandbox is twice a minute. Later the port can be another program's. */
const KEEP_MS = 90_000;
/** Cloudflare takes some two minutes to use a new name everywhere. Names made ahead are ready at once. */
const SPARES = 2;
const NOTE = "Frogg sandboxes";
const SPARE = "Frogg sandboxes, spare";

export function cloudflare({ api = "https://api.cloudflare.com/client/v4", token }) {
  return async (method, where, body) => {
    const reply = await fetch(api + where, {
      method,
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      ...(body ? { body: JSON.stringify(body) } : {}),
      signal: AbortSignal.timeout(20_000),
    });
    const answer = await reply.json().catch(() => ({}));
    if (reply.ok && answer.success !== false) return answer.result;
    const why = (answer.errors ?? []).map((e) => e.message).join("; ") || `HTTP ${reply.status}`;
    const error = new Error(`Cloudflare refused ${method} ${where.split("?")[0]}: ${why}`);
    error.status = reply.status;
    throw error;
  };
}

/** The DNS records that lead to this tunnel. One that leads elsewhere is never changed. */
export function dns(call, { zone, tunnel }) {
  const target = `${tunnel}.cfargotunnel.com`;
  const find = (name) => call("GET", `/zones/${zone}/dns_records?name=${name}`);
  const ours = (r) => r.type === "CNAME" && r.content === target;
  return {
    async add(name, spare = false) {
      const there = await find(name);
      if (there.some(ours)) return;
      if (there.length) throw new Error(`${name} has a DNS record already, which is not ours`);
      const record = { type: "CNAME", name, content: target, proxied: true };
      await call("POST", `/zones/${zone}/dns_records`, {
        ...record,
        comment: spare ? SPARE : NOTE,
      });
    },
    async remove(name) {
      for (const record of (await find(name)).filter(ours))
        await call("DELETE", `/zones/${zone}/dns_records/${record.id}`);
    },
    /** From now on it is a sandbox's. */
    async use(name) {
      for (const record of (await find(name)).filter(ours))
        await call("PATCH", `/zones/${zone}/dns_records/${record.id}`, { comment: NOTE });
    },
    async all() {
      const found = await call(
        "GET",
        `/zones/${zone}/dns_records?type=CNAME&content=${target}&per_page=100`,
      );
      return found.filter(ours).map((r) => ({ name: r.name, spare: r.comment === SPARE }));
    },
  };
}

function page(status, title, text, more = "") {
  const body = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex">${more}
<title>${title}</title><style>
:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;
font:16px/1.5 system-ui,sans-serif;background:light-dark(#fff,#181b1a);color:light-dark(#18181b,#fafafa)}
main{max-width:26rem;padding:2rem}h1{font-size:1.25rem;margin:0 0 .5rem}p{margin:0;opacity:.75}
</style><main><h1>${title}</h1><p>${text}</p></main></html>`;
  const headers = {
    "content-type": "text/html; charset=utf-8",
    "cache-control": "no-store",
    "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'",
  };
  return { status, headers, body };
}

const send = (res, { status, headers, body }) => res.writeHead(status, headers).end(body);
const json = (res, status, body) =>
  send(res, {
    status,
    headers: {
      "content-type": "application/json",
      "cache-control": "no-store",
    },
    body: JSON.stringify(body),
  });

/** The same for one that is stopped and one that never was: a guess learns nothing. */
function away(req, res) {
  if (res.headersSent) return res.destroy();
  if (!(req.headers.accept ?? "").includes("text/html"))
    return json(res, 503, { error: "This sandbox is not running" });
  const text =
    "Its computer may be off, or its owner stopped it. This link works again once it is started.";
  // Someone who waits for it sees it come back.
  const again = '<meta http-equiv="refresh" content="10">';
  return send(res, page(503, "This sandbox isn’t running", text, again));
}

async function read(req) {
  let text = "";
  for await (const part of req) {
    text += part;
    if (text.length > 4_096) return null;
  }
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/** The two servers; `records` is what `dns` gives. */
export function gateway({ host, key }, records) {
  const sandboxes = new Map();
  const named = new Set();
  const spares = [];
  const pageOf = (id) => `${id}-${host}`;
  const digest = (text) => createHash("sha256").update(text).digest();

  /** Makes names until there are enough; the oldest is given out first. */
  let filling = null;
  const fill = () => {
    filling ??= (async () => {
      while (spares.length < SPARES) {
        const id = randomBytes(6).toString("hex");
        await records.add(pageOf(id), true);
        spares.push(id);
      }
    })().finally(() => {
      filling = null;
    });
    return filling;
  };
  /** Finds the spares of before, so a restart makes no more of them. */
  const begin = async () => {
    for (const { name, spare } of await records.all()) {
      const id = name.slice(0, -host.length - 1);
      if (spare && name === pageOf(id) && ID.test(id) && !spares.includes(id)) spares.push(id);
    }
    await fill();
  };
  const take = async () => {
    const id = spares.shift();
    if (!id) return randomBytes(6).toString("hex");
    await records.use(pageOf(id));
    return id;
  };

  const portOf = (id) => {
    const at = sandboxes.get(id);
    return at && at.until > Date.now() ? at.port : null;
  };
  /** The sandbox a host name is for. */
  const idOf = (req) => {
    const name = (req.headers.host ?? "").toLowerCase().split(":")[0];
    const id = name.endsWith(`-${host}`) ? name.slice(0, -host.length - 1) : "";
    return ID.test(id) ? id : null;
  };

  const front = http.createServer((req, res) => {
    const id = idOf(req);
    if (id) {
      const port = portOf(id);
      if (!port) return away(req, res);
      const { method, url, headers } = req;
      const on = http.request({ host: "127.0.0.1", port, method, path: url, headers }, (reply) => {
        res.writeHead(reply.statusCode, reply.rawHeaders);
        reply.on("error", () => res.destroy());
        reply.pipe(res);
      });
      on.on("error", () => away(req, res));
      res.on("close", () => on.destroy());
      return req.pipe(on);
    }
    const asked = /^\/connect\/([^/?]+)\/?(\?.*)?$/.exec(req.url)?.[1].toLowerCase();
    if (asked && ID.test(asked))
      return res
        .writeHead(302, {
          location: `https://${pageOf(asked)}/`,
          "cache-control": "no-store",
        })
        .end();
    const text = "Open the link you were given. It ends in /connect/ and an id.";
    return send(res, page(req.url === "/" ? 200 : 404, "Frogg sandboxes", text));
  });
  front.on("upgrade", (req, socket, head) => {
    socket.on("error", () => {});
    const port = portOf(idOf(req) ?? "");
    if (!port) return socket.end("HTTP/1.1 503 Service Unavailable\r\nconnection: close\r\n\r\n");
    const on = connect(port, "127.0.0.1", () => {
      let text = `${req.method} ${req.url} HTTP/1.1\r\n`;
      for (let i = 0; i < req.rawHeaders.length; i += 2)
        text += `${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}\r\n`;
      on.write(`${text}\r\n`);
      on.write(head);
      on.pipe(socket).pipe(on);
    });
    on.on("error", () => socket.destroy());
    on.on("close", () => socket.destroy());
    socket.on("close", () => on.destroy());
  });

  const admin = http.createServer(async (req, res) => {
    const given = digest(req.headers.authorization ?? "");
    if (!timingSafeEqual(given, digest(`Bearer ${key}`)))
      return json(res, 401, { error: "Unauthorized" });
    if (req.url === "/check") return json(res, 200, { ok: true });
    if (req.url === "/sandboxes" && req.method === "POST") {
      try {
        json(res, 200, { id: await take() });
      } catch (error) {
        json(res, 502, { error: error.message });
      }
      return fill().catch((error) => console.error(error.message));
    }
    const [, id, gone] = /^\/sandboxes\/([^/?]+)(\/record)?$/.exec(req.url) ?? [];
    if (!id || !ID.test(id)) return json(res, 404, { error: "Not found" });
    try {
      if (req.method === "DELETE") {
        sandboxes.delete(id);
        if (gone) {
          named.delete(id);
          await records.remove(pageOf(id));
        }
        return json(res, 200, { ok: true });
      }
      if (req.method !== "PUT" || gone) return json(res, 405, { error: "Method not allowed" });
      const port = (await read(req))?.port;
      if (!Number.isInteger(port) || port < 1_024 || port > 65_535)
        return json(res, 400, {
          error: "port must be a number from 1024 to 65535",
        });
      if (!named.has(id)) {
        await records.add(pageOf(id));
        named.add(id);
      }
      sandboxes.set(id, { port, until: Date.now() + KEEP_MS });
      return json(res, 200, {
        link: `https://${host}/connect/${id}`,
        page: `https://${pageOf(id)}`,
      });
    } catch (error) {
      return json(res, 502, { error: error.message });
    }
  });
  return { front, admin, begin };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const settings = JSON.parse(readFileSync(process.argv[2], "utf8"));
  const { front, admin, begin } = gateway(settings, dns(cloudflare(settings), settings));
  // Only this computer reaches either one: cloudflared is the way in.
  front.listen(settings.port, "127.0.0.1");
  admin.listen(settings.adminPort, "127.0.0.1");
  const start = () =>
    begin().catch((error) => {
      console.error(error.message);
      setTimeout(start, 60_000);
    });
  start();
  for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, () => process.exit(0));
}
