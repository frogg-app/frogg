import { findLastIndex } from "./lines.js";

/**
 * Credentials for downloading the daemon package from a private registry.
 *
 * The installer (deploy/install.sh) reports a refused download as one line,
 * `FROGG_DOWNLOAD_AUTH_REQUIRED {"status":401,"url":"…","authSent":false}`.
 * The deploy engine turns that into a `download-auth` failure that names the
 * host type and where to make a token, the app asks the user, and the deploy
 * runs again with `downloadAuth` set. Two ways to use it:
 *
 * - `transfer: "host"`: the credential reaches the host as a header file
 *   written from the script on ssh's stdin (never argv, never the deploy log),
 *   sent by curl to the package's origin only, and deleted when the installer
 *   exits.
 * - `transfer: "client"`: this computer downloads the package with the
 *   credential and uploads it over the SSH connection; the host never sees the
 *   credential and needs no registry access at all.
 *
 * Nothing here is persisted: the app keeps a credential for the rest of the
 * session at most (see the UI's `download-auth-session.ts`).
 */
export const DOWNLOAD_AUTH_MARKER = "FROGG_DOWNLOAD_AUTH_REQUIRED ";

export type DownloadHostKind = "gitlab" | "github" | "generic";
export type DownloadAuthScheme = "gitlab-token" | "bearer" | "basic";

export interface DownloadAuth {
  scheme: DownloadAuthScheme;
  /** Token, or the password for `basic`. */
  token: string;
  /** `basic` only. */
  username?: string;
}

export type DownloadTransfer = "host" | "client";

/** What the refused URL was: the release listing, the package itself, or its checksum. */
export type DownloadResource = "api" | "bundle" | "checksum";

export interface DownloadAuthMarker {
  status: number;
  url: string;
  resource: DownloadResource;
  /** The package URL, once the installer had resolved it; null while listing releases. */
  bundleUrl: string | null;
  authSent: boolean;
}

/** What the UI needs to explain a refused download and ask for a credential. */
export interface DownloadAuthFailure {
  kind: "download-auth";
  status: number;
  url: string;
  /** `scheme://host[:port]` the credential is for. */
  origin: string;
  host: DownloadHostKind;
  resource: DownloadResource;
  /** The package URL; a client-side download needs it, so it is offered only when known. */
  bundleUrl: string | null;
  /** True when a credential was sent and still refused: it is wrong or lacks the scope. */
  authSent: boolean;
  /** Where to create a token on this host, when it has a known page for that. */
  tokenUrl: string | null;
  /** The minimal scope to tick on that page, in the host's own words. */
  scope: string | null;
  /** The scheme a pasted token is sent with on this host. */
  scheme: DownloadAuthScheme;
}

export function parseDownloadAuthMarker(output: string): DownloadAuthMarker | null {
  const lines = output.split(/\r?\n/u);
  const line = lines[findLastIndex(lines, (entry) => entry.startsWith(DOWNLOAD_AUTH_MARKER))];
  if (!line) return null;
  try {
    const raw: unknown = JSON.parse(line.slice(DOWNLOAD_AUTH_MARKER.length));
    if (!raw || typeof raw !== "object") return null;
    const value = raw as Record<string, unknown>;
    if (typeof value.status !== "number" || typeof value.url !== "string") return null;
    if (!URL.canParse(value.url)) return null;
    return {
      status: value.status,
      url: value.url,
      resource: value.kind === "api" || value.kind === "checksum" ? value.kind : "bundle",
      bundleUrl:
        typeof value.bundleUrl === "string" && URL.canParse(value.bundleUrl)
          ? value.bundleUrl
          : null,
      authSent: value.authSent === true,
    };
  } catch {
    return null;
  }
}

/**
 * Names the kind of host behind a package URL. GitLab is recognised by its
 * API paths (any instance, self-hosted included), GitHub by its hostnames;
 * anything else is a generic HTTPS server that takes a bearer token.
 */
