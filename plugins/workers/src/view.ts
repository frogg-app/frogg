// What the panels, notices and agent tool say. Pure, so it is tested without a hub.
import type { PluginNotice } from "@frogg/plugin-api";
import type { Job } from "../client/runners.mjs";
import type { Sent } from "./history.ts";
import type { WorkerJob } from "./jobs.ts";
import { open, ownFields, ownNote, ownValues, type Own } from "./own-settings.ts";
import type { ToolState } from "./toolbox.ts";
import type { OfferState } from "./worker-app.ts";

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
  /** Its owner turned the sandbox off, so jobs run on the PC itself. Missing from older hubs. */
  unsandboxed?: boolean;
  /** Its own reason for the current limit, e.g. "PC is in use". */
  why: string;
  /** While working: CPU use of the whole PC, of the sandbox (255 when unknown) and the limit. */
  load?: [number, number, number] | null;
  /** How busy the PC is. Missing from older workers. */
  usage?: Usage | null;
  /** It can be asked to update now, and how that goes, once it was asked. Missing from older hubs. */
  canUpdate?: boolean;
  update?: string | null;
  /** The name it gives itself; `name` is the one set here, if any. */
  pcName?: string;
  settings?: Settings;
  /** What its owner allows now. `slots`, `builds` and `ci` are what is left after the settings. */
  /** Whether it can run without a sandbox, and whether its owner lets Frogg turn it off. */
  sandbox?: { known: boolean; mayTurnOff: boolean };
  /** Its own settings, as it last said them. Missing from older hubs. */
  own?: Own;
  offers?: { slots: number; builds: boolean; ci: boolean };
}

/** What a person set for a worker on this host. It only narrows what its owner allows. */
export interface Settings {
  name: string;
  paused: boolean;
  browsers: boolean;
  builds: boolean;
  ci: boolean;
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
  sha?: string;
  /** Unknown for a zip that came with the plugin. */
  version?: string;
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
  if (c.settings?.paused) return "Paused here";
  return (c.offers?.slots ?? c.slots) > 0 ? "Ready" : "Paused";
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

/** What changes every few seconds. */
const VOLATILE = new Set(["usage", "load", "update"]);

/** Whether two lists differ only in how busy the computers are, or how far an update is. */
export function sameButUsage(a: Computer[], b: Computer[]): boolean {
  const rest = (all: Computer[]) =>
    JSON.stringify(all, (key, value) => (VOLATILE.has(key) ? undefined : value));
  return rest(a) === rest(b);
}

const RANK = { waiting: 0, approved: 1, rejected: 2 };

/** Whether `a` is an older x.y.z than `b`. */
export function older(a: string, b: string): boolean {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  const i = y.findIndex((n, k) => n !== x[k]);
  return i >= 0 && (x[i] ?? 0) < y[i];
}

/** A line of the jobs a worker was sent. Apps that don't draw lines leave it out. */
function sentLine(sent: Sent) {
  const all = sent.values.reduce((a, b) => a + b, 0);
  return {
    label: "Jobs",
    ...sent,
    text: `${all} in the last 24 hours`,
    detail: "Jobs sent to this worker, per half hour",
    tone: "info",
  };
}

/** What a worker says when its update ended without one. Anything else means that it is on its way. */
const ENDED = /^(Could not|Up to date|Updates are turned off)/;

/** Whether a worker with an older version is getting the new one. */
const isUpdating = (c: Computer): boolean => !!c.update && !ENDED.test(c.update);

/** A bar for an update on its way. `bytes` is what it downloads, for workers that don't say how far they are. */
function updateMeter(c: Computer, latest: string, bytes?: number) {
  const said = c.update ?? "";
  const meter = { label: `Updating to ${latest}`, tone: "info", wide: true };
  const mb = /^Downloading .*\((\d+) of (\d+) MB\)$/.exec(said);
  if (mb) {
    const percent = Math.min(100, Math.floor((100 * Number(mb[1])) / Math.max(1, Number(mb[2]))));
    return { ...meter, percent, text: `${mb[1]} of ${mb[2]} MB · ${percent}%` };
  }
  // Downloaded, and waiting for its jobs.
  if (said === "Updates once its jobs end")
    return { ...meter, percent: 100, text: "Starts once its jobs end" };
  const size = bytes ? ` ${Math.floor(bytes / 1e6)} MB` : "";
  const text = said === "Getting the update" ? `Downloading${size}` : said;
  return { ...meter, percent: 0, busy: true, text };
}

/** What to say about a newer version; `latest` when it has an older one. */
function updateNote(c: Computer, latest: string | null): string | null {
  // The button or the bar says it.
  if (!latest || isUpdating(c)) return null;
  if (c.update) return c.update;
  if (c.canUpdate) return null;
  // Those that can't be asked still look by themselves, since 0.8.3.
  if (!older(c.version, "0.8.3")) return `updates itself to ${latest} within 6 hours`;
  return `update to ${latest} under Install`;
}

/** The code that is on show, or a button that makes one. */
export function pairItems(host: string, code: { text: string; until: Date } | null) {
  const make = (text: string) => ({ label: text, method: "workers.pair-code" });
  if (!code)
    return [
      {
        id: "pair",
        title: "Pair a PC",
        subtitle: "Shows an address and a short code to type in Frogg Worker on that PC",
        actions: [make("Get a pairing code")],
      },
    ];
  const time = code.until.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });
  return [
    { id: "pair-address", title: host, subtitle: "Address" },
    {
      id: "pair-code",
      title: code.text,
      subtitle: `Code. It lets one PC in, until ${time} on this host's clock`,
      actions: [make("New code")],
    },
  ];
}

