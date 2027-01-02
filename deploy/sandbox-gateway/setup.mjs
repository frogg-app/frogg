#!/usr/bin/env node
// Gives your Frogg sandboxes links that stay the same, on a domain of yours at Cloudflare:
//
//   node setup.mjs --host sandbox.example.com
//
// It needs gateway.mjs beside it, Docker, Node 20 or newer, and a Cloudflare API token, which it
// asks for (or reads from CLOUDFLARE_API_TOKEN). It makes the tunnel and the DNS record, and starts
// the gateway on this computer. Safe to run again. README.md says what it makes and how to undo it.
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { homedir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { cloudflare, dns } from "./gateway.mjs";

const NODE_IMAGE =
  "node:22-trixie-slim@sha256:45721e27b64d8e502e2f73c1662ecc4ec1e21da6c750402cbff7b508b4e42298";
const TUNNEL_IMAGE = "cloudflare/cloudflared:2026.12.2";
const PERMISSIONS = [
  "Account · Cloudflare Tunnel · Edit",
  "Zone · DNS · Edit",
  "Zone · Zone · Read",
];
// Cloudflare has no documented key for the tunnel permission, so that one is added by hand.
const TOKEN_PAGE = `https://dash.cloudflare.com/profile/api-tokens?permissionGroupKeys=${encodeURIComponent(
  JSON.stringify([
    { key: "dns", type: "edit" },
    { key: "zone", type: "read" },
  ]),
)}&accountId=*&zoneId=all&name=${encodeURIComponent("Frogg sandboxes")}`;
const TOKEN_HELP = `Make a Cloudflare API token here:

  ${TOKEN_PAGE}

It needs these permissions. Add the first one by hand, and choose only your domain under Zone Resources:

  ${PERMISSIONS.join("\n  ")}`;

const USAGE = `usage: node setup.mjs --host <sandbox.example.com> [options]

  --host <name>   where the links live: one name directly under a domain of yours at Cloudflare
  --home <dir>    Frogg's data folder on this computer (default: found by itself)
  --new-token     ask for another API token, to replace the saved one
  --remove        stop the gateway and delete what it made at Cloudflare
  --dry-run       show what would be done
  --yes           do not ask

${TOKEN_HELP}`;

class Stop extends Error {}
const say = (text) => console.log(text);

async function findZone(call, host) {
  const labels = host.split(".");
  for (let i = 1; i < labels.length - 1; i++) {
    const name = labels.slice(i).join(".");
    const [zone] = await call("GET", `/zones?name=${name}`);
    if (!zone) continue;
    if (i > 1)
      throw new Stop(
        `Use a name directly under ${name}, such as ${labels[0]}.${name}. Cloudflare's free certificate does not cover deeper names.`,
      );
    return { id: zone.id, name: zone.name, account: zone.account.id };
  }
  throw new Stop(
    `The token sees no domain for ${host}. The domain has to be at Cloudflare, and the token allowed to read it.`,
  );
}

function findHome(given) {
  const set = given ?? process.env.FROGG_HOME ?? process.env.FROGG_NEXT_HOME;
  const found = set
    ? [path.resolve(set)]
    : [".frogg-next", ".frogg"].map((d) => path.join(homedir(), d)).filter(existsSync);
  if (found.length === 1 && existsSync(found[0])) return found[0];
  if (found.length > 1)
    throw new Stop(
      `Which Frogg makes the sandboxes? Say one:\n  --home ${found.join("\n  --home ")}`,
    );
  throw new Stop("Frogg's data folder was not found. Say where it is with --home <dir>.");
}

/** Only its owner may read any of it. */
function save(file, value) {
  const next = `${file}.new`;
  rmSync(next, { force: true });
  writeFileSync(next, `${JSON.stringify(value, null, 2)}\n`, { mode: 0o600 });
  renameSync(next, file);
}

const load = (file) => (existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : null);

async function ask(question, secret = false) {
  if (!process.stdin.isTTY)
    throw new Stop("No terminal to ask on. Set CLOUDFLARE_API_TOKEN and use --yes.");
  const lines = createInterface({
    input: process.stdin,
    output: process.stdout,
    terminal: true,
  });
  const answer = lines.question(question);
  // Typed after the question is shown, so only the answer stays off the screen.
  if (secret) lines._writeToOutput = () => {};
  const text = await answer;
  lines.close();
  if (secret) say("");
  return text.trim();
}

const freePort = () =>
  new Promise((done, failed) => {
    const server = createServer().on("error", failed);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });

function docker(...args) {
  try {
    return execFileSync("docker", args, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (error) {
    if (error.code === "ENOENT") throw new Stop("Docker is not installed on this computer.");
    throw new Stop(`docker ${args[0]} failed: ${String(error.stderr).trim().slice(0, 400)}`);
  }
}

/** One gateway and one tunnel for each Frogg data folder. */
const names = (settings) => [
  `frogg-sandbox-gateway-${settings.name}`,
  `frogg-sandbox-tunnel-${settings.name}`,
];

function start(dir, settings) {
  const [gate, tunnel] = names(settings);
  stop(settings);
  // The network of the computer itself: the sandboxes' pages are on its loopback. Both programs
  // listen there only.
  const common = (name) =>
    `run -d --name ${name} --restart unless-stopped --network host --read-only --cap-drop ALL --security-opt no-new-privileges --memory 256m --pids-limit 128 --log-opt max-size=5m --user ${process.getuid()}:${process.getgid()}`.split(
      " ",
    );
  const files = (...all) => all.flatMap((f) => ["-v", `${path.join(dir, f)}:/gateway/${f}:ro`]);
  docker(
    ...common(gate),
    ...files("gateway.mjs", "settings.json"),
    NODE_IMAGE,
    "node",
    "/gateway/gateway.mjs",
    "/gateway/settings.json",
  );
  docker(
    ...common(tunnel),
    ...files("tunnel.json", "credentials.json"),
    TUNNEL_IMAGE,
    "tunnel",
    "--config",
    "/gateway/tunnel.json",
    "run",
    settings.tunnel,
  );
}

const stop = (settings) => docker("rm", "-f", ...names(settings));

/** A new name takes some two minutes to work everywhere. */
async function works(url) {
  for (let i = 0; i < 80; i++) {
    const reply = await fetch(url, {
      signal: AbortSignal.timeout(5_000),
    }).catch(() => null);
    if (reply?.ok && (await reply.text()).includes("Frogg sandboxes")) return true;
    await new Promise((r) => setTimeout(r, 2_000));
  }
  return false;
}

async function remove({ on, saved, dir, connect, agreed }) {
  if (!saved) throw new Stop(`There is no gateway in ${dir}.`);
  const call = cloudflare(saved);
  const records = dns(call, saved);
  const all = (await records.all()).map((r) => r.name);
  say(`Stops the gateway and deletes at Cloudflare:\n  tunnel       ${saved.tunnel}`);
  for (const name of all) say(`  DNS record   ${name}`);
  if (on["dry-run"] || !(await agreed())) return say("Nothing was changed.");
  stop(saved);
  for (const name of all) await records.remove(name);
  await call("DELETE", `/accounts/${saved.account}/cfd_tunnel/${saved.tunnel}?cascade=true`);
  rmSync(connect, { force: true });
  rmSync(dir, { recursive: true, force: true });
  return say("Done. You can delete the API token at Cloudflare now.");
}

export async function main(args) {
  const { values: on } = parseArgs({
    args,
    options: {
      host: { type: "string" },
      home: { type: "string" },
      "new-token": { type: "boolean" },
      remove: { type: "boolean" },
      "dry-run": { type: "boolean" },
      yes: { type: "boolean" },
      help: { type: "boolean" },
    },
  });
  if (on.help || !(on.host || on.remove)) return say(USAGE);
  if (process.platform !== "linux") throw new Stop("Sandboxes run on Linux only.");
  const guests = path.join(findHome(on.home), "guests");
  const dir = path.join(guests, "gateway");
  const connect = path.join(guests, "connect.json");
  const saved = load(path.join(dir, "settings.json"));
  const agreed = async () => on.yes || /^y(es)?$/i.test(await ask("Go on? [y/N] "));
  const api = process.env.FROGG_CLOUDFLARE_API;

  if (on.remove) return remove({ on, saved, dir, connect, agreed });

  const host = on.host.toLowerCase();
  if (!/^[a-z0-9-]+(\.[a-z0-9-]+){2,}$/.test(host))
    throw new Stop("--host is a full name such as sandbox.example.com.");
  if (saved && saved.host !== host)
    throw new Stop(`This Frogg has its links at ${saved.host}. Remove that first (--remove).`);
  docker("version", "--format", "{{.Server.Version}}");

  let token = process.env.CLOUDFLARE_API_TOKEN?.trim() || (!on["new-token"] && saved?.token);
  if (!token) {
    say(`${TOKEN_HELP}\n`);
    token = await ask("Paste the token (it is not shown): ", true);
  }
  if (!token) throw new Stop("No token.");
  const call = cloudflare({ api, token });
  const zone = await findZone(call, host);
  const there = await call("GET", `/zones/${zone.id}/dns_records?name=${host}`);
  const ours = (r) => saved && r.content === `${saved.tunnel}.cfargotunnel.com`;
  if (!there.every(ours))
    throw new Stop(`${host} has a DNS record already. Pick another name, or delete it first.`);

  say(saved ? "Updates the gateway on this computer." : `At Cloudflare, for ${zone.name}:`);
  if (!saved) say("  add tunnel       frogg-sandboxes-…");
  if (!there.length) say(`  add DNS record   ${host}`);
  say(`On this computer:
  write            ${dir}  (holds the API token; only you can read it)
  start            2 Docker containers: the gateway and its tunnel
Each public sandbox then gets a DNS record of its own, <id>-${host}, deleted with it. Two are kept ready.`);
  if (on["dry-run"] || !(await agreed())) return say("Nothing was changed.");

  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const settings = saved ?? {
    name: randomBytes(3).toString("hex"),
    host,
    key: randomBytes(32).toString("base64url"),
    port: await freePort(),
    adminPort: await freePort(),
  };
  Object.assign(settings, { token, zone: zone.id, account: zone.account }, api ? { api } : {});
  if (!settings.tunnel) {
    const secret = randomBytes(32).toString("base64");
    const body = {
      name: `frogg-sandboxes-${settings.name}`,
      config_src: "local",
      tunnel_secret: secret,
    };
    settings.tunnel = (await call("POST", `/accounts/${zone.account}/cfd_tunnel`, body)).id;
    save(path.join(dir, "credentials.json"), {
      AccountTag: zone.account,
      TunnelID: settings.tunnel,
      TunnelSecret: secret,
    });
  }
  // Written down before anything else is made, so --remove always finds it.
  save(path.join(dir, "settings.json"), settings);
  save(path.join(dir, "tunnel.json"), {
    tunnel: settings.tunnel,
    "credentials-file": "/gateway/credentials.json",
    "no-autoupdate": true,
    // By itself it would show its numbers to the whole network.
    metrics: "127.0.0.1:0",
    ingress: [{ service: `http://127.0.0.1:${settings.port}` }],
  });
  const here = path.dirname(fileURLToPath(import.meta.url));
  copyFileSync(path.join(here, "gateway.mjs"), path.join(dir, "gateway.mjs"));
  say("Starting. Cloudflare takes some two minutes to use the new name everywhere…");
  start(dir, settings);
  await dns(call, settings).add(host);
  save(connect, {
    url: `http://127.0.0.1:${settings.adminPort}`,
    host,
    key: settings.key,
  });
  if (!(await works(`https://${host}/`)))
    throw new Stop(
      `Everything is set up, but https://${host} does not answer yet. Try it in a few minutes; "docker logs ${
        names(settings)[1]
      }" says more.`,
    );
  say(`Done. Sandboxes with a public link now get https://${host}/connect/<id>`);
  say("One that runs already gets it when it is stopped and started.");
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url))
  main(process.argv.slice(2)).catch((error) => {
    console.error(error instanceof Stop || error.status ? error.message : error);
    process.exit(1);
  });
