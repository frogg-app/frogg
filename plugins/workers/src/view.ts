// What the panels, notices and agent tool say. Pure, so it is tested without a hub.
import type { PluginNotice } from "@frogg/plugin-api";
import type { Job } from "../client/runners.mjs";
import type { Terms } from "./catalogue.ts";
import type { Accepted, ToolState } from "./toolbox.ts";

export interface Computer {
  code: string;
  name: string;
  os: string;
  version: string;
  state: "waiting" | "approved" | "rejected";
  connected: boolean;
  /** Browsers it accepts now; 0 while paused. */
  slots: number;
  jobs: number;
  /** Its owner lets it run builds, and it isn't paused. Missing from older hubs. */
  builds?: boolean;
  /** It runs one now; it takes one at a time. */
  building?: boolean;
  /** Its owner lets it run CI jobs, and it isn't paused. Missing from older hubs. */
  ci?: boolean;
  /** It runs one now, and nothing else beside it. */
  ciJob?: boolean;
  /** Its own reason for the current limit, e.g. "PC is in use". */
  why: string;
  /** While working: CPU use of the whole PC, of the sandbox (255 when unknown) and the limit. */
  load?: [number, number, number] | null;
  /** How busy the PC is. Missing from older workers. */
  usage?: Usage | null;
}

export interface Usage {
  /** Percent, like `gpu`, which is null without a card that can be measured. */
  cpu: number;
  gpu: number | null;
  /** Used and all, in MB. */
  memory: [number, number] | null;
  disk: [number, number] | null;
}

/** A plugin, or this one, that brings jobs from a CI system. */
export interface Provider {
  id: string;
  name: string;
  state: "waiting" | "allowed" | "blocked";
}

export interface Ci {
  providers: Provider[];
  /** The latest, newest first. */
  jobs: Job[];
}

export interface Download {
  file: string;
  bytes: number;
}

const SYSTEMS: Record<string, string> = { windows: "Windows", macos: "macOS", linux: "Linux" };
/** Leaves room under the host's limit of 5 for the "and more" notice. */
const MAX_NOTICES = 4;

export const label = (c: Computer): string => c.name || "Unnamed worker";
const system = (c: Computer): string => SYSTEMS[c.os] ?? c.os;

export function status(c: Computer): string {
  if (c.state === "waiting") return "Waiting for you";
  if (c.state === "rejected") return "Declined";
  if (!c.connected) return "Offline";
  const work = [
    c.jobs > 0 && (c.jobs === 1 ? "1 browser" : `${c.jobs} browsers`),
    c.building && "1 build",
    c.ciJob && "1 CI job",
  ].filter(Boolean);
  if (work.length > 0) return work.join(", ");
  return c.slots > 0 ? "Ready" : "Paused";
}

const gb = (mb: number): string => {
  const n = mb / 1024;
  return n < 1000 ? `${Math.round(n)} GB` : `${(n / 1024).toFixed(1)} TB`;
};

/** A busy CPU is the point of a worker. Full memory or a full disk is a problem. */
function fullness(percent: number): string {
  if (percent >= 95) return "bad";
  return percent >= 85 ? "warn" : "info";
}

/** A bar each for the CPU, graphics card, memory and disk, as far as they are known. */
export function meters(c: Computer) {
  const u = c.usage;
  if (!u) return [];
  const [, worker, limit] = c.load ?? [0, 255, 0];
  const space = (name: string, [used, all]: [number, number]) => {
    const percent = Math.round((100 * used) / all);
    return { label: name, percent, tone: fullness(percent), text: `${gb(used)} of ${gb(all)}` };
  };
  const busy = (name: string, percent: number) => ({
    label: name,
    percent,
    tone: "info",
    text: `${percent}%`,
  });
  return [
    {
      ...busy("CPU", u.cpu),
      ...(worker === 255 ? {} : { detail: `Jobs use ${worker}% of ${limit}% allowed` }),
    },
    ...(u.gpu === null ? [] : [busy("GPU", u.gpu)]),
    ...(u.memory ? [space("RAM", u.memory)] : []),
    ...(u.disk ? [space("Disk", u.disk)] : []),
  ];
}

