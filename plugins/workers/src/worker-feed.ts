// Which Frogg Worker is current. The worker has releases of its own, and its feed names the latest.
// The feed is signed by the key that signs Frogg's app updates, so nothing in it counts before that
// was checked, and an older one than before is refused.
import { createHash, createPublicKey, verify } from "node:crypto";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { open } from "./toolbox.ts";
import { older } from "./view.ts";

const NAME = "frogg-worker.json";
const RELEASES = "https://github.com/frogg-app/frogg/releases/download";
export const FEED = `${RELEASES}/worker-feed/${NAME}`;
/** `plugins.updater.pubkey` in apps/client/src-tauri/tauri.conf.json. A test compares them. */
export const KEY =
  "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDdBNjI1OUM3MTcxQTZDMTQKUldRVWJCb1h4MWxpZXNFZWRaclFtRDJZZmRtWEZEWVJQODkwa0ZmOVJtdURxKys5L0tpQ2FUVkIK";

const MAX_BYTES = 256 * 1024;
const TIMEOUT_MS = 30_000;
const EVERY_MS = 4 * 60 * 60_000;
/** An open panel asks again at each refresh. */
const LOOK_MS = 5 * 60_000;

export interface WorkerPackage {
  /** `<os>-<arch>`, such as windows-x64. */
  platform: string;
  file: string;
  url: string;
  sha: string;
  bytes: number;
}

export interface WorkerRelease {
  /** The worker's own version. */
  version: string;
  packages: WorkerPackage[];
}

const decode = (text: string) => Buffer.from(text, "base64").toString().split(/\r?\n/);
const read = (line = "") => Buffer.from(line, "base64");

/** Throws unless `text` was signed by `key` under this file name, as `cargo tauri signer sign` does. */
export function checkSignature(text: string, sig: string, name = NAME, key = KEY): void {
  const wanted = read(decode(key)[1]);
  const publicKey = createPublicKey({
    key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), wanted.subarray(10)]),
    format: "der",
    type: "spki",
  });
  const [, line, comment = "", global] = decode(sig);
  const signature = read(line);
  if (signature.length !== 74 || signature.subarray(0, 2).toString() !== "ED")
    throw new Error("it has no signature that can be checked");
  if (!signature.subarray(2, 10).equals(wanted.subarray(2, 10)))
    throw new Error("it is signed with another key");
  const signed = signature.subarray(10);
  const hash = createHash("blake2b512").update(text).digest();
  if (!verify(null, hash, publicKey, signed)) throw new Error("its signature doesn't fit");
  const trusted = comment.replace(/^trusted comment: /, "");
  if (!verify(null, Buffer.concat([signed, Buffer.from(trusted)]), publicKey, read(global)))
    throw new Error("its signed file name was changed");
  const names = trusted.split("\t").filter((f) => f.startsWith("file:"));
  if (names.length !== 1 || names[0] !== `file:${name}`)
    throw new Error("it is signed under another file name");
}

/** Reads a feed that was checked. Everything has to be exactly as releases are made. */
export function parseFeed(text: string): WorkerRelease {
  const bad = (what: string) => new Error(`its ${what} is not as expected`);
  const { version, packages } = (JSON.parse(text) ?? {}) as Record<string, unknown>;
  if (typeof version !== "string" || !/^\d{1,6}\.\d{1,6}\.\d{1,6}$/.test(version))
    throw bad("version");
  if (!packages || typeof packages !== "object" || Array.isArray(packages)) throw bad("packages");
  const all = Object.entries(packages).map(([platform, p]): WorkerPackage => {
    const { file, url, sha256, bytes } = (p ?? {}) as Record<string, unknown>;
    const name = `Frogg-Worker-${version}-${platform}.zip`;
    if (!/^[a-z0-9]+-[a-z0-9_]+$/.test(platform) || file !== name) throw bad("file name");
    if (url !== `${RELEASES}/worker-v${version}/${name}`) throw bad("address");
    if (typeof sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(sha256)) throw bad("SHA-256");
    if (!Number.isInteger(bytes) || Number(bytes) <= 0 || Number(bytes) > 4e9) throw bad("size");
    return { platform, file: name, url, sha: sha256.toLowerCase(), bytes: Number(bytes) };
  });
  if (all.length === 0) throw bad("packages");
  return { version, packages: all };
}

