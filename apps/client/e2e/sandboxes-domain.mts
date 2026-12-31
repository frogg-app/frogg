// Sandboxes on the owner's own domain, for real but for Cloudflare: a daemon, containers and the
// client in a browser, with cloudflared, Cloudflare's API and its edge played here. Nothing signs
// in to Cloudflare or leaves this machine.
//
// Environment as for sandboxes-live.mts; DAEMON must be a debug build, which takes the stand-ins.
import { execFileSync } from "node:child_process";
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer, request, type IncomingMessage } from "node:http";
import { connect, type Socket } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "playwright";

const EDGE_PORT = 19_779;
process.env.SHOTS ??= "/tmp/sandbox-domain-shots";
// Before the browser starts: both kinds of address lead to the edge played here.
process.env.HOSTS = "MAP *.example.com 127.0.0.1,MAP *.trycloudflare.com 127.0.0.1";
const host = await import("./sandbox-host.mts");
const { ANSWER, check, devices, errors, open, owner, root, sandboxes, shot } = host;

const here = path.dirname(fileURLToPath(import.meta.url));
const cloud = path.join(root, "cloudflare");
const file = (name: string) => path.join(cloud, name);
const read = (name: string) => (existsSync(file(name)) ? readFileSync(file(name), "utf8") : "");
const list = (name: string) => (existsSync(file(name)) ? readdirSync(file(name)) : []);
mkdirSync(cloud, { recursive: true });
copyFileSync(path.join(here, "fake-cloudflared.sh"), file("fake-cloudflared.sh"));
symlinkSync(file("fake-cloudflared.sh"), file("cloudflared"));
const certificate = { zoneID: "zone1", accountID: "a", apiToken: "CERT-SECRET" };
writeFileSync(
  file("cert.pem"),
  `-----BEGIN ARGO TUNNEL TOKEN-----\n${Buffer.from(JSON.stringify(certificate)).toString("base64")}\n-----END ARGO TUNNEL TOKEN-----\n`,
);
// The owner's own cloudflared folder, which nothing may touch.
const own = path.join(root, "user/.cloudflared");
mkdirSync(own, { recursive: true });
writeFileSync(path.join(own, "cert.pem"), "OWN");
const ownBefore = statSync(own).mtimeMs;

// Cloudflare's edge: passes a host on to the port its tunnel says, or has an error of its own.
const portOf = (req: IncomingMessage) =>
  Number(read(`edge/${(req.headers.host ?? "").split(":")[0]}`).trim()) || 0;
const edge = createServer((req, res) => {
  const fail = () => res.writeHead(530).end("error code: 1033");
  const port = portOf(req);
  if (!port) return fail();
  const on = request(
    { host: "127.0.0.1", port, path: req.url, method: req.method, headers: req.headers },
    (reply) => {
      res.writeHead(reply.statusCode ?? 502, reply.headers);
      reply.pipe(res);
    },
  );
  on.on("error", fail);
  req.pipe(on);
});
edge.on("upgrade", (req: IncomingMessage, socket: Socket, head: Buffer) => {
  const port = portOf(req);
  if (!port) return socket.end("HTTP/1.1 530 No Tunnel\r\n\r\n");
  const on = connect(port, "127.0.0.1", () => {
    const headers = Object.entries(req.headers).map(([k, v]) => `${k}: ${String(v)}`);
    on.write(`GET ${req.url} HTTP/1.1\r\n${headers.join("\r\n")}\r\n\r\n`);
    on.write(head);
    on.pipe(socket).pipe(on);
  });
  on.on("error", () => socket.destroy());
  socket.on("error", () => on.destroy());
});
await new Promise<void>((r) => edge.listen(EDGE_PORT, "127.0.0.1", r));

