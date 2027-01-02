// The settings of Frogg Worker on a PC, as a form here. Names and limits are those of the worker, which
// checks each change itself.
import type { Computer } from "./view.ts";

export interface Own {
  /** The worker tells its settings and takes changes. Older ones don't. */
  known: boolean;
  /** By name; switches are 0 or 1. */
  values: Record<string, number>;
}

/** Of the form's keys, so none is taken for a setting of this host. */
const PREFIX = "pc.";

interface Shape {
  title: string;
  description?: string;
  /** A slider, a list of choices or else a switch. */
  range?: { min: number; max: number; step: number; unit: string };
  choices?: { of: number[]; say?: (n: number) => string };
}

const percent = { min: 10, max: 100, step: 5, unit: "%" };
const gb = (by: number) => (n: number) => `${Math.round((10 * n) / by) / 10} GB`;

const GROUPS: [string, Record<string, Shape>][] = [
  [
    "Most CPU Frogg may use on that PC",
    {
      inUseCpuPercent: { title: "While it is in use", range: percent },
      idleCpuPercent: { title: "While nobody uses it", range: percent },
      idleMinutes: {
        title: "Counts as away after",
        range: { min: 1, max: 60, step: 1, unit: " min" },
      },
    },
  ],
  [
    "Jobs on that PC",
    {
      acceptBuilds: {
        title: "Compile code for agents",
        description: "Agents on this host can send code from any project to compile there.",
      },
      acceptCi: {
        title: "Run CI jobs",
        description: "CI systems connected to this host can run jobs there.",
      },
      inUseBrowsers: {
        title: "Browsers while it is in use",
        choices: { of: [0, 1, 2, 3, 4, 6, 8] },
      },
      idleBrowsers: {
        title: "Browsers while nobody uses it",
        choices: { of: [0, 1, 2, 3, 4, 6, 8, 12, 16] },
      },
      sandboxMemoryMb: {
        title: "Sandbox memory",
        description: "Counts once the sandbox starts again. Builds and CI jobs may get more.",
        choices: { of: [4096, 6144, 8192, 12288, 16384, 24576, 32768], say: gb(1024) },
      },
      packCacheMb: {
        title: "Disk space for tools",
        choices: { of: [3000, 6000, 10000, 20000], say: gb(1000) },
      },
    },
  ],
  [
    "Stay out of the way on that PC",
    {
      busyCpuPercent: { title: "Pause when other apps use over", range: percent },
      busyMemoryPercent: { title: "Start nothing when memory is over", range: percent },
      busyGpuPercent: { title: "Start nothing when the graphics card is over", range: percent },
      runOnBattery: { title: "Run on battery" },
    },
  ],
];

const SHAPES: Record<string, Shape> = Object.assign({}, ...GROUPS.map(([, all]) => all));

/** Whether they can be changed from here now. */
export const open = (c: Computer): boolean => !!(c.connected && c.own?.known);

function field(group: string, name: string, shape: Shape, now: number) {
  const { title, description, range, choices } = shape;
  const key = PREFIX + name;
  if (range) return { key, title, group, description, type: "number", ...range };
  if (!choices) return { key, title, group, description, type: "boolean" };
  // One set in another way may not be one of the choices.
  const of = [...new Set([...choices.of, now])].sort((a, b) => a - b);
  const say = choices.say ?? String;
  const options = of.map((n) => ({ value: String(n), label: say(n) }));
  return { key, title, group, description, type: "select", options };
}

export function ownFields(c: Computer) {
  if (!open(c)) return [];
  const { values } = c.own!;
  return GROUPS.flatMap(([group, all]) =>
    Object.entries(all)
      .filter(([key]) => key in values)
      .map(([key, shape]) => field(group, key, shape, values[key])),
  );
}

export function ownValues(c: Computer): Record<string, string | number | boolean> {
  if (!open(c)) return {};
  const shown = (key: string, n: number) => {
    const { range, choices } = SHAPES[key];
    if (range) return n;
    return choices ? String(n) : n !== 0;
  };
  const { values } = c.own!;
  return Object.fromEntries(
    Object.keys(SHAPES)
      .filter((key) => key in values)
      .map((key) => [PREFIX + key, shown(key, values[key])]),
  );
}

/** Parts what the form sends: this host's settings, and what is to change on the PC. */
export function splitValues(c: Computer | undefined, sent: Record<string, unknown>) {
  const host: Record<string, unknown> = {};
  const pc: Record<string, number> = {};
  for (const [name, value] of Object.entries(sent)) {
    if (!name.startsWith(PREFIX)) {
      host[name] = value;
      continue;
    }
    const key = name.slice(PREFIX.length);
    const n = Math.round(Number(value));
    if (!(key in SHAPES) || value === "" || value === null || !Number.isFinite(n) || n < 0)
      throw new Error("That isn't a setting of a worker.");
    if (c?.own?.values[key] !== n) pc[key] = n;
  }
  return { host, pc };
}

/** What to say about them, for the details. */
export function ownNote(c: Computer): string | null {
  if (!c.connected || open(c)) return null;
  return "- **Limits and job types:** set on that PC. Changing them from here needs a Frogg Worker newer than 0.8.11";
}