async function download(url: string, max: number, stop: AbortSignal): Promise<string> {
  const late = AbortSignal.timeout(TIMEOUT_MS);
  try {
    const r = await open(url, AbortSignal.any([stop, late]));
    if (!r.ok || !r.body) {
      await r.body?.cancel();
      throw new Error(`${new URL(url).host} answered ${r.status}`);
    }
    const parts: Uint8Array[] = [];
    let bytes = 0;
    for await (const part of r.body as unknown as AsyncIterable<Uint8Array>) {
      bytes += part.length;
      if (bytes > max) throw new Error("it is too big");
      parts.push(part);
    }
    return Buffer.concat(parts).toString();
  } catch (e) {
    throw late.aborted ? new Error(`${new URL(url).host} took too long`, { cause: e }) : e;
  }
}

export interface FeedOptions {
  dataDir: string;
  /** The public key, as in tauri.conf.json. */
  key?: string;
  onChange(): void;
  log(message: string): void;
}

export class Feed {
  /** The latest release known, also from an earlier run. */
  release: WorkerRelease | null = null;
  /** Why the last check failed. */
  problem: string | null = null;
  private readonly o: FeedOptions;
  private readonly stopping = new AbortController();
  private text = "";
  private checked = -Infinity;
  private checking: Promise<void> | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  private constructor(o: FeedOptions) {
    this.o = o;
  }

  /** Reads what an earlier run accepted. Asks nobody. */
  static async open(o: FeedOptions): Promise<Feed> {
    const feed = new Feed(o);
    try {
      const { text, sig } = JSON.parse(await readFile(feed.file, "utf8")) as Record<string, string>;
      checkSignature(text, sig, NAME, o.key);
      feed.release = parseFeed(text);
      feed.text = text;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "ENOENT")
        o.log(`the remembered worker feed is no use: ${(e as Error).message}`);
    }
    return feed;
  }

  private get file(): string {
    return path.join(this.o.dataDir, "worker-feed.json");
  }

  /** Checks now and every few hours. */
  watch(): void {
    if (this.timer || this.stopping.signal.aborted) return;
    void this.check();
    this.timer = setInterval(() => void this.check(), EVERY_MS);
    this.timer.unref();
  }

  /** For someone looking at it: checks in the background, unless that was done just now. */
  look(): void {
    if (Date.now() - this.checked >= LOOK_MS) void this.check();
  }

  /** Never rejects; `problem` has what went wrong. */
  check(): Promise<void> {
    this.checked = Date.now();
    this.checking ??= this.ask().finally(() => (this.checking = null));
    return this.checking;
  }

  private async ask(): Promise<void> {
    const { signal } = this.stopping;
    const before = [this.text, this.problem].join();
    try {
      signal.throwIfAborted();
      const [text, sig] = await Promise.all([
        download(FEED, MAX_BYTES, signal),
        download(`${FEED}.sig`, MAX_BYTES, signal),
      ]);
      checkSignature(text, sig, NAME, this.o.key);
      const release = parseFeed(text);
      if (this.release && older(release.version, this.release.version))
        throw new Error(`it names ${release.version}, older than ${this.release.version}`);
      if (text !== this.text) {
        this.release = release;
        this.text = text;
        await this.remember(text, sig).catch((e: Error) =>
          this.o.log(`could not remember the worker feed: ${e.message}`),
        );
      }
      this.problem = null;
    } catch (e) {
      if (signal.aborted) return;
      const { message } = e as Error;
      if (message !== this.problem) this.o.log(`no news from the worker feed: ${message}`);
      this.problem = message;
    }
    if (!signal.aborted && [this.text, this.problem].join() !== before) this.o.onChange();
  }

  private async remember(text: string, sig: string): Promise<void> {
    await mkdir(this.o.dataDir, { recursive: true });
    await writeFile(`${this.file}.tmp`, JSON.stringify({ text, sig }));
    await rename(`${this.file}.tmp`, this.file);
  }

  stop(): void {
    this.stopping.abort();
    if (this.timer) clearInterval(this.timer);
  }
}