// Cloudflare's API. `mayDelete` is whether the certificate is allowed to delete records.
let mayDelete = true;
const api = createServer((req, res) => {
  const say = (status: number, result: unknown) =>
    res.writeHead(status).end(JSON.stringify({ success: status === 200, result }));
  if (req.headers.authorization !== "Bearer CERT-SECRET") return say(403, null);
  const url = new URL(req.url ?? "/", "http://x");
  const records = read("records").split("\n").filter(Boolean);
  if (url.pathname.endsWith("/zones/zone1")) return say(200, { name: "example.com" });
  if (!mayDelete) return say(403, null);
  if (req.method === "DELETE") {
    const id = url.pathname.split("/").at(-1);
    writeFileSync(file("records"), records.filter((r) => !r.startsWith(`${id} `)).join("\n"));
    return say(200, {});
  }
  const found = records
    .map((r) => r.split(" "))
    .filter((r) => r[1] === url.searchParams.get("name"));
  say(
    200,
    found.map(([id, name, content]) => ({ id, type: "CNAME", name, content })),
  );
});
await new Promise<void>((r) => api.listen(0, "127.0.0.1", r));
const apiPort = (api.address() as { port: number }).port;
const settings = (image = host.need("IMAGE")) => ({
  FROGG_SANDBOX_TEST_API: `http://127.0.0.1:${apiPort}`,
  FROGG_SANDBOX_TEST_EDGE: `127.0.0.1:${EDGE_PORT}`,
  FROGG_SANDBOX_IMAGE: image,
});

/** As the browser here can open it: the edge has no certificate. */
const reach = (url: string) => `${url.replace("https:", "http:")}:${EDGE_PORT}/`;
const STOPPED = "This sandbox isn’t running.";

async function signIn(page: Page, username: string, password: string) {
  await page.locator("#username").fill(username);
  await page.locator("#password").fill(password);
  await page.keyboard.press("Enter");
  await page.locator(".guest-bar").waitFor();
}

async function newChat(page: Page, text: string) {
  const note = page.locator(".guest-note").getByRole("button", { name: "New chat" });
  await note
    .or(page.locator(".guest-bar").getByRole("button", { name: "New chat" }))
    .first()
    .click();
  await page.getByPlaceholder("What should the agent do?").fill(text);
  // Waits until the dialog knows its models, which Enter would not.
  await page.getByRole("button", { name: "Start chat" }).click();
}

/** Makes a sandbox in the open dialog; returns its link and password. */
async function create(page: Page) {
  await page.getByRole("button", { name: "Create sandbox" }).click();
  await page.getByText(/ is ready/).waitFor({ timeout: 120_000 });
  const text = await page.locator(".sheet").innerText();
  const link = /https?:\/\/\S+/.exec(text)?.[0] ?? "";
  const password = /· (\S+)/.exec(text)?.[1] ?? "";
  await page.getByRole("button", { name: "Done" }).click();
  return { link, password };
}

async function connectDomain(page: Page, phone: boolean) {
  await page.getByText("Use your own domain").waitFor();
  await shot(page, "1-offer", phone);
  await page.getByRole("button", { name: "Set up" }).click();
  await page.getByText("Waiting for Cloudflare").waitFor();
  check(
    await page.getByRole("button", { name: "Open Cloudflare" }).isVisible(),
    "one press gives the link to open",
  );
  await shot(page, "2-waiting", phone);
  writeFileSync(file("approve"), "yes");
  await page.getByText("example.com is connected.").waitFor({ timeout: 15_000 });
  check(true, "approved there, this page ends the setup by itself and knows the domain");
  await shot(page, "3-connected", phone);
}

