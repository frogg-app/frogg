import { constants, existsSync } from "node:fs";
import { execFile } from "node:child_process";
import { access, chmod, readFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import type { PluginContext, PluginRpcContext } from "@frogg/plugin-api";
import { Runners } from "../client/runners.mjs";
import { agentEnvironment } from "./agents.ts";
import { CATALOGUE } from "./catalogue.ts";
import { CiOffers, fresh, offerItems, offerNotice, takers } from "./ci-offer.ts";
import { Github, parseRepos } from "./github.ts";
import { Hub, type Command } from "./hub.ts";
import { Toolbox } from "./toolbox.ts";
import {
  addGuide,
  reach,
  browserHelp,
  downloadItems,
  pairItems,
  buildHelp,
  CI_EMPTY,
  ciForm,
  ciItems,
  label,
  notices,
  panelItems,
  providerNotices,
  sameButUsage,
  summary,
  toolItems,
  type Ci,
  type Computer,
} from "./view.ts";
import { History } from "./history.ts";
import { JobLog } from "./jobs.ts";
import { splitValues } from "./own-settings.ts";
import { Offer } from "./worker-app.ts";

/** Those in the worker's runtime folder; see .github/actions/package-worker/package.sh. */
const PLAYWRIGHT_VERSIONS = ["1.63", "1.66"];
const REFRESH_MS = 1000;
/** As `LIFE` in the hub's pairing.rs. */
const CODE_MS = 10 * 60_000;
/** An open panel asks again after each refresh, so one that hasn't for this long is closed. */
const WATCHED_MS = 30_000;
/** How often projects are looked through for repositories to offer CI for. */
const OFFERS_MS = 10 * 60_000;
/** The host shows five notices. */
const MAX_NOTICES = 5;
/** The ID this plugin's own GitHub provider introduces itself with. */
const GITHUB = "github";
const root = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
/** Where bin and client are. `frogg plugins pack` leaves out all folders but dist and assets. */
const files = existsSync(path.join(root, "assets")) ? path.join(root, "assets") : root;

/** This host's address on the local network, skipping container and VPN-style bridges. */
function lanAddress(): string {
  for (const [name, list] of Object.entries(os.networkInterfaces())) {
    if (/^(docker|br-|veth|virbr|vmnet|zt|tailscale|utun|vEthernet)/i.test(name)) continue;
    const found = list?.find((a) => a.family === "IPv4" && !a.internal);
    if (found) return found.address;
  }
  return "127.0.0.1";
}

export default async function activate(ctx: PluginContext): Promise<void> {
  const canAsk = ctx.host.features.includes("ui.notices");
  const system = `${process.platform}-${process.arch}`;
  const program = path.join(
    files,
    "bin",
    system,
    process.platform === "win32" ? "frogg-workers-hub.exe" : "frogg-workers-hub",
  );
  let unsupported: string | null = null;
  if (!existsSync(program))
    unsupported =
      system === "linux-x64"
        ? "this build of the plugin has no hub program"
        : `Frogg Workers needs a Linux x64 host, and this one is ${system}`;
  // Installing a plugin can drop the executable bit. Only touch the file then: on a dev-linked
  // plugin any change here reloads it, which would never end.
  await access(program, constants.X_OK).catch(() => chmod(program, 0o755).catch(() => {}));
  if (unsupported) ctx.log.warn(unsupported);

  let computers: Computer[] = [];
  let ci: Ci = { providers: [], jobs: [] };
  let key = "";
  let problem: string | null = unsupported ?? "starting";
  let shown = new Set<string>();
  let hub: Hub | null = null;
  let offers: CiOffers | null = null;
  let listed: string[] = [];
  /** A person just chose GitHub for a repository, which answers whether it may run jobs too. */
  let allowGithub = false;

  const port = async (name: string, fallback: number) => {
    const n = Number((await ctx.settings.get(name)) ?? fallback);
    return Number.isInteger(n) && n > 0 && n < 65536 ? n : fallback;
  };

  let refresh: ReturnType<typeof setTimeout> | null = null;
  const refreshSoon = () => {
    refresh ??= setTimeout(() => {
      refresh = null;
      ctx.ui.refreshPanel("workers");
      ctx.ui.refreshPanel("ci");
      ctx.ui.refreshPanel("tools");
      ctx.ui.refreshPanel("download");
    }, REFRESH_MS);
  };
  const toolbox = new Toolbox({
    dir: ctx.plugin.dataDir,
    hub: program,
    onChange: refreshSoon,
    log: (message) => ctx.log.info(message),
  });
  void toolbox.tidy().catch((e: Error) => ctx.log.warn(`old downloads: ${e.message}`));

  const offer = await Offer.open({
    bundled: path.join(root, "downloads"),
    dataDir: ctx.plugin.dataDir,
    pluginVersion: ctx.plugin.version,
    onChange: refreshSoon,
    log: (message) => ctx.log.info(message),
  });
  if (!unsupported) offer.feed.watch();
  const history = await History.open(ctx.plugin.dataDir);
  const jobs = await JobLog.open(ctx.plugin.dataDir);

  function updateCi(now: Ci): void {
    const known = new Set(ci.providers.map((p) => p.id));
    ci = now;
    if (allowGithub && now.providers.some((p) => p.id === GITHUB && p.state === "waiting")) {
      allowGithub = false;
      hub
        ?.send("provider-allow", GITHUB)
        .catch((e: Error) => ctx.log.warn(`could not allow GitHub: ${e.message}`));
    }
    if (!canAsk)
      for (const p of now.providers)
        if (p.state === "waiting" && !known.has(p.id))
          ctx.ui.notify(`${p.name} wants to run CI jobs. See Plugins, Frogg Workers, CI jobs.`);
    update(computers);
  }

  let pairing: { text: string; until: Date } | null = null;
  let drawn = 0;
  function onComputers(all: Computer[]): void {
    history.note(all);
    if (!sameButUsage(all, computers)) return update(all);
    // Comes every few seconds. Every refresh reaches all connected apps, so only while someone looks.
    computers = all;
    if (Date.now() - drawn < WATCHED_MS) refreshSoon();
  }

  /** Workers a person asked to update, and the version they had. */
  const asked = new Map<string, string>();
  function update(all: Computer[]): void {
    for (const c of all) {
      const before = asked.get(c.code);
      if (!before || !c.connected || c.version === before) continue;
      asked.delete(c.code);
      ctx.ui.notify(`${label(c)} now runs Frogg Worker ${c.version}.`);
    }
    const known = new Set(computers.filter((c) => c.state === "waiting").map((c) => c.code));
    computers = all;
    const asking = ci.providers.filter((p) => p.state === "waiting").length;
    ctx.ui.setBadge("ci", asking > 0 ? String(asking) : null);
    const waiting = all.filter((c) => c.state === "waiting");
    ctx.ui.setBadge("workers", waiting.length > 0 ? String(waiting.length) : null);
    if (canAsk) {
      const now = notices(all);
      for (const [id, notice] of providerNotices(ci, now.size)) now.set(id, notice);
      const able = takers(all);
      const [repo] = fresh(offers?.found ?? [], [...listed, ...(offers?.declined ?? [])]);
      if (repo && able.length > 0 && now.size < MAX_NOTICES)
        now.set(`repo:${repo}`, offerNotice(repo, able));
      // Clear first: the host allows only a few at once.
      for (const id of shown) if (!now.has(id)) ctx.ui.setNotice(id, null);
      for (const [id, notice] of now)
        if (!shown.has(id) || id === "more") ctx.ui.setNotice(id, notice);
      shown = new Set(now.keys());
    } else {
      for (const c of waiting)
        if (!known.has(c.code))
          ctx.ui.notify(
            `${c.name || "A computer"} wants to join as a worker. See Plugins, Frogg Workers.`,
          );
    }
    refreshSoon();
  }

  let starting = Promise.resolve();
  const restart = async () => {
    hub?.stop();
    hub = null;
    jobs.interrupt();
    if (ctx.signal.aborted || unsupported) return;
    const [p, c] = [await port("port", 6970), await port("clientPort", 6971)];
    const mine: Hub = new Hub({
      program,
      env: {
        FROGG_WORKERS_DIR: ctx.plugin.dataDir,
        FROGG_WORKERS_DOWNLOADS: offer.dir,
        FROGG_WORKERS_PORT: String(p),
        FROGG_WORKERS_CLIENT_PORT: String(c),
        FROGG_WORKERS_CI_ALLOW: String((await ctx.settings.get("ciAllow")) ?? ""),
      },
      onReady: (k) => {
        key = k;
        problem = null;
        pairing = null; // a new hub knows no code
        ctx.log.info(`workers connect on port ${p}`);
      },
      onComputers,
      onCi: updateCi,
      onJob: (id, part) => {
        // One that an earlier hub still had to say is not this one's.
        if (hub !== mine) return;
        jobs.note(id, part);
        if (Date.now() - drawn < WATCHED_MS) refreshSoon();
      },
      onEnd: () => {
        if (hub === mine) jobs.interrupt();
      },
      onJoined: (name) => {
        pairing = null;
        ctx.ui.notify(`${name || "A computer"} is paired as a worker.`);
        ctx.ui.refreshPanel("pair");
      },
      onLog: (message) => ctx.log.info(message),
      onError: (e) => {
        problem = e;
        ctx.log.warn(`the workers service stopped: ${e}`);
        refreshSoon();
      },
    });
    hub = mine;
    mine.start();
  };
  // One at a time: each waits for the one before.
  const start = () => (starting = starting.then(restart));
  await start();

  let agentNote = "";
  const setAgentBrowsers = async () => {
    const on = !unsupported && (await ctx.settings.get("agentBrowsers")) === true;
    const can = ctx.host.features.includes("agents.environment") && ctx.providers;
    agentNote =
      on && !can
        ? "Agents' browsers still open on this host. Using workers needs a Frogg Next release newer than next.48."
        : "";
    refreshSoon();
    if (!can) return;
    const env = on
      ? await agentEnvironment(
          path.join(files, "client"),
          ctx.plugin.dataDir,
          await port("clientPort", 6971),
        )
      : null;
    await can.setEnvironment(env);
    ctx.log.info(on ? "new agents' browsers use workers" : "agents' browsers stay here");
  };
  let changingAgents = Promise.resolve();
  const updateAgents = () =>
    (changingAgents = changingAgents.then(setAgentBrowsers).catch((e: Error) => {
      agentNote = `Agents' browsers: ${e.message}`;
      ctx.log.warn(agentNote);
      refreshSoon();
    }));
  await updateAgents();

  let github: Github | null = null;
  let githubStop: AbortController | null = null;
  const githubToken = async () => {
    const own = String((await ctx.settings.get("githubToken")) ?? "").trim();
    if (own) return own;
    try {
      const { stdout } = await promisify(execFile)("gh", ["auth", "token"], { timeout: 10_000 });
      return stdout.trim();
    } catch {
      throw new Error("set a GitHub token in the settings, or sign in with gh on this host");
    }
  };
  let badRepos = "";
  const startGithub = async () => {
    githubStop?.abort();
    githubStop = github = null;
    listed = [];
    const { repos, bad } = parseRepos(String((await ctx.settings.get("githubRepos")) ?? ""));
    listed = repos.map((r) => r.name);
    update(computers);
    badRepos = bad.length > 0 ? `not a repository: ${bad.join(", ")}` : "";
    if (repos.length === 0 || ctx.signal.aborted || unsupported) return refreshSoon();
    const script = (name: string) => readFile(path.join(files, "client", "github", name), "utf8");
    const stop = (githubStop = new AbortController());
    github = new Github({
      repos,
      runners: new Runners({
        id: GITHUB,
        name: "GitHub Actions",
        dataDir: ctx.plugin.dataDir,
        workersDir: ctx.plugin.dataDir,
      }),
      file: path.join(ctx.plugin.dataDir, "github-runners.json"),
      scripts: { start: await script("start.cjs"), hook: await script("hook.cjs") },
      tools: Object.keys(CATALOGUE.windows),
      token: githubToken,
      log: (message) => ctx.log.info(message),
      onChange: refreshSoon,
    });
    void github.run(stop.signal);
  };
  let changing = Promise.resolve();
  const restartGithub = () =>
    (changing = changing.then(startGithub).catch((e) => ctx.log.warn(`GitHub: ${e}`)));
  await restartGithub();

  const { workspaces } = ctx;
  if (workspaces && !unsupported) {
    const found = (offers = new CiOffers({
      projects: () => workspaces.listProjects(),
      token: githubToken,
      file: path.join(ctx.plugin.dataDir, "ci-declined.json"),
    }));
    await found.load();
    const look = () =>
      found.look().then(
        () => update(computers),
        (e: Error) => ctx.log.info(`no repositories to offer: ${e.message}`),
      );
    void look();
    const timer = setInterval(look, OFFERS_MS);
    ctx.signal.addEventListener("abort", () => clearInterval(timer));
  }

  ctx.settings.onChange((k) => {
    if (k === "port" || k === "clientPort") void start();
    if (k === "agentBrowsers" || k === "clientPort") void updateAgents();
    if (k === "githubRepos") void restartGithub();
    if (k === "ciAllow")
      void ctx.settings
        .get("ciAllow")
        .then((v) => hub?.send("ci-allow", String(v ?? "")))
        .catch((e: Error) =>
          ctx.ui.notify(`Private addresses for CI jobs: ${e.message}`, "warning"),
        );
  });
  ctx.signal.addEventListener("abort", () => {
    if (refresh) clearTimeout(refresh);
    githubStop?.abort();
    toolbox.stop();
    offer.stop();
    void history.stop();
    void jobs.stop();
    hub?.stop();
  });

  const person = (context: PluginRpcContext) => {
    if (context.agentId) throw new Error("Only a person can do this, in Frogg.");
  };
  const decide = async (cmd: Command, code: unknown, context: PluginRpcContext) => {
    person(context);
    if (!hub) throw new Error("Frogg Workers isn't running on this host.");
    await hub.send(cmd, String(code ?? ""));
    return { ok: true };
  };
  const answers: Record<string, Command> = {
    "workers.approve": "approve",
    "workers.reject": "reject",
    "workers.remove": "remove",
    "workers.update": "update",
    "workers.sandbox-on": "sandbox-on",
    "workers.sandbox-off": "sandbox-off",
    "ci.allow": "provider-allow",
    "ci.block": "provider-block",
    "ci.remove": "provider-remove",
    "ci.cancel": "cancel-job",
  };
  for (const [method, cmd] of Object.entries(answers))
    ctx.rpc.handle(method, async (params, context: PluginRpcContext) => {
      const code = (params as { code?: unknown } | null)?.code;
      const before = computers.find((c) => c.code === code)?.version;
      const done = await decide(cmd, code, context);
      if (cmd === "update" && before) asked.set(String(code), before);
      return done;
    });
  ctx.rpc.handle("workers.settings", async (params, context: PluginRpcContext) => {
    person(context);
    const { code, values } = (params as { code?: unknown; values?: unknown } | null) ?? {};
    if (!hub) throw new Error("Frogg Workers isn't running on this host.");
    const worker = String(code ?? "");
    const of = computers.find((c) => c.code === worker);
    const { host, pc } = splitValues(of, (values ?? {}) as Record<string, unknown>);
    // The PC first: it can say no, and then nothing was saved.
    if (Object.keys(pc).length > 0) await hub.send("own-settings", worker, pc);
    await hub.send("settings", worker, host);
    return { ok: true };
  });
  const offered = (params: unknown): string => {
    const repo = (params as { repo?: unknown } | null)?.repo;
    const known = offers?.found.find((r) => r === repo);
    if (!known) throw new Error("That repository isn't one of this host's projects.");
    return known;
  };
  ctx.rpc.handle("ci.repo-add", async (params, context: PluginRpcContext) => {
    person(context);
    const repo = offered(params);
    if (fresh([repo], listed).length === 0) return { ok: true };
    const now = String((await ctx.settings.get("githubRepos")) ?? "").trim();
    // Not yet known: allowed when it introduces itself. Blocked stays blocked.
    const state = ci.providers.find((p) => p.id === GITHUB)?.state;
    allowGithub = !state;
    await ctx.settings.set("githubRepos", `${now} ${repo}`.trim());
    if (state === "waiting") await hub?.send("provider-allow", GITHUB);
    return { ok: true };
  });
  ctx.rpc.handle("ci.repo-decline", async (params, context: PluginRpcContext) => {
    person(context);
    await offers?.decline(offered(params));
    update(computers);
    return { ok: true };
  });
  const githubNote = () => {
    // Until then its badge says it.
    const allowed = ci.providers.some((p) => p.id === GITHUB && p.state === "allowed");
    return [badRepos, allowed && github?.problem].filter(Boolean).join("; ");
  };
  ctx.rpc.handle("panel.ci.render", () => ({
    kind: "list",
    items: [
      ...ciItems(ci, { [GITHUB]: githubNote() }),
      ...offerItems(fresh(offers?.found ?? [], listed)),
    ],
    emptyText: problem ? `Not running: ${problem}` : badRepos || CI_EMPTY,
  }));
  ctx.rpc.handle("panel.ci-answer.render", () => ciForm(ci));
  ctx.rpc.handle("panel.ci-answer.submit", (params, context: PluginRpcContext) => {
    const { provider, answer } =
      (params as { values?: { provider?: unknown; answer?: unknown } } | null)?.values ?? {};
    const cmd = answers[`ci.${answer}`];
    if (!cmd || cmd === "cancel-job") throw new Error("Choose an answer.");
    return decide(cmd, provider, context);
  });
  const change = async (action: unknown, name: unknown, context: PluginRpcContext) => {
    person(context);
    if (unsupported) throw new Error(`Not running: ${unsupported}.`);
    if (action === "add") await toolbox.add(String(name ?? ""));
    else if (action === "remove") await toolbox.remove(String(name ?? ""));
    else throw new Error("Choose what to do.");
    return { ok: true };
  };
  for (const action of ["add", "remove"])
    ctx.rpc.handle(`tools.${action}`, (params, context: PluginRpcContext) =>
      change(action, (params as { name?: unknown } | null)?.name, context),
    );
  ctx.rpc.handle("tools.accept", async (params, context: PluginRpcContext) => {
    person(context);
    await toolbox.accept(String((params as { terms?: unknown } | null)?.terms ?? ""));
    return { ok: true };
  });
  ctx.rpc.handle("panel.tools.render", async () => ({
    kind: "list",
    items: toolItems(await toolbox.list()),
  }));
  ctx.rpc.handle("workers.status", () => ({
    message: problem ? `Not running: ${problem}` : summary(computers),
  }));
  ctx.rpc.handle("panel.workers.render", () => {
    drawn = Date.now();
    return {
      kind: "list",
      items: [
        ...(agentNote ? [{ id: "agents", title: "Agents' browsers", subtitle: agentNote }] : []),
        ...panelItems(
          computers,
          offer.version ?? undefined,
          (code) => history.of(code),
          (code) => jobs.of(code),
          (on) => offer.feed.release?.packages.find((p) => p.platform.startsWith(`${on}-`))?.bytes,
        ),
      ],
      emptyText: problem ? `Not running: ${problem}` : "No workers yet. See Install.",
    };
  });
  const address = async () =>
    reach(
      String((await ctx.settings.get("address")) ?? ""),
      await port("port", 6970),
      lanAddress(),
    );
  ctx.rpc.handle("panel.download.render", async () => {
    if (!unsupported) offer.feed.look();
    return {
      kind: "list",
      items: problem ? [] : downloadItems((await address()).url, await offer.state()),
      emptyText: `Not running: ${problem}`,
    };
  });
  ctx.rpc.handle("worker.check", async (_, context: PluginRpcContext) => {
    person(context);
    if (unsupported) throw new Error(`Not running: ${unsupported}.`);
    await offer.feed.check();
    return { ok: true };
  });
  ctx.rpc.handle("worker.get", async (params, context: PluginRpcContext) => {
    person(context);
    if (unsupported) throw new Error(`Not running: ${unsupported}.`);
    await offer.get(String((params as { platform?: unknown } | null)?.platform ?? ""));
    return { ok: true };
  });
  ctx.rpc.handle("workers.pair-code", async (_, context: PluginRpcContext) => {
    person(context);
    if (!hub) throw new Error("Frogg Workers isn't running on this host.");
    const text = await hub.send("pair-code", "");
    if (!text) throw new Error("Frogg Workers made no code. Try again.");
    pairing = { text, until: new Date(Date.now() + CODE_MS) };
    ctx.ui.refreshPanel("pair");
    return { ok: true };
  });
  ctx.rpc.handle("panel.pair.render", async (_, context: PluginRpcContext) => {
    if (pairing && pairing.until.getTime() <= Date.now()) pairing = null;
    // The code lets a computer in, so it is for people only.
    const visible = context?.agentId ? null : pairing;
    return {
      kind: "list",
      items: problem ? [] : pairItems((await address()).typed, visible),
      emptyText: `Not running: ${problem}`,
    };
  });
  ctx.rpc.handle("panel.add.render", async () => ({
    kind: "markdown",
    markdown: key
      ? addGuide(`frogg-worker://${(await address()).link}/${key}`, (await address()).web)
      : `Not running: ${problem ?? "starting"}`,
  }));
  ctx.rpc.handle("tool.browser_worker", async () =>
    browserHelp(
      computers,
      `ws://127.0.0.1:${await port("clientPort", 6971)}/`,
      PLAYWRIGHT_VERSIONS,
      path.join(files, "client", "browser.cjs"),
    ),
  );
  ctx.rpc.handle("tool.build_worker", async () =>
    buildHelp(computers, program, await port("clientPort", 6971)),
  );
}
