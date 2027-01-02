// Downloads tools from the catalogue, checks them and packs them for sandboxes. Nothing downloaded is
// run here. A tool with terms is only downloaded once a person has accepted them.
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rename,
  rm,
  stat,
  statfs,
  writeFile,
} from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { CATALOGUE, type Part, type Terms, type Tool } from "./catalogue.ts";

/** Runs a program at low priority. Rejects with the end of what it said. */
function run(program: string, args: string[], signal?: AbortSignal, env = process.env) {
  return new Promise<string>((resolve, reject) => {
    const child = spawn(program, args, { signal, env, windowsHide: true });
    let said = "";
    const hear = (d: Buffer) => (said = (said + String(d)).slice(-2000));
    child.stdout.on("data", hear);
    child.stderr.on("data", hear);
    child.on("error", (e: NodeJS.ErrnoException) =>
      reject(e.code === "ENOENT" ? new Error(`${path.basename(program)} is missing here`) : e),
    );
    child.on("close", (code) => {
      if (code === 0) resolve(said);
      else reject(new Error(said.trim().slice(-300) || `${path.basename(program)} failed`));
    });
    try {
      if (child.pid) os.setPriority(child.pid, 10);
    } catch {
      // It has ended already.
    }
  });
}

async function hashOf(file: string): Promise<string> {
  const h = createHash("sha256");
  await pipeline(createReadStream(file), h);
  return h.digest("hex");
}

export interface MakeOptions {
  name: string;
  tool: Tool;
  os: string;
  /** The hub's folder, where packs are kept. */
  dir: string;
  /** The hub program. */
  hub: string;
  /** Keeps the downloads here and uses those already there. */
  downloads?: string;
  signal?: AbortSignal;
  onBytes?(n: number): void;
}

/** Connects again after a network error, not after an answer. */
export async function open(url: string, signal?: AbortSignal): Promise<Response> {
  // Node's 250 ms per address is too short for far-away servers.
  net.setDefaultAutoSelectFamilyAttemptTimeout(3000);
  for (let left = 2; ; left--) {
    try {
      return await fetch(url, { signal });
    } catch (e) {
      if (signal?.aborted) throw e;
      if (left === 0) throw new Error(`could not reach ${new URL(url).host}`, { cause: e });
      await sleep(1000, undefined, { signal });
    }
  }
}

/** Downloads into `dir`, or uses what is there, and refuses anything but the pinned file. */
export async function get(
  part: Pick<Part, "url" | "sha">,
  dir: string,
  o: Pick<MakeOptions, "signal" | "onBytes">,
): Promise<string> {
  const file = path.join(dir, `${part.sha.slice(0, 12)}-${path.basename(part.url)}`);
  if (!(await stat(file).catch(() => null))) {
    const r = await open(part.url, o.signal);
    if (!r.ok || !r.body) throw new Error(`${new URL(part.url).host} answered ${r.status}`);
    const count = new Transform({
      transform(chunk: Buffer, _, done) {
        o.onBytes?.(chunk.length);
        done(null, chunk);
      },
    });
    const body = Readable.fromWeb(r.body as Parameters<typeof Readable.fromWeb>[0]);
    await pipeline(body, count, createWriteStream(`${file}.part`), { signal: o.signal });
    await rename(`${file}.part`, file);
  }
  if ((await hashOf(file)) !== part.sha) {
    await rm(file);
    throw new Error(`${path.basename(part.url)} is not the file it should be`);
  }
  return file;
}

/** Unpacks an archive into `out`, a new folder of its own, and moves what is in it to its place. */
async function place(file: string, part: Part, out: string, root: string, signal?: AbortSignal) {
  await mkdir(out);
  if (file.endsWith(".zip") && process.platform === "linux")
    await run("unzip", ["-q", file, "-d", out], signal);
  else await run("tar", ["-xf", file, "-C", out], signal);
  let from = out;
  if (part.strip) {
    const top = await readdir(out);
    if (top.length !== 1) throw new Error(`${path.basename(part.url)} is laid out differently`);
    from = path.join(out, top[0]);
  }
  const to = path.join(root, part.to ?? ".");
  await mkdir(path.dirname(to), { recursive: true });
  if (part.to) return rename(from, to);
  for (const f of await readdir(from)) await rename(path.join(from, f), path.join(to, f));
}