async function run() {
  await host.startDaemon(settings(), cloud);
  const page = await owner(false);
  await devices(page, false);
  await connectDomain(page, false);

  // A name that is taken, then one that is not.
  writeFileSync(file("taken"), "web-shop.example.com\n");
  appendFileSync(file("records"), "recown web-shop.example.com elsewhere\n");
  await page.getByRole("button", { name: "New sandbox" }).click();
  const sheet = page.locator(".sheet");
  await sheet.locator(".gst-prov.on").waitFor();
  const address = sheet.locator(".gst-address input");
  check((await address.inputValue()) === "web-shop", "the address follows the name");
  await sheet.locator(".sheet-body").evaluate((e) => e.scrollTo(0, 9_999));
  await shot(page, "4-address", false);
  await page.getByRole("button", { name: "Create sandbox" }).click();
  await sheet.getByText("web-shop.example.com is already used in your domain").waitFor();
  check(
    /^web-shop-\w{4}$/.test(await address.inputValue()),
    "a taken name is left alone, and another is put in",
  );
  check(
    list("cloud").length === 0 &&
      read("records").trim() === "recown web-shop.example.com elsewhere",
    "nothing is left of the try",
  );
  await shot(page, "5-taken", false);
  await address.fill("shop");
  const { link, password } = await create(page);
  check(link === "https://shop.example.com", `ready at ${link}`);
  const row = page.locator(".gst").first();
  await shot(page, "6-list", false);

  const guest = await open(false);
  await guest.goto(reach(link));
  await signIn(guest, "web-shop", password);
  await newChat(guest, "Is the total right?");
  await guest.getByText(ANSWER).first().waitFor();
  check(true, "signed in and chatting at the fixed address");

  // Stopped, the open page says so and stops dialing; started, it carries on.
  await row.getByRole("button", { name: "Stop" }).click();
  await guest.getByText(STOPPED).waitFor({ timeout: 30_000 });
  check(
    (await guest.getByText(/Reconnecting|Transport closed/).count()) === 0,
    "the open page says the sandbox stopped, once",
  );
  await shot(guest, "7-stopped", false);
  let dials = 0;
  guest.on("websocket", () => dials++);
  await guest.waitForTimeout(12_000);
  check(dials === 0, "and stops dialing");
  await row.getByRole("button", { name: "Start", exact: true }).click();
  await guest.getByText(STOPPED).waitFor({ state: "detached", timeout: 120_000 });
  const back = async (what: string) => {
    await guest.reload();
    await guest.locator(".guest-bar").waitFor({ timeout: 120_000 });
    await guest.getByText(ANSWER).first().waitFor();
    check((await guest.locator("#username").count()) === 0, what);
  };
  await back("started again, it carries on, signed in, at the same address");

  /** Restarts the daemon and waits for the sandbox's new tunnel, not the one of before. */
  const running = () =>
    execFileSync("ps", ["-eo", "args"])
      .toString()
      .split("\n")
      .filter((l) => l.includes(cloud) && l.includes(" run ")).length;
  const again = async (signal: NodeJS.Signals, image = host.need("IMAGE")) => {
    await host.stopDaemon(signal);
    if (signal === "SIGTERM") check(running() === 0, "a stopped daemon leaves no tunnel");
    writeFileSync(file("edge/shop.example.com"), "0");
    await host.startDaemon(settings(image), cloud);
    for (let i = 0; i < 180 && !Number(read("edge/shop.example.com")); i++)
      await new Promise((r) => setTimeout(r, 1_000));
    check(running() === 1, "one tunnel runs");
  };
  await again("SIGTERM");
  await back("after a restart of the daemon the sandbox is back by itself, and still signed in");
  await again("SIGKILL");
  await back("after a crash too");
  await again("SIGTERM", `${host.need("IMAGE").split(":")[0]}:next-version`);
  await back("after an update without its image, on the older one");
  check(
    sandboxes()[0].address === "shop.example.com" && list("cloud").length === 1,
    "one tunnel through all of it",
  );

  // A failure is said once.
  await newChat(guest, "FAIL please");
  await guest.getByText("Session failed").waitFor();
  await guest.waitForTimeout(1_500);
  const said =
    (await guest.locator("body").innerText()).split("issue with the selected model").length - 1;
  check(said === 1, `an error shows once (${said})`);
  await shot(guest, "8-error", false);

  // Disconnected: the address goes, the sandbox stays with a quick link.
  await page.reload();
  await devices(page, false);
  await page.getByRole("button", { name: "Disconnect…" }).click();
  await shot(page, "9-disconnect", false);
  await page.locator(".sheet").getByRole("button", { name: "Disconnect", exact: true }).click();
  await page.getByText("Use your own domain").waitFor({ timeout: 60_000 });
  check(
    list("cloud").length === 0 &&
      read("records").trim() === "recown web-shop.example.com elsewhere",
    "disconnecting deletes Frogg's tunnel and record, and nobody else's",
  );
  check(!existsSync(path.join(root, "home/guests/cloudflare/home")), "and the certificate");
  await row.getByText(/trycloudflare\.com/).waitFor({ timeout: 120_000 });
  check(
    await row.getByText("This link is a new one each time").isVisible(),
    "the sandbox goes on with a quick link, which says that it changes",
  );
  await shot(page, "10-quick", false);

  // On a phone, connected again, with a certificate that may not delete records.
  mayDelete = false;
  writeFileSync(file("approve"), "yes");
  const small = await owner(true);
  await devices(small, true);
  await small.getByRole("button", { name: "Set up" }).click();
  await small.getByText("is connected").waitFor({ timeout: 20_000 });
  await small.getByRole("button", { name: "New sandbox" }).click();
  await small.locator(".sheet .gst-prov.on").waitFor();
  await small.locator(".sheet .sheet-body").evaluate((e) => e.scrollTo(0, 9_999));
  await shot(small, "4-address", true);
  const second = await create(small);
  check(second.link === "https://web-shop-2.example.com", `on a phone: ${second.link}`);
  const phone = await open(true);
  await phone.goto(reach(second.link));
  await signIn(phone, "web-shop-2", second.password);
  await newChat(phone, "Is the total right?");
  await phone.getByText(ANSWER).first().waitFor();
  const mine = small.locator(".gst").filter({ hasText: "web-shop-2" }).first();
  await mine.scrollIntoViewIfNeeded();
  await shot(small, "6-list", true);
  await mine.getByRole("button", { name: "Stop" }).click();
  await phone.getByText(STOPPED).waitFor({ timeout: 30_000 });
  await shot(phone, "7-stopped", true);
  await mine.getByRole("button", { name: "Remove…" }).click();
  await small.getByRole("button", { name: "Remove and delete copy" }).click();
  await small.getByText("Still at Cloudflare").waitFor({ timeout: 60_000 });
  check(
    await small
      .getByText(
        /the DNS record web-shop-2\.example\.com \(CNAME to [0-9a-f-]+\.cfargotunnel\.com\)/,
      )
      .isVisible(),
    "a record that cannot be deleted is named exactly",
  );
  check(list("cloud").length === 0, "its tunnel is gone all the same");
  await shot(small, "11-left", true);
}