/** Whether two lists differ only in how busy the computers are. */
export function sameButUsage(a: Computer[], b: Computer[]): boolean {
  const rest = (all: Computer[]) =>
    JSON.stringify(all, (key, value) => (key === "usage" || key === "load" ? undefined : value));
  return rest(a) === rest(b);
}

const RANK = { waiting: 0, approved: 1, rejected: 2 };

/** Whether `a` is an older x.y.z than `b`. */
function older(a: string, b: string): boolean {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  const i = y.findIndex((n, k) => n !== x[k]);
  return i >= 0 && (x[i] ?? 0) < y[i];
}

export function panelItems(all: Computer[], latest = "0.0.0") {
  const sorted = [...all].sort(
    (a, b) => RANK[a.state] - RANK[b.state] || label(a).localeCompare(label(b)),
  );
  return sorted.map((c) => {
    const params = { code: c.code };
    const approve = { label: "Approve", method: "workers.approve", params };
    const remove = {
      label: "Remove",
      method: "workers.remove",
      params,
      confirm: "Press again to remove",
    };
    const actions = {
      waiting: [approve, { label: "Reject", method: "workers.reject", params }],
      approved: [remove],
      rejected: [approve],
    }[c.state];
    const live = c.state === "approved" && c.connected;
    const detail = live && c.why ? c.why : null;
    const [, worker, limit] = c.load ?? [0, 255, 0];
    const cpu = live && !c.usage && worker !== 255 ? `CPU ${worker}% of ${limit}% allowed` : null;
    return {
      id: c.code,
      title: label(c),
      subtitle: [
        system(c),
        `code ${c.code}`,
        detail,
        live && c.builds && "takes builds",
        live && c.ci && "takes CI jobs",
        cpu,
        live && older(c.version, latest) ? `update to ${latest} under Install` : null,
      ]
        .filter(Boolean)
        .join(" · "),
      badge: status(c),
      actions,
      meters: live && c.usage ? meters(c) : undefined,
    };
  });
}

/** One notice per computer waiting, by code. */
export function notices(all: Computer[]): Map<string, PluginNotice> {
  const waiting = all.filter((c) => c.state === "waiting");
  const out = new Map<string, PluginNotice>();
  for (const c of waiting.slice(0, MAX_NOTICES)) {
    const params = { code: c.code };
    out.set(c.code, {
      title: `${label(c)} wants to join as a worker`,
      detail: `Approve it only if that computer shows the code ${c.code}.`,
      actions: [
        { label: "Approve", method: "workers.approve", params },
        { label: "Reject", method: "workers.reject", params },
      ],
    });
  }
  const more = waiting.length - out.size;
  if (more > 0) {
    out.set("more", {
      title: `${more} more waiting to join as workers`,
      detail: "See Plugins, Frogg Workers, Workers.",
    });
  }
  return out;
}

/** Providers waiting for an answer, as far as there is room beside `others` notices. */
export function providerNotices(ci: Ci, others: number): Map<string, PluginNotice> {
  const waiting = ci.providers.filter((p) => p.state === "waiting");
  const out = new Map<string, PluginNotice>();
  for (const p of waiting.slice(0, Math.max(0, MAX_NOTICES + 1 - others))) {
    const params = { code: p.id };
    out.set(`ci:${p.id}`, {
      title: `${p.name} wants to run CI jobs`,
      detail: `On the workers lent to this host, in a fresh sandbox each time. Its ID is ${p.id}.`,
      actions: [
        { label: "Allow", method: "ci.allow", params },
        { label: "Block", method: "ci.block", params },
      ],
    });
  }
  return out;
}

const REASONS: Record<string, string> = {
  cancelled: "Cancelled",
  "time-limit": "Over its time limit",
  "stopped-by-job": "Stopped",
  "worker-stopped": "Stopped by the worker",
  "worker-lost": "Worker disconnected",
  refused: "Turned down",
  failed: "Didn't start",
  "no-worker": "No free worker",
};

export function jobState(j: Job): string {
  if (j.state === "queued") return "Waiting";
  if (j.state === "starting") return "Starting";
  if (j.state === "running") return "Running";
  if (j.reason === "exited") return j.exitCode === 0 ? "Done" : `Ended with ${j.exitCode}`;
  return REASONS[j.reason ?? ""] ?? "Ended";
}

