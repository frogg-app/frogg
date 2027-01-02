// The Frogg Worker app this plugin offers to other computers. A published plugin is too small to hold
// it, so this host gets the current one from the worker's own release once a person asks. A zip in the
// plugin's downloads folder comes first.
import { mkdir, mkdtemp, readdir, rename, rm, stat, statfs } from "node:fs/promises";
import path from "node:path";
import { get, MAKING } from "./toolbox.ts";
import { older, type Download } from "./view.ts";
import { Feed, type WorkerPackage } from "./worker-feed.ts";

export interface OfferOptions {
  /** The plugin's own downloads folder. */
  bundled: string;
  dataDir: string;
  pluginVersion: string;
  /** The key the feed is signed with, if not Frogg's. */
  key?: string;
  onChange(): void;
  log(message: string): void;
}

export interface Missing extends WorkerPackage {
  /** Percent, while it is on its way. */
  getting: number | null;
  problem: string | null;
}

export interface OfferState {
  /** What is here. After an update that can be an older version than `version`. */
  downloads: Download[];
  /** The current version, whether or not it is here yet. Null until the feed was read once. */
  version: string | null;
  /** Packages of the current version that aren't here. */
  missing: Missing[];
  /** Why the feed could not be read, while there is no version. */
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

/** Version and platform of a package from the feed, by its file name. */
function parts(file: string): { version: string; platform: string } | null {
  const m = /^Frogg-Worker-(\d+\.\d+\.\d+)-([a-z0-9]+-[a-z0-9_]+)\.zip$/.exec(file);
  return m && { version: m[1], platform: m[2] };
}

export class Offer {
  /** The folder the hub serves. */
  readonly dir: string;
  readonly feed: Feed;
  private readonly o: OfferOptions;
  private readonly bundled: Download[];
  private readonly stopping = new AbortController();
  /** By platform. */
  private readonly getting = new Map<string, { percent: number; bytes: number }>();
  private readonly problems = new Map<string, string>();

  private constructor(o: OfferOptions, feed: Feed, bundled: Download[]) {
    this.o = o;
    this.feed = feed;
    this.bundled = bundled;
    this.dir = bundled.length > 0 ? o.bundled : path.join(o.dataDir, "downloads");
  }

  /** Looks at what is here and removes what is of no use. Gets nothing and asks nobody. */
  static async open(o: OfferOptions): Promise<Offer> {
    const offer = new Offer(o, await Feed.open(o), await filesIn(o.bundled));
    await offer.removeOld().catch((e: Error) => o.log(`old worker apps: ${e.message}`));
    return offer;
  }

  /** Keeps the newest package for each platform, even if the feed has a newer one. */
  private async removeOld(): Promise<void> {
    const dir = path.join(this.o.dataDir, "downloads");
    const files = await readdir(dir).catch(() => []);
    const keep = new Map<string, string>();
    for (const f of this.bundled.length > 0 ? [] : files) {
      const now = parts(f);
      if (!now) continue;
      const best = parts(keep.get(now.platform) ?? "");
      if (!best || older(best.version, now.version)) keep.set(now.platform, f);
    }
    const kept = new Set(keep.values());
    for (const f of files)
      if (!kept.has(f)) await rm(path.join(dir, f), { recursive: true, force: true });
  }

  /** The current version of the worker, or null when that isn't known yet. */
  get version(): string | null {
    const { release } = this.feed;
    // A bundled zip has no version of its own. The feed's one is known by its size.
    const other =
      this.bundled.length > 0 &&
      !this.bundled.some((d) => release?.packages.some((p) => p.bytes === d.bytes));
    return other ? this.o.pluginVersion : (release?.version ?? null);
  }

  async state(): Promise<OfferState> {
    const { version } = this;
    if (this.bundled.length > 0)
      return { downloads: this.bundled, version, missing: [], problem: null };
    const packages = this.feed.release?.packages ?? [];
    const downloads: Download[] = [];
    // A file only gets its name once it was checked.
    for (const d of await filesIn(this.dir)) {
      const now = packages.find((p) => p.file === d.file);
      const known = parts(d.file);
      if (known && (!now || now.bytes === d.bytes))
        downloads.push({ ...d, version: known.version, sha: now?.sha });
    }
    const missing: Missing[] = [];
    for (const p of packages) {
      if (downloads.some((d) => d.file === p.file)) continue;
      const getting = this.getting.get(p.platform)?.percent ?? null;
      missing.push({ ...p, getting, problem: this.problems.get(p.platform) ?? null });
    }
    return {
      downloads,
      version,
      missing,
      problem: version ? null : this.feed.problem,
    };
  }

  /** Starts getting one, for a person. Resolves once it is on its way; `state` has the rest. */
  async get(platform: string): Promise<void> {
    if (!this.feed.release?.packages.some((p) => p.platform === platform))
      throw new Error("There is no Frogg Worker for that system.");
    const app = (await this.state()).missing.find((p) => p.platform === platform);
    if (!app || this.getting.has(platform)) return;
    await mkdir(this.dir, { recursive: true });
    const { bavail, bsize } = await statfs(this.dir);
    // Two presses can both get this far.
    if (this.getting.has(platform)) return;
    let needs = app.bytes;
    for (const other of this.getting.values()) needs += other.bytes;
    if (bavail * bsize < needs * 1.1)
      throw new Error(`Frogg Worker needs ${Math.ceil((needs * 1.1) / 1e8) / 10} GB free here.`);
    this.getting.set(platform, { percent: 0, bytes: app.bytes });
    this.problems.delete(platform);
    this.o.onChange();
    void this.fetch(app);
  }

  private async fetch(app: WorkerPackage): Promise<void> {
    const { signal } = this.stopping;
    const { platform } = app;
    let work: string | null = null;
    try {
      signal.throwIfAborted();
      // Beside the folder that is served, so that only a whole and checked file gets there.
      work = await mkdtemp(path.join(this.o.dataDir, `${MAKING}${process.pid}-`));
      let bytes = 0;
      const file = await get(app, work, {
        signal,
        onBytes: (n) => {
          bytes += n;
          const percent = Math.min(99, Math.floor((bytes / app.bytes) * 100));
          if (percent === this.getting.get(platform)?.percent) return;
          this.getting.set(platform, { percent, bytes: app.bytes });
          this.o.onChange();
        },
      });
      await rename(file, path.join(this.dir, app.file));
      this.o.log(`got ${app.file}`);
      for (const f of await readdir(this.dir))
        if (f !== app.file && parts(f)?.platform === platform)
          await rm(path.join(this.dir, f), { force: true });
    } catch (e) {
      if (signal.aborted) return;
      this.problems.set(platform, (e as Error).message);
      this.o.log(`could not get ${app.file}: ${(e as Error).message}`);
    } finally {
      if (work) await rm(work, { recursive: true, force: true }).catch(() => {});
      this.getting.delete(platform);
      if (!signal.aborted) this.o.onChange();
    }
  }

  stop(): void {
    this.stopping.abort();
    this.feed.stop();
  }
}