/** The folders packs are made in. Beside the packs, which are too big for a small /tmp. */
export const MAKING = "making-";

export async function makePack(o: MakeOptions): Promise<void> {
  const { tool } = o;
  await mkdir(o.dir, { recursive: true });
  const work = await mkdtemp(path.join(o.dir, `${MAKING}${process.pid}-`));
  try {
    const root = path.join(work, "root");
    await mkdir(root);
    for (const [i, part] of tool.parts.entries()) {
      const file = await get(part, o.downloads ?? work, o);
      await place(file, part, path.join(work, `part${i}`), root, o.signal);
      if (!o.downloads) await rm(file);
    }
    for (const d of tool.drop ?? []) await rm(path.join(root, d), { recursive: true, force: true });
    for (const [name, text] of Object.entries(tool.files ?? {})) {
      const to = path.join(root, name);
      await mkdir(path.dirname(to), { recursive: true });
      await writeFile(to, text);
    }
    const more = ["--version", tool.version];
    for (const p of tool.path ?? []) {
      if (!(await stat(path.join(root, p)).catch(() => null)))
        throw new Error(`${p} is not in the download`);
      more.push("--path", p);
    }
    for (const [k, v] of Object.entries(tool.env ?? {})) more.push("--env", `${k}=${v}`);
    const env = { ...process.env, FROGG_WORKERS_DIR: o.dir };
    await run(o.hub, ["tools", "add", o.name, root, o.os, ...more], o.signal, env);
  } finally {
    await rm(work, { recursive: true, force: true });
  }
}

export interface Accepted {
  id: string;
  title: string;
  url: string;
  at: string;
}

export interface ToolState {
  name: string;
  tool: Tool;
  /** The version that is packed here, or null. */
  have: string | null;
  /** Its terms are still to be accepted. */
  asks: boolean;
  /** While it is being added: percent, or null while it waits for others. */
  adding?: number | null;
  problem?: string;
}

export interface ToolboxOptions {
  dir: string;
  hub: string;
  os?: string;
  catalogue?: Record<string, Tool>;
  onChange(): void;
  log(message: string): void;
}

export class Toolbox {
  private readonly o: ToolboxOptions;
  private readonly os: string;
  private readonly tools: Record<string, Tool>;
  private readonly adding = new Map<string, number | null>();
  private readonly problems = new Map<string, string>();
  private readonly stopping = new AbortController();
  private queue = Promise.resolve();

  constructor(options: ToolboxOptions) {
    this.o = options;
    this.os = options.os ?? "windows";
    this.tools = options.catalogue ?? CATALOGUE[this.os] ?? {};
  }

  private get file(): string {
    return path.join(this.o.dir, "licences.json");
  }

  async accepted(): Promise<Accepted[]> {
    const text = await readFile(this.file, "utf8").catch((e: NodeJS.ErrnoException) => {
      if (e.code === "ENOENT") return "[]";
      throw e;
    });
    return JSON.parse(text) as Accepted[];
  }

  /** Every set of terms in the catalogue, with the tools it is for. */
  terms(): { terms: Terms; tools: string[] }[] {
    const all = new Map<string, { terms: Terms; tools: string[] }>();
    for (const { terms, title } of Object.values(this.tools)) {
      if (!terms) continue;
      const one = all.get(terms.id) ?? { terms, tools: [] };
      one.tools.push(title);
      all.set(terms.id, one);
    }
    return [...all.values()];
  }

  /** Only ever called for a person's own answer. */
  async accept(id: string): Promise<void> {
    const terms = this.terms().find((t) => t.terms.id === id)?.terms;
    if (!terms) throw new Error("These terms have changed. Look at them again.");
    const all = await this.accepted();
    if (all.some((a) => a.id === id)) return;
    all.push({ id, title: terms.title, url: terms.url, at: new Date().toISOString() });
    await mkdir(this.o.dir, { recursive: true });
    await writeFile(`${this.file}.tmp`, JSON.stringify(all, null, 2), { mode: 0o600 });
    await rename(`${this.file}.tmp`, this.file);
    this.o.log(`terms accepted: ${terms.title}`);
    this.o.onChange();
  }