const KINDS = { browser: "Browser", build: "Build", ci: "CI job" };
/** As many as are worth scrolling through. */
const MAX_JOBS = 50;

/** A worker's jobs as rows, in the order given. */
export function jobRows(all: WorkerJob[]) {
  return all.slice(0, MAX_JOBS).map((j) => {
    const kind = KINDS[j.kind ?? "browser"];
    let [badge, tone] = ["Running", "info"];
    if (j.ended) [badge, tone] = j.ok === false ? ["Failed", "bad"] : ["Done", "good"];
    return {
      id: j.id,
      title: j.title || kind,
      subtitle: [j.title && kind, j.source, j.agent && "by an agent", j.ok === false && j.result]
        .filter(Boolean)
        .join(" · "),
      badge,
      tone,
      start: j.started,
      end: j.ended,
      actions:
        j.run && !j.ended
          ? [
              {
                label: "Cancel",
                method: "ci.cancel",
                params: { code: j.run },
                confirm: "Press again to cancel",
              },
            ]
          : undefined,
    };
  });
}

function sandboxNote(c: Computer): string {
  if (c.unsandboxed) return "off. Jobs run on the PC itself, as its owner";
  if (!c.connected) return "on";
  if (c.sandbox?.known)
    return c.sandbox.mayTurnOff
      ? "on"
      : "on. To turn it off from here, first turn on **Let Frogg turn the sandbox off** in Frogg Worker on that PC";
  const since = c.os === "windows" ? "0.8.10" : "0.8.11";
  return `on. Turning it off from here needs a Frogg Worker newer than ${since}`;
}

/** Turns the sandbox on or off, where that can be done from here. */
function sandboxActions(c: Computer) {
  if (!c.connected || !c.sandbox?.known) return [];
  const params = { code: c.code };
  if (c.unsandboxed)
    return [
      {
        label: "Turn sandbox on",
        method: "workers.sandbox-on",
        params,
        confirm: "Ends its jobs. Press again",
      },
    ];
  if (!c.sandbox.mayTurnOff) return [];
  return [
    {
      label: "Turn sandbox off",
      method: "workers.sandbox-off",
      params,
      confirm: "Jobs get full access to that PC, and those it runs end. Press again",
    },
  ];
}

/** What a click on a worker shows: more about it, and what this host gives it. */
function dialog(c: Computer, jobs: WorkerJob[]) {
  const set = c.settings;
  if (c.state !== "approved" || !set) return undefined;
  const { slots, builds, ci } = c.offers ?? { slots: 0, builds: false, ci: false };
  const takes = [
    slots > 0 && (slots === 1 ? "1 browser" : `${slots} browsers at once`),
    builds && "builds",
    ci && "CI jobs",
  ].filter(Boolean);
  const lines = [
    `- **System:** ${system(c)}`,
    c.version && `- **Frogg Worker:** ${c.version}${c.connected ? "" : " when it was added"}`,
    set.name && c.pcName && `- **Name on the PC:** ${c.pcName}`,
    `- **Code:** \`${c.code}\``,
    c.connected && `- **Its owner allows now:** ${takes.join(", ") || "nothing"}`,
    c.connected && c.why && `- **Right now:** ${c.why}`,
    `- **Sandbox:** ${sandboxNote(c)}`,
    ownNote(c),
  ];
  // Headings only matter once there are fields of both.
  const group = open(c) ? { group: "What this host gives it" } : {};
  const kind = (key: string, title: string, allowed: boolean) => ({
    key,
    title,
    type: "boolean",
    ...group,
    ...(c.connected && !allowed
      ? {
          description: open(c)
            ? "That PC doesn't take these now. See below."
            : "Its owner doesn't allow these now, in Frogg Worker on that PC.",
        }
      : {}),
  });
  return {
    markdown: lines.filter(Boolean).join("\n"),
    fields: [
      {
        key: "name",
        title: "Name",
        type: "string",
        ...group,
        description: "Shown in Frogg. Empty: the PC's own name.",
      },
      {
        key: "paused",
        title: "Pause",
        type: "boolean",
        ...group,
        description: "It gets no new jobs from this host. Those it runs go on.",
      },
      // Whether there is room for one now says nothing about whether they are allowed.
      kind("browsers", "Browsers", true),
      kind("builds", "Builds", builds),
      kind("ci", "CI jobs", ci),
      ...ownFields(c),
    ],
    values: { ...set, ...ownValues(c) },
    actions: sandboxActions(c),
    method: "workers.settings",
    params: { code: c.code },
    rowsTitle: "Jobs",
    rowsEmpty: "No jobs in the last 7 days.",
    rows: jobRows(jobs),
  };
}