export function detectDownloadHost(url: string): {
  host: DownloadHostKind;
  origin: string;
} {
  const parsed = new URL(url);
  const hostname = parsed.hostname.toLowerCase();
  if (
    hostname === "github.com" ||
    hostname === "api.github.com" ||
    hostname.endsWith(".githubusercontent.com") ||
    hostname === "ghcr.io"
  )
    return { host: "github", origin: parsed.origin };
  if (/\/api\/v4\/(projects|groups|packages)\//u.test(parsed.pathname) || hostname === "gitlab.com")
    return { host: "gitlab", origin: parsed.origin };
  return { host: "generic", origin: parsed.origin };
}

/**
 * Whether a refusal is worth asking for a credential. 401/403 always are. A
 * 404 is only when nothing was sent and the host is one that answers 404 for
 * private resources (GitLab, GitHub); otherwise it is just "not found".
 */
export function isDownloadAuthRefusal(marker: DownloadAuthMarker): boolean {
  if (marker.status === 401 || marker.status === 403) return true;
  if (marker.status !== 404 || marker.authSent) return false;
  return detectDownloadHost(marker.url).host !== "generic";
}

export function describeDownloadAuthFailure(marker: DownloadAuthMarker): DownloadAuthFailure {
  const { host, origin } = detectDownloadHost(marker.url);
  const base = { kind: "download-auth" as const, ...marker, origin, host };
  switch (host) {
    case "gitlab":
      return {
        ...base,
        tokenUrl: `${origin}/-/user_settings/personal_access_tokens?name=daemon-download&scopes=read_api`,
        scope: "read_api",
        scheme: "gitlab-token",
      };
    case "github":
      return {
        ...base,
        // Release assets of a private repository need repository read access;
        // packages (ghcr / GitHub Packages) need read:packages.
        tokenUrl:
          "https://github.com/settings/tokens/new?scopes=repo,read:packages&description=daemon-download",
        scope: "repo (private release assets) or read:packages (GitHub Packages)",
        scheme: "bearer",
      };
    default:
      return { ...base, tokenUrl: null, scope: null, scheme: "bearer" };
  }
}

function headerSafe(value: string): boolean {
  return [...value].every((character) => {
    const code = character.charCodeAt(0);
    return code >= 32 && code !== 127;
  });
}

export function parseDownloadAuth(input: unknown): DownloadAuth | undefined {
  if (input == null) return undefined;
  if (typeof input !== "object" || Array.isArray(input))
    throw new Error("Download credentials are invalid.");
  const value = input as Record<string, unknown>;
  const scheme = value.scheme;
  if (scheme !== "gitlab-token" && scheme !== "bearer" && scheme !== "basic")
    throw new Error("Download credential type is invalid.");
  const token = typeof value.token === "string" ? value.token.trim() : "";
  if (!token || token.length > 4096 || !headerSafe(token))
    throw new Error("Download token is invalid.");
  const username = typeof value.username === "string" ? value.username.trim() : "";
  if (scheme === "basic" && (!username || username.includes(":") || !headerSafe(username)))
    throw new Error("Download user name is invalid.");
  return { scheme, token, ...(scheme === "basic" ? { username } : {}) };
}

export function parseDownloadTransfer(input: unknown): DownloadTransfer {
  if (input == null || input === "host") return "host";
  if (input === "client") return "client";
  throw new Error("Download transfer must be host or client.");
}

function base64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

/** HTTP header lines (no trailing newline) that carry the credential. */
export function downloadAuthHeaders(auth: DownloadAuth): string[] {
  switch (auth.scheme) {
    case "gitlab-token":
      return [`PRIVATE-TOKEN: ${auth.token}`];
    case "bearer":
      return [`Authorization: Bearer ${auth.token}`];
    case "basic":
      return [`Authorization: Basic ${base64(`${auth.username ?? ""}:${auth.token}`)}`];
  }
}

export function downloadAuthHeaderRecord(auth: DownloadAuth): Record<string, string> {
  return Object.fromEntries(
    downloadAuthHeaders(auth).map((line) => {
      const split = line.indexOf(": ");
      return [line.slice(0, split), line.slice(split + 2)];
    }),
  );
}

/** Every form a secret can take in output, so the deploy log can mask it. */
export function downloadAuthSecrets(auth: DownloadAuth | undefined): string[] {
  if (!auth) return [];
  return [
    auth.token,
    ...downloadAuthHeaders(auth).map((line) => line.slice(line.indexOf(": ") + 2)),
  ].filter((secret) => secret.length >= 4);
}

export function redactSecrets(text: string, secrets: readonly string[]): string {
  let result = text;
  for (const secret of secrets) result = result.split(secret).join("***");
  return result;
}

const HEREDOC = "__DOWNLOAD_AUTH_EOF__";

/**
 * Shell lines prepended to the installer on ssh's stdin. They write the
 * header file with `cat` and a quoted here-document, so the credential is in
 * no process's argv and in no shell history; `trap` removes it even if the
 * installer dies before its own cleanup is armed.
 */
export function downloadAuthPreamble(
  auth: DownloadAuth,
  origin: string,
  envPrefix: string,
): string {
  const headers = downloadAuthHeaders(auth);
  if (headers.some((line) => line.includes(HEREDOC) || !headerSafe(line)))
    throw new Error("Download token is invalid.");
  const quotedOrigin = `'${origin.replaceAll("'", "'\\''")}'`;
  return [
    `__download_auth="$(umask 077; mktemp "\${TMPDIR:-/tmp}/download-auth.XXXXXX")" || exit 1`,
    `trap 'rm -f "$__download_auth"' EXIT`,
    `cat > "$__download_auth" <<'${HEREDOC}'`,
    ...headers,
    HEREDOC,
    `export ${envPrefix}_DOWNLOAD_HEADER_FILE="$__download_auth" ${envPrefix}_DOWNLOAD_AUTH_ORIGIN=${quotedOrigin}`,
    "",
  ].join("\n");
}
