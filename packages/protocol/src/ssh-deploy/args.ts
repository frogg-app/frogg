export interface SshTarget {
  host: string;
  sshPort?: number;
  sshPassword?: string;
  /** A key file for this session only; ssh-agent and ~/.ssh/config apply otherwise. */
  identityFile?: string;
  /**
   * Private key text (OpenSSH or PEM), for an SSH client with no key files of
   * its own to read: the mobile app. The desktop reads `identityFile` instead.
   */
  privateKey?: string;
  privateKeyPassphrase?: string;
}
import {
  parseDownloadAuth,
  parseDownloadTransfer,
  type DownloadAuth,
  type DownloadTransfer,
} from "./download-auth.js";

export type DeployMethod = "native" | "docker";
export interface DeployRequest {
  target: SshTarget;
  method: DeployMethod;
  /** Pinned release; empty lets the installer pick a published one. */
  version: string;
  /** Used when published (the app's own version), else the newest release. */
  preferredVersion?: string;
  listen: string;
  bundleUrl?: string;
  /** Credentials for a private package registry; see `download-auth.ts`. */
  downloadAuth?: DownloadAuth;
  /** Who downloads the package: the host (default) or this computer, which uploads it. */
  transfer: DownloadTransfer;
  /** The origin `downloadAuth` is sent to; the bundle URL's or release base's when omitted. */
  downloadAuthOrigin?: string;
}
export interface DeployBrand {
  envPrefix: string;
  daemonPort: number;
  releaseBase: string | null;
}

export function record(input: unknown): Record<string, unknown> {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Deploy arguments must be an object.");
  return input as Record<string, unknown>;
}
function text(input: unknown): string {
  return typeof input === "string" ? input.trim() : "";
}
function hasUnsafeCharacters(value: string, forbidden: RegExp): boolean {
  return (
    forbidden.test(value) ||
    [...value].some((character) => {
      const code = character.charCodeAt(0);
      return code < 32 || code === 127;
    })
  );
}
export function parseTarget(input: unknown): SshTarget {
  const args = record(input);
  const host = text(args.host);
  if (!host) throw new Error("SSH host is required");
  if (host.startsWith("-") || hasUnsafeCharacters(host, /\s/u))
    throw new Error("SSH host is invalid");
  const sshPort = args.sshPort;
  if (
    sshPort != null &&
    (typeof sshPort !== "number" || !Number.isInteger(sshPort) || sshPort < 1 || sshPort > 65535)
  )
    throw new Error("SSH port must be between 1 and 65535.");
  const identityFile = text(args.identityFile);
  if (
    identityFile &&
    (identityFile.length > 1024 ||
      identityFile.startsWith("-") ||
      hasUnsafeCharacters(identityFile, /^$/u) ||
      !(
        identityFile.startsWith("~/") ||
        identityFile.startsWith("/") ||
        /^[A-Za-z]:[\\/]/u.test(identityFile)
      ))
  )
    throw new Error("SSH key file must be an absolute or ~/ path.");
  return {
    host,
    ...(sshPort == null ? {} : { sshPort: sshPort as number }),
    ...(identityFile ? { identityFile } : {}),
    ...parseCredentials(args),
  };
}
function parseCredentials(
  args: Record<string, unknown>,
): Pick<SshTarget, "sshPassword" | "privateKey" | "privateKeyPassphrase"> {
  const secret = (value: unknown) => (typeof value === "string" && value.trim() ? value : "");
  const sshPassword = secret(args.sshPassword);
  const privateKey = secret(args.privateKey);
  const privateKeyPassphrase = secret(args.privateKeyPassphrase);
  return {
    ...(sshPassword ? { sshPassword } : {}),
    ...(privateKey ? { privateKey } : {}),
    ...(privateKeyPassphrase ? { privateKeyPassphrase } : {}),
  };
}
export function parseMethod(input: unknown): DeployMethod {
  const method = text(record(input).method) || "native";
  if (method !== "native" && method !== "docker")
    throw new Error(`Unknown deploy method: ${method}`);
  return method;
}
/**
 * A native deploy asks the registry: the app's version is only preferred,
 * since a local or unpublished build would otherwise 404. Docker needs a tag.
 */