  private async have(name: string): Promise<string | null> {
    try {
      const file = path.join(this.o.dir, "tools", this.os, `${name}.json`);
      return (JSON.parse(await readFile(file, "utf8")) as { version: string }).version;
    } catch {
      return null;
    }
  }

  async list(): Promise<ToolState[]> {
    const yes = new Set((await this.accepted()).map((a) => a.id));
    return Promise.all(
      Object.entries(this.tools).map(async ([name, tool]) => {
        const state: ToolState = {
          name,
          tool,
          have: await this.have(name),
          asks: tool.terms !== undefined && !yes.has(tool.terms.id),
        };
        if (this.adding.has(name)) state.adding = this.adding.get(name);
        if (this.problems.has(name)) state.problem = this.problems.get(name);
        return state;
      }),
    );
  }

  private find(name: string): Tool {
    if (!Object.hasOwn(this.tools, name)) throw new Error("There is no such tool.");
    return this.tools[name];
  }

  /** Starts adding a tool, one at a time. Resolves once it is in the queue. */
  async add(name: string): Promise<void> {
    const tool = this.find(name);
    if (this.adding.has(name)) return;
    const { terms } = tool;
    if (terms && !(await this.accepted()).some((a) => a.id === terms.id))
      throw new Error(`Accept ${terms.by}'s terms for ${tool.title} first.`);
    // Download, unpacked files and the pack, all at once.
    const { bavail, bsize } = await statfs(this.o.dir);
    const needs = tool.mb * 6;
    if ((bavail * bsize) / 1e6 < needs)
      throw new Error(
        `${tool.title} needs ${(needs / 1000).toFixed(1)} GB free while it is added.`,
      );
    if (this.adding.has(name)) return;
    this.adding.set(name, null);
    this.problems.delete(name);
    this.o.onChange();
    this.queue = this.queue.then(() => this.make(name, tool));
  }

  private async make(name: string, tool: Tool): Promise<void> {
    const { signal } = this.stopping;
    try {
      signal.throwIfAborted();
      let bytes = 0;
      this.adding.set(name, 0);
      this.o.onChange();
      await makePack({
        name,
        tool,
        os: this.os,
        dir: this.o.dir,
        hub: this.o.hub,
        signal,
        onBytes: (n) => {
          bytes += n;
          // The rest is for unpacking and packing.
          const now = Math.min(90, Math.floor((bytes / (tool.mb * 1e6)) * 90));
          if (now === this.adding.get(name)) return;
          this.adding.set(name, now);
          this.o.onChange();
        },
      });
      this.o.log(`added the tool pack ${name}`);
    } catch (e) {
      if (signal.aborted) return;
      this.problems.set(name, (e as Error).message);
      this.o.log(`could not add the tool pack ${name}: ${(e as Error).message}`);
    } finally {
      this.adding.delete(name);
      if (!signal.aborted) this.o.onChange();
    }
  }

  async remove(name: string): Promise<void> {
    this.find(name);
    if (this.adding.has(name)) throw new Error("It is being added. Wait until that is done.");
    const env = { ...process.env, FROGG_WORKERS_DIR: this.o.dir };
    await run(this.o.hub, ["tools", "remove", name, this.os], undefined, env);
    this.problems.delete(name);
    this.o.onChange();
  }

  /** Removes what an earlier run of this host left half made. */
  async tidy(): Promise<void> {
    for (const f of await readdir(this.o.dir).catch(() => [])) {
      const pid = Number(new RegExp(`^${MAKING}(\\d+)-`).exec(f)?.[1]);
      if (!pid || (pid !== process.pid && alive(pid))) continue;
      await rm(path.join(this.o.dir, f), { recursive: true, force: true });
    }
  }

  stop(): void {
    this.stopping.abort();
  }
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "EPERM";
  }
}