try {
  await run();
} catch (error) {
  check(false, String(error).slice(0, 900));
  await host.leave(false);
} finally {
  const calls = read("calls");
  const home = path.join(root, "home/guests/cloudflare/home");
  check(
    calls
      .split("\n")
      .filter(Boolean)
      .every((l) => l.startsWith(`${home} `)),
    "cloudflared always had Frogg's own home",
  );
  check(
    !calls.includes("overwrite") && !calls.includes("SECRET"),
    "never told to overwrite, and never given a secret in its arguments",
  );
  check(
    readFileSync(path.join(own, "cert.pem"), "utf8") === "OWN" &&
      statSync(own).mtimeMs === ownBefore,
    "the owner's own cloudflared folder is untouched",
  );
  const logs = ["daemon.log", "home/daemon.log"].map((l) => path.join(root, l)).filter(existsSync);
  const secrets = ["CERT-SECRET", "LINK-SECRET", "TUNNEL-SECRET"];
  check(
    !secrets.some((s) => logs.some((l) => readFileSync(l, "utf8").includes(s))),
    "no secret in the daemon's log",
  );
  check(errors.length === 0, `no errors in the pages ${errors.join(" | ")}`);
  for (const line of execFileSync("ps", ["-eo", "pid,args"]).toString().split("\n"))
    if (line.includes(cloud) && line.includes("cloudflared"))
      process.kill(Number.parseInt(line, 10), "SIGKILL");
  await host.finish();
  edge.close();
  api.close();
}
process.exit(host.failures() ? 1 : 0);