function took(j: Job): string | null {
  if (!j.started || !j.ended) return null;
  const s = Math.round((j.ended - j.started) / 1000);
  return s < 60 ? `${s} s` : `${Math.round(s / 60)} min`;
}

/** Providers, then the latest jobs. `notes` are what a provider itself has to say, by ID. */
export function ciItems(ci: Ci, notes: Record<string, string> = {}) {
  const providers = ci.providers.map((p) => {
    const params = { code: p.id };
    const button = (text: string, what: string, confirm?: string) => ({
      label: text,
      method: `ci.${what}`,
      params,
      ...(confirm ? { confirm } : {}),
    });
    const allow = button("Allow", "allow");
    const forget = button("Remove", "remove", "Press again to remove");
    const actions = {
      waiting: [allow, button("Block", "block")],
      allowed: [button("Block", "block", "Press again to stop its jobs"), forget],
      blocked: [allow, forget],
    }[p.state];
    const live = ci.jobs.filter((j) => j.provider === p.id && j.state !== "ended").length;
    return {
      id: p.id,
      title: p.name,
      subtitle: [p.id, notes[p.id], live > 0 && `${live} open`].filter(Boolean).join(" · "),
      badge: { waiting: "Waiting for you", allowed: "Allowed", blocked: "Blocked" }[p.state],
      actions,
    };
  });
  const names = new Map(ci.providers.map((p) => [p.id, p.name]));
  const jobs = ci.jobs.slice(0, 10).map((j) => ({
    id: j.id,
    title: j.label,
    subtitle: [names.get(j.provider) ?? j.provider, j.worker, took(j), j.detail]
      .filter(Boolean)
      .join(" · "),
    badge: jobState(j),
    actions:
      j.state === "ended"
        ? []
        : [
            {
              label: "Cancel",
              method: "ci.cancel",
              params: { code: j.id },
              confirm: "Press again to cancel",
            },
          ],
  }));
  return [...providers, ...jobs];
}

export const CI_EMPTY =
  "No CI system is connected. List GitHub repositories in Settings, or add a plugin for another one. The computer's owner also has to turn on CI jobs in Frogg Worker.";

/** The same answers as a form, for apps that don't show buttons in a list. */
export function ciForm(ci: Ci) {
  if (ci.providers.length === 0) return { kind: "markdown", markdown: CI_EMPTY };
  const first = ci.providers.find((p) => p.state === "waiting") ?? ci.providers[0];
  const words = { waiting: "waiting", allowed: "allowed", blocked: "blocked" };
  return {
    kind: "form",
    fields: [
      {
        key: "provider",
        title: "CI system",
        type: "select",
        default: first.id,
        options: ci.providers.map((p) => ({
          value: p.id,
          label: `${p.name} (${p.id}, ${words[p.state]})`,
        })),
      },
      {
        key: "answer",
        title: "May it run jobs?",
        type: "select",
        default: "allow",
        options: [
          { value: "allow", label: "Allow" },
          { value: "block", label: "Block and stop its jobs" },
          { value: "remove", label: "Remove from the list" },
        ],
      },
    ],
    submitLabel: "Save",
  };
}

export function summary(all: Computer[]): string {
  const approved = all.filter((c) => c.state === "approved");
  if (approved.length === 0) return "No workers added yet.";
  return approved.map((c) => `${label(c)}: ${status(c).toLowerCase()}`).join(", ");
}

/** The download as a row with a button. */
export function downloadItems(base: string, version: string, downloads: Download[]) {
  return downloads.map((d) => {
    const made = Object.entries(SYSTEMS).find(([k]) => d.file.includes(k))?.[1] ?? d.file;
    return {
      id: d.file,
      title: `Download for ${made}`,
      subtitle: `Version ${version} · ${Math.round(d.bytes / 1e6)} MB zip`,
      url: `${base}/download/${d.file}`,
    };
  });
}