/** What it takes now, besides browsers. */
const taken = (c: Computer) => [
  c.builds && "takes builds",
  c.ci && "takes CI jobs",
  c.unsandboxed && "no sandbox",
];

/** The buttons of a worker, for the state it is in. */
function buttons(c: Computer, latest: string, outdated: boolean) {
  const params = { code: c.code };
  const approve = { label: "Approve", method: "workers.approve", params };
  const remove = {
    label: "Remove",
    method: "workers.remove",
    params,
    confirm: "Press again to remove",
  };
  return {
    waiting: [approve, { label: "Reject", method: "workers.reject", params }],
    approved: [
      ...(outdated && c.canUpdate && !isUpdating(c)
        ? [
            {
              label: c.update ? "Try again" : `Update to ${latest}`,
              method: "workers.update",
              params,
            },
          ]
        : []),
      remove,
    ],
    rejected: [approve],
  }[c.state];
}

/** The state in a word or two. An update shows while there is nothing else to say. */
function badgeOf(c: Computer, updating: boolean): string {
  const now = status(c);
  return updating && (now === "Ready" || now === "Paused") ? "Updating" : now;
}

export function panelItems(
  all: Computer[],
  latest = "0.0.0",
  sent?: (code: string) => Sent,
  jobs?: (code: string) => WorkerJob[],
  /** What a worker of this system downloads to update. */
  bytes?: (os: string) => number | undefined,
) {
  const sorted = [...all].sort(
    (a, b) => RANK[a.state] - RANK[b.state] || label(a).localeCompare(label(b)),
  );
  return sorted.map((c) => {
    const outdated = c.state === "approved" && c.connected && older(c.version, latest);
    const updating = outdated && isUpdating(c);
    const live = c.state === "approved" && c.connected;
    const detail = live && c.why ? c.why : null;
    const lines = [
      ...(updating ? [updateMeter(c, latest, bytes?.(c.os))] : []),
      ...(live ? meters(c) : []),
      ...(sent && c.state === "approved" ? [sentLine(sent(c.code))] : []),
    ];
    const [, worker, limit] = c.load ?? [0, 255, 0];
    const cpu = live && !c.usage && worker !== 255 ? `CPU ${worker}% of ${limit}% allowed` : null;
    return {
      id: c.code,
      // What an offline one runs now isn't known: the host remembers what it had when it was approved.
      title: live && c.version ? `${label(c)} · ${c.version}` : label(c),
      subtitle: [
        system(c),
        // Once approved, its details have it.
        c.state !== "approved" && `code ${c.code}`,
        detail,
        ...(live ? taken(c) : []),
        cpu,
        updateNote(c, outdated ? latest : null),
      ]
        .filter(Boolean)
        .join(" · "),
      badge: badgeOf(c, updating),
      actions: buttons(c, latest, outdated),
      meters: lines.length > 0 ? lines : undefined,
      dialog: dialog(c, jobs?.(c.code) ?? []),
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

/** "Windows" for windows-x64, "macOS (arm64)" for macos-arm64. */
function platformName(platform: string): string {
  const [os, arch] = platform.split("-");
  const plain = arch === "x64" && os !== "macos";
  return `${SYSTEMS[os] ?? os}${plain ? "" : ` (${arch})`}`;
}

/** The packages here, each with its link, and those this host can get, each with a button. */
export function downloadItems(base: string, { downloads, version, missing, problem }: OfferState) {
  const here = downloads.map((d) => {
    const platform = /([a-z0-9]+-[a-z0-9_]+)\.zip$/.exec(d.file)?.[1];
    return {
      id: d.file,
      title: `Download for ${platform ? platformName(platform) : d.file}`,
      subtitle: `Version ${d.version ?? version} · ${Math.round(d.bytes / 1e6)} MB zip`,
      url: `${base}/download/${d.file}`,
      detail: d.sha && `SHA-256: \`${d.sha}\``,
    };
  });
  const more = missing.map((m) => {
    let mark = {};
    if (m.getting !== null) mark = { badge: `Downloading, ${m.getting}%`, tone: "info" };
    else if (m.problem) mark = { badge: "Failed", tone: "bad" };
    return {
      id: `get-${m.platform}`,
      title: `Get Frogg Worker for ${platformName(m.platform)}`,
      subtitle:
        m.problem ??
        `Version ${version} · ${size(Math.round(m.bytes / 1e6))} · this host gets it once from Frogg's release and then offers it here`,
      ...mark,
      detail: [
        m.problem && `**Could not get it:** ${m.problem}`,
        `- From: ${m.url}\n- SHA-256: \`${m.sha}\``,
      ]
        .filter(Boolean)
        .join("\n\n"),
      actions:
        m.getting !== null
          ? []
          : [
              {
                label: m.problem ? "Try again" : "Download to this host",
                method: "worker.get",
                params: { platform: m.platform },
              },
            ],
    };
  });
  if (version) return [...here, ...more];
  const none = problem
    ? {
        id: "feed",
        title: "Frogg Worker can't be reached yet",
        subtitle: `This host could not read which version is current: ${problem}`,
        actions: [{ label: "Try again", method: "worker.check" }],
      }
    : { id: "feed", title: "Looking for the current Frogg Worker", subtitle: "One moment" };
  return [...here, none];
}

/** Where other computers reach this host: for the pairing link, and for downloads. */
export function reach(setting: string, port: number, found: string) {
  const text = setting.trim();
  const web = /^https:\/\/([a-z0-9.-]+)(?::443)?\/?$/i.exec(text)?.[1];
  // A worker takes port 443 to mean a web address, with TLS and a WebSocket.
  if (web) return { link: `${web}:443`, url: `https://${web}`, typed: web, web: true };
  if (text.includes("/")) {
    throw new Error("Address of this host: use a name, an IP address or https://name.");
  }
  const address = `${text || found}:${port}`;
  // Frogg Worker knows the usual port, but takes a name with dots for a web address first.
  const typed = port === 6970 && !/[a-z]/i.test(text || found) ? text || found : address;
  return { link: address, url: `http://${address}`, typed, web: false };
}

/** Apps that can install the worker themselves look for the pairing link in this text. */
export function addGuide(link: string, web = false): string {
  return [
    "On the computer you want to lend, with Windows 11 Pro or Linux on x64:",
    [
      "1. Download Frogg Worker below (this host may have to get it first), extract the zip to a folder you'll keep, and run **frogg-worker.exe**. On Linux, run **./install.sh** in a terminal instead.",
      "2. Press **Get a pairing code** above. In Frogg Worker press **Pair** and type the address and the code. In a terminal: `frogg-worker --pair <address> <code>`",
    ].join("\n"),
    "Frogg Worker sets up the rest. The code also approves the computer.",
    `**Without a code**, or with Frogg Worker before 0.8.8: copy this link and press **Pair** there${web ? " (0.7 or newer)" : ""}. Frogg then asks you to approve the computer.`,
    `\`\`\`\n${link}\n\`\`\``,
    "**To update:** Frogg Worker does it by itself, or press its **Update** button under Workers. Before 0.8.3, install it once more as above. It takes over from the old one and keeps the pairing and settings.",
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
        ? "No computer takes builds now. Its owner allows them in Frogg Worker's window on that computer, and a person can turn them off for it in Frogg, under Workers."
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
function toolDetail({ name, tool, have, asks, problem }: ToolState): string {
  const { licence, terms } = tool;
  return [
    problem && `**Could not add it:** ${problem}`,
    tool.what,
    [
      `- Name in a job: \`${name}\``,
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

/** What can be added for sandboxes, those already here first, then those with terms to accept. Picking one shows its details. */
export function toolItems(all: ToolState[]) {
  const rank = (t: ToolState) => {
    if (t.have !== null) return 0;
    return t.asks ? 1 : 2;
  };
  const sorted = [...all].sort((a, b) => rank(a) - rank(b));
  return sorted.map((t) => ({
    id: t.name,
    title: t.tool.title,
    subtitle: [
      t.name,
      size(t.tool.mb),
      t.asks && `accept ${t.tool.terms?.by}'s terms to ${t.have ? "update" : "add"} it`,
    ]
      .filter(Boolean)
      .join(" · "),
    badge: toolBadge(t),
    tone: toolTone(t),
    detail: toolDetail(t),
    actions: toolActions(t),
  }));
}
