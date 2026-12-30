// The Frogg Worker app this plugin offers to other computers. A published plugin is too small to hold
// it, so this host gets it from Frogg's own release once a person asks. A zip in the plugin's
// downloads folder comes first.
import { mkdir, mkdtemp, readdir, rename, rm, stat, statfs } from "node:fs/promises";
import path from "node:path";
import { get, MAKING } from "./toolbox.ts";
import type { Download } from "./view.ts";

export interface WorkerApp {
  /** The worker's own version, from apps/compute-worker/Cargo.toml. */
  version: string;
  url: string;
  sha: string;
  bytes: number;
}

const RELEASE = "1.8.0-next.52";
/** `node scripts/pin-worker.mjs <release>` checks a release's signature and prints these values. */
export const WORKER_APP: WorkerApp = {
  version: "0.7.0",
  url: `https://github.com/frogg-app/frogg/releases/download/v${RELEASE}/Frogg-Worker-${RELEASE}-windows-x64.zip`,
  sha: "7f78cc8ec90afe0a4cbca05b1f5140bb63d6a1a221ecc98a0e839d5b7a278c5f",
  bytes: 582509569,
};

export interface OfferOptions {
  /** The plugin's own downloads folder. */
  bundled: string;
  dataDir: string;
  pluginVersion: string;
  app?: WorkerApp;
  onChange(): void;
  log(message: string): void;
}

export interface OfferState {
  downloads: Download[];
  /** The version offered, whether or not it is here yet. */
  version: string;
  /** What to get, when it isn't here. */
  missing: WorkerApp | null;
  /** Percent, while it is on its way. */
  getting: number | null;
  problem: string | null;
}

async function filesIn(dir: string): Promise<Download[]> {
  const files = (await readdir(dir).catch(() => [])).filter((f) => /^[a-z0-9][\w.-]*$/i.test(f));
  return Promise.all(
    files.sort().map(async (file) => {
      return { file, bytes: (await stat(path.join(dir, file))).size };
    }),
  );
}

export class Offer {
  /** The folder the hub serves. */
  readonly dir: string;
  private readonly o: OfferOptions;
  private readonly app: WorkerApp;
  private readonly bundled: Download[];
  private readonly stopping = new AbortController();
  private getting: number | null = null;
  private problem: string | null = null;

  private constructor(o: OfferOptions, bundled: Download[]) {
    this.o = o;
    this.app = o.app ?? WORKER_APP;
    this.bundled = bundled;
    this.dir = bundled.length > 0 ? o.bundled : path.join(o.dataDir, "downloads");
  }

  /** Looks at what is here and removes what an earlier version of the plugin got. Gets nothing. */
  static async open(o: OfferOptions): Promise<Offer> {
    const offer = new Offer(o, await filesIn(o.bundled));
    await offer.removeOld().catch((e: Error) => o.log(`old worker apps: ${e.message}`));
    return offer;
  }

  private get name(): string {
    return path.basename(this.app.url);
  }

  private async removeOld(): Promise<void> {
    const dir = path.join(this.o.dataDir, "downloads");
    for (const f of await readdir(dir).catch(() => []))
      if (this.bundled.length > 0 || f !== this.name)
        await rm(path.join(dir, f), { recursive: true, force: true });
  }

  /** The version the hub's computers can get here. */
  get version(): string {
    // A bundled zip has no version of its own. The pinned one has, and is known by its size.
    const other = this.bundled.length > 0 && !this.bundled.some((d) => d.bytes === this.app.bytes);
    return other ? this.o.pluginVersion : this.app.version;
  }

  async state(): Promise<OfferState> {
    // A file only gets its name once it was checked.
    const got = (await filesIn(this.dir)).filter((d) => d.file === this.name);
    const { sha } = this.app;
    const downloads =
      this.bundled.length > 0 ? this.bundled : got.map(({ file, bytes }) => ({ file, bytes, sha }));
    return {
      downloads,
      version: this.version,
      missing: downloads.length > 0 ? null : this.app,
      getting: this.getting,
      problem: this.problem,
    };
  }

  /** Starts getting it, for a person. Resolves once it is on its way; `state` has the rest. */
  async get(): Promise<void> {
    if (this.getting !== null || !(await this.state()).missing) return;
    await mkdir(this.dir, { recursive: true });
    const { bavail, bsize } = await statfs(this.dir);
    if (bavail * bsize < this.app.bytes * 1.1)
      throw new Error(`Frogg Worker needs ${Math.ceil(this.app.bytes / 1e8) / 10} GB free here.`);
    // Two presses can both get this far.
    if (this.getting !== null) return;
    this.getting = 0;
    this.problem = null;
    this.o.onChange();
    void this.fetch();
  }

  private async fetch(): Promise<void> {
    const { signal } = this.stopping;
    let work: string | null = null;
    try {
      signal.throwIfAborted();
      // Beside the folder that is served, so that only a whole and checked file gets there.
      work = await mkdtemp(path.join(this.o.dataDir, `${MAKING}${process.pid}-`));
      let bytes = 0;
      const file = await get(this.app, work, {
        signal,
        onBytes: (n) => {
          bytes += n;
          const now = Math.min(99, Math.floor((bytes / this.app.bytes) * 100));
          if (now === this.getting) return;
          this.getting = now;
          this.o.onChange();
        },
      });
      await rename(file, path.join(this.dir, this.name));
      this.o.log(`got Frogg Worker ${this.app.version}`);
    } catch (e) {
      if (signal.aborted) return;
      this.problem = (e as Error).message;
      this.o.log(`could not get Frogg Worker: ${this.problem}`);
    } finally {
      if (work) await rm(work, { recursive: true, force: true }).catch(() => {});
      this.getting = null;
      if (!signal.aborted) this.o.onChange();
    }
  }

  stop(): void {
    this.stopping.abort();
  }
}