/** Apps that can install the worker themselves look for the pairing link in this text. */
export function addGuide(link: string): string {
  return [
    "On the computer you want to lend, with Windows 11 Pro:",
    [
      "1. Download Frogg Worker below, extract the zip to a folder you'll keep, and run **frogg-worker.exe**.",
      "2. Copy this link, then press **Pair** in Frogg Worker:",
    ].join("\n"),
    `\`\`\`\n${link}\n\`\`\``,
    "Frogg Worker sets up the rest, and Frogg asks you to approve the computer.",
    "**To update:** quit Frogg Worker, extract the new zip over the old folder and run it again. Nothing to pair.",
  ].join("\n\n");
}

export function browserHelp(all: Computer[], url: string, versions: string[], addon: string) {
  const free = all.filter((c) => c.state === "approved" && c.slots > c.jobs);
  const known = versions.join(" or ");
  return {
    available: free.length > 0,
    computers: summary(all),
    playwrightVersions: versions,
    easiest: `NODE_OPTIONS='--require="${addon}"' FROGG_BROWSER_URL=${url} node your-script.mjs`,
    connect: `chromium.connect("${url}", { exposeNetwork: "<loopback>", headers: { "x-playwright-launch-options": JSON.stringify({ channel: "chromium" }) } })`,
    notes: [
      "The easiest way needs no change to the script, and uses a browser on this host when no worker is free. When NODE_OPTIONS already names browser.cjs, scripts do this by themselves.",
      "FROGG_BROWSER=local keeps a script's browser on this host.",
      `The project's Playwright must be ${known}: client and browser versions have to match.`,
      "Add --frogg-worker-gpu to the launch args to draw with the worker's graphics card, even when other args ask for software drawing. A browser on this host ignores it.",
      "With connect, exposeNetwork lets pages load dev servers on this host's localhost.",
      "With connect, when nothing is available, launch a browser on this host as usual.",
      "Save downloads and videos with saveAs(): their path() is on the other computer.",
      "Fonts and rendering are those of the other computer, so don't compare screenshots made on Linux.",
    ],
  };
}

export function buildHelp(all: Computer[], program: string, clientPort: number) {
  const port = clientPort === 6971 ? "" : `FROGG_WORKERS_CLIENT_PORT=${clientPort} `;
  const taking = all.filter((c) => c.state === "approved" && c.builds);
  return {
    available: taking.some((c) => !c.building && !c.ciJob),
    computers: summary(all),
    run: `${port}${program} run --in <folder> --out <path> -- cargo build --release --target wasm32-unknown-unknown`,
    toolchains: `${program} toolchain list`,
    notes: [
      "Runs the command in a sandbox on the other computer, with the project's tracked and new files. Ignored files and secrets are not sent.",
      "Good for cargo build, clippy and test --no-run. With a Windows computer, use it for output that doesn't depend on the system, such as wasm32.",
      "The sandbox has no network. Crates come from Cargo.lock, crates.io only. Crates that compile C don't build.",
      "--out brings back a file or folder below --in, and can be repeated. Nothing else comes back.",
      "--only <path> sends just part of the project, which is faster in a big repository.",
      "Exit code 75 means no computer ran it: run the command on this host instead.",
      taking.length === 0
        ? "No computer takes builds now. Only its owner can allow them, in Frogg Worker's window on that computer."
        : "One build at a time per computer.",
    ],
  };
}

const size = (mb: number): string => (mb < 1000 ? `${mb} MB` : `${(mb / 1000).toFixed(1)} GB`);

function toolBadge(t: ToolState): string {
  if (t.adding !== undefined) return t.adding === null ? "Waiting" : `Installing, ${t.adding}%`;
  if (t.problem) return "Failed";
  if (t.have) return t.have === t.tool.version ? "Installed" : "Update";
  return t.asks ? "Accept terms" : "Not installed";
}

/** The badge's colour, in apps that show one. */
function toolTone(t: ToolState) {
  if (t.adding !== undefined) return "info";
  if (t.problem) return "bad";
  if (t.have) return t.have === t.tool.version ? "good" : "info";
  return t.asks ? "warn" : "neutral";
}