function parseVersions(
  requested: unknown,
  defaultVersion: string,
  method: DeployMethod,
): { version: string; preferredVersion: string } {
  const explicit = text(requested).replace(/^v+/u, "");
  const fallback = defaultVersion.replace(/^v+/u, "");
  const version = explicit || (method === "docker" ? fallback : "");
  const preferredVersion = !explicit && method === "native" ? fallback : "";
  for (const value of [version, preferredVersion])
    if (value && !/^[A-Za-z0-9.+_-]{1,64}$/u.test(value)) throw new Error("Version is invalid");
  if (!version && method === "docker") throw new Error("Version is invalid");
  return { version, preferredVersion };
}

export function parseRequest(
  input: unknown,
  defaultVersion: string,
  brand: DeployBrand,
): DeployRequest {
  const args = record(input);
  const target = parseTarget(args);
  const method = parseMethod(args);
  const { version, preferredVersion } = parseVersions(args.version, defaultVersion, method);
  const listen = text(args.listen) || `0.0.0.0:${brand.daemonPort}`;
  const split = listen.lastIndexOf(":");
  const host = listen.slice(0, split);
  const port = listen.slice(split + 1);
  if (
    split < 1 ||
    hasUnsafeCharacters(host, /[\s'"]/u) ||
    !/^\d+$/u.test(port) ||
    Number(port) < 1 ||
    Number(port) > 65535
  )
    throw new Error("Listen address must be host:port");
  const bundleUrl = text(args.bundleUrl) || undefined;
  if (bundleUrl) {
    let url: URL;
    try {
      url = new URL(bundleUrl);
    } catch {
      throw new Error("Bundle URL must be an http(s) URL");
    }
    if (
      !["http:", "https:"].includes(url.protocol) ||
      url.username ||
      url.password ||
      bundleUrl.length > 2048 ||
      hasUnsafeCharacters(bundleUrl, /[\s']/u)
    )
      throw new Error("Bundle URL must be an http(s) URL");
  }
  const downloadAuth = parseDownloadAuth(args.downloadAuth);
  const transfer = parseDownloadTransfer(args.transfer);
  const downloadAuthOrigin = downloadAuth
    ? parseDownloadAuthOrigin(args.downloadAuthOrigin, bundleUrl ?? brand.releaseBase)
    : undefined;
  if (transfer === "client" && (method !== "native" || !bundleUrl))
    throw new Error("Downloading on this computer needs a native deploy and a bundle URL.");
  return {
    target,
    method,
    version,
    ...(preferredVersion ? { preferredVersion } : {}),
    listen,
    bundleUrl,
    transfer,
    ...(downloadAuth ? { downloadAuth } : {}),
    ...(downloadAuthOrigin ? { downloadAuthOrigin } : {}),
  };
}
/**
 * The origin a download credential is sent to: the one given, else the
 * bundle's or the release base's. A credential with no origin is refused.
 */
function parseDownloadAuthOrigin(input: unknown, fallback: string | null | undefined): string {
  const given = text(input);
  if (!given) {
    if (!fallback || !URL.canParse(fallback))
      throw new Error("Download credentials need the registry origin they are for.");
    return new URL(fallback).origin;
  }
  const origin = URL.canParse(given) ? new URL(given) : null;
  if (!origin || !["http:", "https:"].includes(origin.protocol))
    throw new Error("Download origin must be an http(s) URL");
  return origin.origin;
}
export function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}
export function buildInstallCommand(request: DeployRequest, brand: DeployBrand): string {
  const values: Record<string, string> = {};
  if (request.version) values.VERSION = request.version;
  if (request.preferredVersion) values.PREFERRED_VERSION = request.preferredVersion;
  if (request.method === "native") {
    values.LISTEN = request.listen;
    // Deployed over SSH, so nobody stays logged in: the service must outlive logout.
    values.REQUIRE_LINGER = "1";
    if (brand.releaseBase) values.RELEASE_BASE = brand.releaseBase;
    // An uploaded bundle is named by the script preamble instead.
    if (request.bundleUrl && request.transfer !== "client") values.BUNDLE_URL = request.bundleUrl;
    if (!brand.releaseBase && !request.bundleUrl)
      throw new Error("This distribution has no daemon release URL.");
  } else {
    const split = request.listen.lastIndexOf(":");
    values.BIND = request.listen.slice(0, split);
    values.PORT = request.listen.slice(split + 1);
  }
  return `${Object.entries(values)
    .map(([key, value]) => `${brand.envPrefix}_${key}=${shellQuote(value)}`)
    .join(" ")} bash -s`;
}
