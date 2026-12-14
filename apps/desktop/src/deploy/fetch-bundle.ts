import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { ReadableStream as WebReadableStream } from "node:stream/web";
import {
  downloadAuthHeaderRecord,
  type DownloadAuth,
} from "@frogg/protocol/ssh-deploy/download-auth";
import type { FetchedBundle } from "@frogg/protocol/ssh-deploy/manager";

type Fetch = (url: string, init: RequestInit) => Promise<Response>;

export class BundleDownloadError extends Error {
  constructor(
    message: string,
    readonly status: number | null,
  ) {
    super(message);
    this.name = "BundleDownloadError";
  }
}

/**
 * GETs `url`, sending the credential to the URL's own origin only. Redirects
 * (package files are often served from object storage) are followed by hand,
 * without it, like the installer's `http_get`.
 */
async function get(
  fetchImpl: Fetch,
  url: string,
  auth: DownloadAuth | undefined,
  signal: AbortSignal,
): Promise<Response> {
  const origin = new URL(url).origin;
  let current = url;
  for (let hop = 0; hop <= 5; hop += 1) {
    const sameOrigin = new URL(current).origin === origin;
    const response = await fetchImpl(current, {
      redirect: "manual",
      signal,
      headers: auth && sameOrigin ? downloadAuthHeaderRecord(auth) : {},
    });
    if (response.status >= 300 && response.status < 400) {
      const location = response.headers.get("location");
      if (!location) throw new BundleDownloadError("Redirect without a location", response.status);
      const next = new URL(location, current);
      if (next.protocol !== "https:" && !(next.protocol === "http:" && url.startsWith("http:")))
        throw new BundleDownloadError("Refusing a redirect to a non-HTTPS URL", response.status);
      current = next.href;
      continue;
    }
    return response;
  }
  throw new BundleDownloadError("Too many redirects", null);
}

async function text(
  fetchImpl: Fetch,
  url: string,
  auth: DownloadAuth | undefined,
  signal: AbortSignal,
): Promise<string | null> {
  const response = await get(fetchImpl, url, auth, signal);
  if (!response.ok) {
    await response.body?.cancel();
    return null;
  }
  return response.text();
}

/** The bundle's expected SHA-256: its `.sha256` sidecar, else its line in the release's SHA256SUMS. */
async function expectedChecksum(
  fetchImpl: Fetch,
  url: string,
  name: string,
  auth: DownloadAuth | undefined,
  signal: AbortSignal,
): Promise<string> {
  const sidecar = await text(fetchImpl, `${url}.sha256`, auth, signal);
  const fromSidecar = sidecar?.trim().split(/\s+/u)[0]?.toLowerCase();
  if (fromSidecar && /^[0-9a-f]{64}$/u.test(fromSidecar)) return fromSidecar;
  const sums = await text(fetchImpl, new URL("SHA256SUMS", url).href, auth, signal);
  for (const line of sums?.split(/\r?\n/u) ?? []) {
    const match = /^([0-9a-fA-F]{64})\s+\*?(?:\.\/)?(\S+)$/u.exec(line.trim());
    if (match && match[2] === name) return match[1].toLowerCase();
  }
  throw new BundleDownloadError(`No checksum published for ${name}`, null);
}

/**
 * Downloads the daemon package on this computer for an SSH upload; see
 * `DeployManager`'s `fetchBundle`. The file lives in a private temporary
 * directory until `cleanup()`.
 */
export function createBundleFetcher(fetchImpl: Fetch = fetch) {
  return async (input: {
    url: string;
    auth?: DownloadAuth;
    signal: AbortSignal;
    log(text: string): void;
  }): Promise<FetchedBundle> => {
    const name = decodeURIComponent(new URL(input.url).pathname.split("/").at(-1) ?? "");
    if (!/^[A-Za-z0-9._+-]{1,200}$/u.test(name))
      throw new BundleDownloadError("The package URL does not end in a file name", null);
    input.log(`downloading ${name} on this computer`);
    const response = await get(fetchImpl, input.url, input.auth, input.signal);
    if (!response.ok || !response.body) {
      await response.body?.cancel();
      throw new BundleDownloadError(
        `Download refused (HTTP ${response.status}): ${input.url}`,
        response.status,
      );
    }
    const dir = await mkdtemp(path.join(os.tmpdir(), "daemon-bundle-"));
    const file = path.join(dir, name);
    const cleanup = () => void rm(dir, { recursive: true, force: true }).catch(() => undefined);
    try {
      const hash = createHash("sha256");
      const source = Readable.fromWeb(response.body as unknown as WebReadableStream<Uint8Array>);
      source.on("data", (chunk: Buffer) => hash.update(chunk));
      await pipeline(source, createWriteStream(file, { mode: 0o600 }), {
        signal: input.signal,
      });
      const actual = hash.digest("hex");
      const expected = await expectedChecksum(fetchImpl, input.url, name, input.auth, input.signal);
      if (actual !== expected) throw new BundleDownloadError(`Checksum mismatch for ${name}`, null);
      input.log("checksum verified");
      return {
        name,
        sha256: actual,
        open: () => createReadStream(file),
        cleanup,
      };
    } catch (error) {
      cleanup();
      throw error;
    }
  };
}