/** What a person should know before adding a tool: its size, licence and terms, with links. */
function toolDetail({ tool, have, asks, problem }: ToolState): string {
  const { licence, terms } = tool;
  return [
    problem && `**Could not add it:** ${problem}`,
    [
      `- Version: ${tool.version}${have && have !== tool.version ? ` (${have} is here now)` : ""}`,
      `- Download: ${size(tool.mb)}, from its maker`,
      `- Licence: [${licence.name}](${licence.url})`,
      terms && `- Terms: [${terms.title}](${terms.url}), from ${terms.by}`,
    ]
      .filter(Boolean)
      .join("\n"),
    asks && `Read ${terms?.by}'s terms before you accept them. Nothing is downloaded until then.`,
    terms && !asks && `You have accepted ${terms.by}'s terms.`,
  ]
    .filter(Boolean)
    .join("\n\n");
}

function toolActions({ name, tool, have, asks, adding }: ToolState) {
  if (adding !== undefined) return [];
  const params = { name };
  const again = have === tool.version ? "Reinstall" : "Update";
  return [
    // Accepting is an answer of its own. Installing is offered once it is given.
    asks && tool.terms
      ? {
          label: `Accept ${tool.terms.by}'s terms`,
          method: "tools.accept",
          params: { terms: tool.terms.id },
        }
      : { label: have ? again : "Install", method: "tools.add", params },
    ...(have
      ? [{ label: "Remove", method: "tools.remove", params, confirm: "Press again to remove" }]
      : []),
  ];
}

/** What can be added for sandboxes, those already here first. Each opens to its details. */
export function toolItems(all: ToolState[]) {
  const sorted = [...all].sort((a, b) => Number(b.have !== null) - Number(a.have !== null));
  return sorted.map((t) => ({
    id: t.name,
    title: t.tool.title,
    subtitle: [
      t.name,
      t.tool.what,
      size(t.tool.mb),
      t.tool.licence.name,
      t.problem,
      t.asks && `accept ${t.tool.terms?.by}'s terms to add it`,
    ]
      .filter(Boolean)
      .join(" · "),
    badge: toolBadge(t),
    tone: toolTone(t),
    detail: toolDetail(t),
    actions: toolActions(t),
  }));
}

/** Adds or removes one tool, for apps that don't show buttons in a list. */
export function toolForm(all: ToolState[]) {
  const first = all.find((t) => !t.have && !t.asks) ?? all[0];
  return {
    kind: "form",
    fields: [
      {
        key: "name",
        title: "Tool",
        type: "select",
        default: first?.name,
        options: all.map((t) => ({
          value: t.name,
          label: `${t.tool.title} (${size(t.tool.mb)}, ${toolBadge(t).toLowerCase()})`,
        })),
      },
      {
        key: "action",
        title: "What to do",
        type: "select",
        default: "add",
        options: [
          { value: "add", label: "Add or update" },
          { value: "remove", label: "Remove" },
        ],
      },
    ],
    submitLabel: "Go",
  };
}

/** One switch for each set of terms, off until a person turns it on. */
export function termsForm(all: { terms: Terms; tools: string[] }[], accepted: Accepted[]) {
  const when = new Map(accepted.map((a) => [a.id, a.at.slice(0, 10)]));
  return {
    kind: "form",
    fields: all.map(({ terms, tools }) => ({
      key: terms.id,
      title: `I have read and accept ${terms.by}'s terms for ${tools.join(" and ")}`,
      type: "boolean",
      default: false,
      description: `${terms.title}: ${terms.url}${when.has(terms.id) ? ` (accepted ${when.get(terms.id)})` : ""}`,
    })),
    values: Object.fromEntries(all.map(({ terms }) => [terms.id, when.has(terms.id)])),
    submitLabel: "Accept",
  };
}

/** Every licence with its link, since a list can't show one. */
export function licencesText(all: ToolState[]): string {
  const row = ({ tool }: ToolState) => {
    const { licence, terms } = tool;
    const must = terms ? ` **You have to accept [${terms.by}'s terms](${terms.url}) first.**` : "";
    return `- ${tool.title}: [${licence.name}](${licence.url}).${must}`;
  };
  return [
    "This host downloads each tool from its maker and checks it. The packs stay on this host and the computers it uses. Each tool keeps its own licence:",
    all.map(row).join("\n"),
    "Visual Studio's compiler, the Windows SDK, CUDA, Unity, Unreal Engine, Xcode and Docker can't be added.",
  ].join("\n\n");
}
