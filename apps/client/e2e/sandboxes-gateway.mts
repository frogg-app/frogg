// Sandboxes behind the sandbox gateway (deploy/sandbox-gateway), for real but for Cloudflare: a daemon,
// a container, the gateway and the client in a browser. Cloudflare's API and its edge are played here,
// so nothing leaves this machine.
//
// Environment as for sandboxes-live.mts; DAEMON must be a debug build, which takes the stand-in.
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import type { Server } from "node:http";
import path from "node:path";

const EDGE_PORT = 19_779;
const ADMIN_PORT = 19_780;
const HOST = "sandbox.example.com";
process.env.SHOTS ??= "/tmp/sandbox-gateway-shots";
process.env.HOSTS = "MAP *.example.com 127.0.0.1";
const { ANSWER, check, devices, errors, failures, finish, leave, open, owner, root, ...host } =
  await import("./sandbox-host.mts");

interface Records {
  add(name: string, spare?: boolean): Promise<void>;
  use(name: string): Promise<void>;
  all(): Promise<{ name: string; spare: boolean }[]>;
  remove(name: string): Promise<void>;
}
const source = new URL("../../../deploy/sandbox-gateway/gateway.mjs", import.meta.url).href;
const { gateway } = (await import(source)) as {
  gateway(at: { host: string; key: string }, records: Records): { front: Server; admin: Server };
};
/** Names, and whether each is a spare. */
const names = new Map<string, boolean>();
const { front, admin } = gateway(
  { host: HOST, key: "KEY" },
  {
    add: async (name, spare = false) => void names.set(name, spare),
    use: async (name) => void names.set(name, false),
    all: async () => [...names].map(([name, spare]) => ({ name, spare })),
    remove: async (name) => void names.delete(name),
  },
);
front.listen(EDGE_PORT, "127.0.0.1");
admin.listen(ADMIN_PORT, "127.0.0.1");
mkdirSync(path.join(root, "home/guests"), { recursive: true, mode: 0o700 });
writeFileSync(
  path.join(root, "home/guests/connect.json"),
  JSON.stringify({
    url: `http://127.0.0.1:${ADMIN_PORT}`,
    host: HOST,
    key: "KEY",
  }),
);
/** As the browser here can open it: the edge has no certificate. */
const reach = (url: string) => url.replace(/^https:\/\/([^/]+)/, `http://$1:${EDGE_PORT}`);

async function run() {
  await host.startDaemon({ FROGG_SANDBOX_TEST_EDGE: `127.0.0.1:${EDGE_PORT}` });
  const page = await owner(false);
  await (await devices(page, false)).click();
  const sheet = page.locator(".sheet");
  await sheet.locator(".gst-prov.on").waitFor();
  await sheet.getByText("Its link stays the same").waitFor();
  await page.getByRole("button", { name: "Create sandbox" }).click();
  await page.getByText(/ is ready/).waitFor({ timeout: 120_000 });
  const text = await sheet.innerText();
  const link = /https:\/\/\S+/.exec(text)?.[0] ?? "";
  const password = /· (\S+)/.exec(text)?.[1] ?? "";
  const id = String(host.sandboxes()[0].id);
  check(link === `https://${HOST}/connect/${id}`, `ready at ${link}`);
  check(names.get(`${id}-${HOST}`) === false, "its name was added");
  await page.getByRole("button", { name: "Done" }).click();
  await page.getByText("Links stay the same").waitFor();
  check((await page.getByText("a new one each time").count()) === 0, "nothing says it changes");
  await host.shot(page, "1-list", false);

  const guest = await open(false);
  // The gateway sends the browser on to https, which has no certificate here.
  const moved = await fetch(reach(link).replace(HOST, "127.0.0.1"), {
    redirect: "manual",
  });
  const own = moved.headers.get("location") ?? "";
  check(own === `https://${id}-${HOST}/`, "the link leads to a host name of its own");
  await guest.goto(reach(own));
  await guest.locator("#username").fill("web-shop");
  await guest.locator("#password").fill(password);
  await guest.keyboard.press("Enter");
  await guest.locator(".guest-note").getByRole("button", { name: "New chat" }).click();
  await guest.getByPlaceholder("What should the agent do?").fill("Is the total right?");
  await guest.getByRole("button", { name: "Start chat" }).click();
  await guest.getByText(ANSWER).first().waitFor();
  check(true, "signed in and chatting through the gateway");
  await host.shot(guest, "2-chat", false);

  const row = page.locator(".gst").first();
  await row.getByRole("button", { name: "Stop" }).click();
  await guest.getByText("This sandbox isn’t running.").waitFor({ timeout: 30_000 });
  const away = await open(false);
  await away.goto(reach(own));
  await away.getByText("This sandbox isn’t running").waitFor();
  await host.shot(away, "3-away", false);
  await row.getByRole("button", { name: "Start", exact: true }).click();
  await row.getByRole("button", { name: "Stop" }).waitFor({ timeout: 120_000 });
  await away.locator("#username").waitFor();
  check(true, "the page of a stopped one comes back by itself");
  await guest.reload();
  await guest.getByText(ANSWER).first().waitFor();
  check((await guest.locator("#username").count()) === 0, "started again: same link, signed in");

  await host.stopDaemon();
  await host.startDaemon({ FROGG_SANDBOX_TEST_EDGE: `127.0.0.1:${EDGE_PORT}` });
  for (let i = 0; i < 90; i++) {
    const up = await fetch(`http://127.0.0.1:${EDGE_PORT}/api/health`, {
      headers: { host: `${id}-${HOST}` },
    }).then(
      (r) => r.ok,
      () => false,
    );
    if (up) break;
    await guest.waitForTimeout(1_000);
  }
  await guest.reload();
  await guest.getByText(ANSWER).first().waitFor();
  check(true, "and after Frogg restarts");

  await page.reload();
  await devices(page, false);
  await row.getByRole("button", { name: "Remove…" }).click();
  await page.getByRole("button", { name: "Remove and delete copy" }).click();
  await row.waitFor({ state: "detached" });
  check(!names.has(`${id}-${HOST}`), "removed, its name is gone too");
  check(!existsSync(path.join(root, `home/guests/${id}`)), "and its files");
}

try {
  await run();
} catch (error) {
  check(false, String(error).slice(0, 900));
  await leave(false);
} finally {
  check(errors.length === 0, `no errors in the pages ${errors.join(" | ")}`);
  await finish();
  for (const server of [front, admin]) server.close().closeAllConnections();
}
process.exit(failures() ? 1 : 0);
