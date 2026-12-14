import {
  parseAnyConnectionOfferFromUrl,
  type AnyConnectionOffer,
  type ConnectionOfferV3,
} from "@frogg/protocol/connection-offer";
import { parseDirectPairingDeepLink, type DirectPairingLink } from "@frogg/protocol/device-access";
import { brand } from "@frogg/branding";
import { parseSshAuthMethods } from "@/components/remote-ssh-failure";
import { downloadAuthRetryInput, type DownloadAuthAnswer } from "./download-auth-session";
import type {
  SshDeployDownloadAuthFailure,
  SshDeployHardenResult,
  SshDeployPairCode,
  SshDeployProbe,
  SshDeployStartInput,
  SshDeployTarget,
} from "./ssh-deploy";
import {
  abortableSleep,
  CONNECT_RETRY_HINT,
  isSshConnectFailureText,
} from "@frogg/protocol/ssh-deploy/connect-retry";

/**
 * "Deploy to host": connect over SSH, detect the platform, install the daemon
 * with the branded installer, fetch a pairing code by running the daemon's CLI
 * over the same SSH session, then add the host. The SSH session is the trust
 * anchor: the offer it returns names the daemon (server id and public key),
 * and the network connection must prove it is that daemon.
 *
 * `tunnel` (the default) binds the daemon to loopback and connects through an
 * SSH tunnel, so nothing on the remote host's network can reach it at all;
 * `lan` binds all interfaces and claims it over the network with the offer's
 * single-use token, recording this device's name on the credential.
 *
 * Either way a fresh deploy runs a `secure` step first, which turns trusted
 * LAN off. Without it the installed daemon treats every peer on the remote
 * host's network as an owner with no pairing at all, and the pairing step
 * does not take that back — it adds a credential, it does not require one.
 */
export type DeployNetwork = "tunnel" | "lan";
export type DeployStepId = "connect" | "install" | "secure" | "pairCode" | "pair";
export type DeployStepStatus = "pending" | "running" | "done" | "skipped" | "failed";
export const DEPLOY_STEPS: readonly DeployStepId[] = [
  "connect",
  "install",
  "secure",
  "pairCode",
  "pair",
];

export type DeployErrorCode =
  | "ssh_failed"
  | "unsupported_platform"
  | "install_failed"
  | "download_auth_required"
  | "harden_failed"
  | "pair_code_unavailable"
  | "invalid_pair_code"
  | "fingerprint_mismatch"
  | "fingerprint_changed"
  | "server_mismatch"
  | "unreachable"
  | "claim_rejected"
  | "connect_failed"
  | "cancelled";

export class DeployToHostError extends Error {
  constructor(
    readonly step: DeployStepId,
    readonly code: DeployErrorCode,
    readonly detail: string,
  ) {
    super(detail);
    this.name = "DeployToHostError";
  }
}

export interface DeployToHostInput {
  target: SshDeployTarget;
  network: DeployNetwork;
  daemonPort: number;
  /** Release to install; the app's own version when omitted. */
  version?: string;
}

export interface DeployedHost {
  serverId: string;
  hostname: string | null;
  /** True when the daemon identity was checked against the SSH-issued offer. */
  verified: boolean;
  /**
   * True when this deploy left the daemon requiring a credential from LAN
   * clients. False when the host was already installed (its existing LAN
   * clients are left alone) or its CLI is too old to have the setting.
   */
  lanLockedDown: boolean;
  probe: SshDeployProbe;
}

export type { DownloadAuthAnswer } from "./download-auth-session";

/** What the SSH password prompt shows; `rejected` when a password was already refused. */
export interface SshPasswordRequest {
  host: string;
  rejected: boolean;
}

export interface DeployToHostDeps {
  /**
   * Asks the user for the SSH password after the host refused the keys but
   * offers password sign-in; null gives up. Called again if it is refused.
   */
  requestSshPassword?(request: SshPasswordRequest, signal: AbortSignal): Promise<string | null>;
  /**
   * Asks the user for registry credentials after a refused download; null
   * gives up. Called again if the credential is refused too.
   */
  requestDownloadAuth?(
    failure: SshDeployDownloadAuthFailure,
    signal: AbortSignal,
  ): Promise<DownloadAuthAnswer | null>;
  probe(target: SshDeployTarget): Promise<SshDeployProbe>;
  /** Waits before a retry; tests replace it. */
  sleep?(ms: number, signal: AbortSignal): Promise<void>;
  /** Resolves with where the installer verified the daemon, when it said. */
  install(
    input: SshDeployStartInput,
    signal: AbortSignal,
  ): Promise<{ listen: string | null } | void>;
  pairCode(target: SshDeployTarget): Promise<SshDeployPairCode>;
  /** Turns trusted LAN off on the deployed daemon; see `harden.ts`. */
  harden(target: SshDeployTarget): Promise<SshDeployHardenResult>;
  /** Adds (or refreshes) the Remote SSH connection and returns the daemon's identity. */
  connectTunnel(input: {
    host: string;
    sshPort?: number;
    daemonPort: number;
    identityFile?: string;
    /** The device credential the tunnel pairing returned, sent as the daemon password. */
    password?: string;
  }): Promise<{ serverId: string; hostname: string | null }>;
  /**
   * Redeems the daemon's pairing code through a loopback forward, so a
   * loopback-bound daemon still issues this device a real credential. Returns
   * null when the daemon offered nothing redeemable.
   */
  tunnelCredential(
    pairing: {
      offer: AnyConnectionOffer | null;
      link: DirectPairingLink | null;
    },
    input: { target: SshDeployTarget; daemonPort: number },
  ): Promise<string | null>;
  /** Redeems a v3 claim offer; the device label is recorded by the daemon. */
  claim(
    offer: ConnectionOfferV3,
    input: { endpointOverride?: string },
  ): Promise<{ serverId: string; hostname: string | null }>;
  /** Redeems a `<scheme>://pair/direct?…` link, which is what `<cli> pair` prints. */
  claimPairingLink(link: DirectPairingLink): Promise<{ serverId: string; hostname: string | null }>;
  fingerprint(daemonPublicKeyB64: string): Promise<string>;
  /** The key fingerprint already pinned to this server id, if any. */
  pinnedFingerprint(serverId: string): string | null;
  /** Pins the key on first deploy; never overwrites an existing pin. */
  pinFingerprint(serverId: string, fingerprint: string): Promise<void>;
}

const SUPPORTED_OS = new Set(["Linux", "Darwin"]);
const SUPPORTED_ARCH = new Set(["x86_64", "amd64", "aarch64", "arm64"]);

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isCancelled(error: unknown, signal: AbortSignal): boolean {
  return (
    signal.aborted ||
    (typeof error === "object" &&
      error !== null &&
      "cancelled" in error &&
      error.cancelled === true)
  );
}

function errorCode(error: unknown): string | null {
  return typeof error === "object" &&
    error !== null &&
    "code" in error &&
    typeof error.code === "string"
    ? error.code
    : null;
}

/** `SHA256:<base64, unpadded>` of the raw key bytes, as OpenSSH prints fingerprints. */
export async function daemonKeyFingerprint(
  daemonPublicKeyB64: string,
  digest: (bytes: Uint8Array) => Promise<ArrayBuffer> = (bytes) =>
    globalThis.crypto.subtle.digest("SHA-256", bytes.slice().buffer),
): Promise<string> {
  const binary = globalThis.atob(daemonPublicKeyB64.replace(/-/g, "+").replace(/_/g, "/"));
  const hash = new Uint8Array(await digest(Uint8Array.from(binary, (char) => char.charCodeAt(0))));
  let out = "";
  for (const byte of hash) out += String.fromCharCode(byte);
  return `SHA256:${globalThis.btoa(out).replace(/=+$/u, "")}`;
}

/**
 * Fingerprints are compared across two spellings: OpenSSH's `SHA256:<base64>`
 * and the daemon's `sha256:<base64url>`. Case, padding and the url-safe
 * alphabet are all normalised away so the same key compares equal.
 */
function normalizeFingerprint(value: string): string {
  return value
    .trim()
    .replace(/^sha256:/iu, "SHA256:")
    .replace(/-/gu, "+")
    .replace(/_/gu, "/")
    .replace(/=+$/u, "");
}

export type DeployFormError =
  | "hostRequired"
  | "invalidHost"
  | "invalidSshPort"
  | "invalidDaemonPort"
  | "invalidKeyFile"
  | "userRequired";

function parsePortText(text: string, fallback: number | undefined): number | undefined | null {
  const trimmed = text.trim();
  if (!trimmed) return fallback;
  if (!/^\d{1,5}$/u.test(trimmed)) return null;
  const port = Number(trimmed);
  return port >= 1 && port <= 65535 ? port : null;
}

const HOST_PATTERN = /^[^\s@-][^\s@]*$/u;

/**
 * The form's SSH target. A config entry submits its alias alone so `ssh`
 * resolves HostName, User, Port, IdentityFile and ProxyJump from the config;
 * the manual tab builds `user@host` plus port and an optional key file. The
 * key file rides the tunnel connection too, so the saved host reconnects with
 * the same key the deploy used.
 */
export function resolveDeployTarget(input: {
  mode: "config" | "manual";
  alias: string | null;
  host: string;
  user: string;
  sshPortText: string;
  identityFile: string;
  daemonPortText: string;
  network: DeployNetwork;
  defaultDaemonPort: number;
  /**
   * Credentials typed into the form, for the mobile app's SSH client, which
   * has no agent, key files or local user name to fall back to.
   */
  credentials?: { password: string; privateKey: string; passphrase: string };
}):
  | { ok: true; target: SshDeployTarget; daemonPort: number }
  | { ok: false; error: DeployFormError } {
  const daemonPort = parsePortText(input.daemonPortText, input.defaultDaemonPort);
  if (input.mode === "config") {
    const alias = input.alias?.trim() ?? "";
    if (!alias) return { ok: false, error: "hostRequired" };
    if (daemonPort == null) return { ok: false, error: "invalidDaemonPort" };
    return { ok: true, target: { host: alias }, daemonPort };
  }
  const host = input.host.trim();
  const user = input.user.trim();
  if (!host) return { ok: false, error: "hostRequired" };
  if (input.credentials && !user) return { ok: false, error: "userRequired" };
  if (!HOST_PATTERN.test(host) || (user && !HOST_PATTERN.test(user)))
    return { ok: false, error: "invalidHost" };
  const sshPort = parsePortText(input.sshPortText, undefined);
  if (sshPort === null) return { ok: false, error: "invalidSshPort" };
  if (daemonPort == null) return { ok: false, error: "invalidDaemonPort" };
  const identityFile = input.identityFile.trim();
  if (identityFile && !/^(~\/|\/|[A-Za-z]:[\\/])/u.test(identityFile))
    return { ok: false, error: "invalidKeyFile" };
  return {
    ok: true,
    target: {
      host: user ? `${user}@${host}` : host,
      ...(sshPort !== undefined ? { sshPort } : {}),
      ...(identityFile ? { identityFile } : {}),
      ...credentialFields(input.credentials),
    },
    daemonPort,
  };
}

function credentialFields(
  credentials: { password: string; privateKey: string; passphrase: string } | undefined,
): Pick<SshDeployTarget, "sshPassword" | "privateKey" | "privateKeyPassphrase"> {
  if (!credentials) return {};
  const privateKey = credentials.privateKey.trim();
  return {
    ...(credentials.password ? { sshPassword: credentials.password } : {}),
    ...(privateKey ? { privateKey } : {}),
    ...(privateKey && credentials.passphrase
      ? { privateKeyPassphrase: credentials.passphrase }
      : {}),
  };
}

/** The listen address the installer's service uses for each network choice. */
export function deployListenAddress(network: DeployNetwork, daemonPort: number): string {
  return `${network === "tunnel" ? "127.0.0.1" : "0.0.0.0"}:${daemonPort}`;
}

/** The action a re-run takes on this host: first deploy, upgrade, or reinstall. */
export function deployAction(
  probe: Pick<SshDeployProbe, "hasFrogg">,
  targetVersion: string | null,
): "deploy" | "upgrade" | "reinstall" {
  if (!probe.hasFrogg.installed) return "deploy";
  const current = probe.hasFrogg.version;
  return current && targetVersion && current === targetVersion.replace(/^v/u, "")
    ? "reinstall"
    : "upgrade";
}

interface StepContext {
  fail(code: DeployErrorCode, detail: string): never;
  signal: AbortSignal;
}

/**
 * Obtains the pairing code over SSH and checks it names the daemon we just
 * installed. SSH authenticates the host, but a tunnel still needs the code to
 * pair as owner and verify the daemon identity, so an unavailable code fails
 * both the tunnel and the LAN path.
 */
async function resolvePairing(
  input: DeployToHostInput,
  deps: DeployToHostDeps,
  context: StepContext,
): Promise<{
  code: SshDeployPairCode | null;
  offer: AnyConnectionOffer | null;
  link: DirectPairingLink | null;
}> {
  let code: SshDeployPairCode | null = null;
  try {
    code = await deps.pairCode(input.target);
  } catch (error) {
    context.fail("pair_code_unavailable", message(error));
  }
  if (!code) return { code: null, offer: null, link: null };

  // `<cli> pair` prints a direct pairing link; older daemons print the
  // `<scheme>://pair#offer=…` fragment, which stays supported as the fallback.
  const link = parseDirectPairingDeepLink(code.deepLink, brand.scheme);
  if (link) {
    if (
      code.fingerprint &&
      normalizeFingerprint(link.fingerprint) !== normalizeFingerprint(code.fingerprint)
    ) {
      context.fail("fingerprint_mismatch", `${code.fingerprint} ≠ ${link.fingerprint}`);
    }
    if (input.network === "lan" && !link.pairingCode && !link.claim) {
      context.fail("invalid_pair_code", "The pairing link carries no pairing code.");
    }
    return { code, offer: null, link };
  }

  let offer: AnyConnectionOffer | null = null;
  try {
    offer = parseAnyConnectionOfferFromUrl(code.deepLink);
  } catch (error) {
    context.fail("invalid_pair_code", message(error));
  }
  if (!offer) return context.fail("invalid_pair_code", code.deepLink);
  if (code.fingerprint) {
    const actual = await deps.fingerprint(offer.daemonPublicKeyB64);
    if (normalizeFingerprint(actual) !== normalizeFingerprint(code.fingerprint)) {
      context.fail("fingerprint_mismatch", `${code.fingerprint} ≠ ${actual}`);
    }
  }
  if (input.network === "lan" && offer.v !== 3) {
    context.fail("pair_code_unavailable", "The daemon offered relay pairing only.");
  }
  return { code, offer, link: null };
}

/**
 * Turns trusted LAN off on a host this deploy just installed, and reports
 * whether the daemon now requires a credential from network clients. A host
 * that already had the daemon is left as it is: its operator may be relying
 * on LAN clients that this would disconnect.
 */
async function lockDownHost(
  input: DeployToHostInput,
  probe: SshDeployProbe,
  deps: DeployToHostDeps,
  context: StepContext,
  onStep: (step: DeployStepId, status: DeployStepStatus) => void,
): Promise<boolean> {
  if (deployAction(probe, null) !== "deploy") {
    onStep("secure", "skipped");
    return false;
  }
  let hardened: SshDeployHardenResult;
  try {
    hardened = await deps.harden(input.target);
  } catch (error) {
    if (isCancelled(error, context.signal)) throw error;
    return context.fail("harden_failed", message(error));
  }
  onStep("secure", hardened.unsupported ? "skipped" : "done");
  return !hardened.trustLan;
}

/**
 * What the SSH channel says this daemon is: its server id and key
 * fingerprint, from whichever of the two pairing-code spellings it printed.
 */
function pairedIdentity(pairing: {
  code: SshDeployPairCode | null;
  offer: AnyConnectionOffer | null;
  link: DirectPairingLink | null;
}): { serverId: string | null; fingerprint: string | null } {
  return {
    serverId: pairing.offer?.serverId ?? pairing.link?.serverId ?? null,
    fingerprint: pairing.link?.fingerprint ?? pairing.code?.fingerprint ?? null,
  };
}

/**
 * Trust on first use for the daemon's key.
 *
 * The fingerprint itself arrives over the same SSH channel it is checked
 * against, so on a first deploy it proves only that the pairing link and the
 * CLI agree — it adds nothing over trusting SSH. Pinning is what makes it
 * worth anything later: once a server id has a key recorded, a re-deploy that
 * finds a different key for that same id is refused rather than silently
 * re-paired, which is what a swapped or impersonated host looks like.
 */
function checkPinnedFingerprint(
  pairing: {
    code: SshDeployPairCode | null;
    offer: AnyConnectionOffer | null;
    link: DirectPairingLink | null;
  },
  deps: DeployToHostDeps,
  context: StepContext,
): void {
  const { serverId, fingerprint } = pairedIdentity(pairing);
  if (!serverId || !fingerprint) return;
  const pinned = deps.pinnedFingerprint(serverId);
  if (pinned && normalizeFingerprint(pinned) !== normalizeFingerprint(fingerprint)) {
    context.fail("fingerprint_changed", `${pinned} ≠ ${fingerprint}`);
  }
}

/** Records the key for this server id, so a later deploy can detect a change. */
async function pinOnFirstDeploy(
  pairing: {
    code: SshDeployPairCode | null;
    offer: AnyConnectionOffer | null;
    link: DirectPairingLink | null;
  },
  serverId: string,
  deps: DeployToHostDeps,
): Promise<void> {
  const { fingerprint } = pairedIdentity(pairing);
  if (fingerprint) await deps.pinFingerprint(serverId, fingerprint);
}

/** Adds the host: a tunnel connection, or a claim redeemed over the network. */
async function performPairing(
  input: DeployToHostInput,
  deps: DeployToHostDeps,
  context: StepContext,
  pairing: {
    code: SshDeployPairCode | null;
    offer: AnyConnectionOffer | null;
    link: DirectPairingLink | null;
  },
): Promise<{
  serverId: string;
  hostname: string | null;
  credentialed: boolean;
}> {
  try {
    if (input.network === "tunnel") {
      // Pair over the tunnel rather than trusting the loopback socket: the
      // credential is what makes revocation, roles and presence work here.
      const credential = await retryOnConnectFailure(
        context.signal,
        () =>
          deps.tunnelCredential(pairing, {
            target: input.target,
            daemonPort: input.daemonPort,
          }),
        deps.sleep,
      );
      const connected = await retryOnConnectFailure(
        context.signal,
        () =>
          deps.connectTunnel({
            host: input.target.host,
            ...(input.target.sshPort === undefined ? {} : { sshPort: input.target.sshPort }),
            ...(input.target.identityFile === undefined
              ? {}
              : { identityFile: input.target.identityFile }),
            daemonPort: input.daemonPort,
            ...(credential ? { password: credential } : {}),
          }),
        deps.sleep,
      );
      return { ...connected, credentialed: credential !== null };
    }
    const { code, offer, link } = pairing;
    if (link) return { ...(await deps.claimPairingLink(link)), credentialed: true };
    const endpointOverride = code?.host && code.port ? `${code.host}:${code.port}` : undefined;
    const claimed = await deps.claim(
      offer as ConnectionOfferV3,
      endpointOverride ? { endpointOverride } : {},
    );
    return { ...claimed, credentialed: true };
  } catch (error) {
    if (isCancelled(error, context.signal)) throw error;
    return context.fail(claimErrorCode(error), message(error));
  }
}

function claimErrorCode(error: unknown): DeployErrorCode {
  switch (errorCode(error)) {
    case "identity_mismatch":
      return "server_mismatch";
    case "unreachable":
      return "unreachable";
    case "token_rejected":
    case "expired":
      return "claim_rejected";
    default:
      return "connect_failed";
  }
}

const MAX_DOWNLOAD_AUTH_ATTEMPTS = 4;

function downloadAuthFailureOf(error: unknown): SshDeployDownloadAuthFailure | null {
  return typeof error === "object" && error !== null && "downloadAuth" in error
    ? ((error as { downloadAuth?: SshDeployDownloadAuthFailure }).downloadAuth ?? null)
    : null;
}

/**
 * Runs the installer; when the package download is refused, asks for a
 * credential (or for the app to download it and upload it over SSH) and runs
 * it again, until it gets through or the user gives up.
 */
async function installWithDownloadAuth(
  input: DeployToHostInput,
  deps: DeployToHostDeps,
  context: StepContext,
): Promise<string | null> {
  const base: SshDeployStartInput = {
    ...input.target,
    method: "native",
    listen: deployListenAddress(input.network, input.daemonPort),
    ...(input.version ? { version: input.version } : {}),
  };
  let extra: Partial<SshDeployStartInput> = {};
  for (let attempt = 1; ; attempt += 1) {
    try {
      const result = await deps.install({ ...base, ...extra }, context.signal);
      return result?.listen ?? null;
    } catch (error) {
      if (isCancelled(error, context.signal)) throw error;
      const failure = downloadAuthFailureOf(error);
      if (!failure) return context.fail("install_failed", message(error));
      if (!deps.requestDownloadAuth || attempt >= MAX_DOWNLOAD_AUTH_ATTEMPTS)
        return context.fail("download_auth_required", message(error));
      const answer = await deps.requestDownloadAuth(failure, context.signal);
      context.signal.throwIfAborted();
      if (!answer) return context.fail("download_auth_required", message(error));
      extra = downloadAuthRetryInput(failure, answer);
    }
  }
}

/** `127.0.0.1:9989` → 9989; null when it is not a host:port. */
export function portOfListen(listen: string | null): number | null {
  const port = Number(listen?.slice(listen.lastIndexOf(":") + 1));
  return Number.isInteger(port) && port > 0 && port < 65536 ? port : null;
}

/**
 * The pairing forward and the saved connection each open a new SSH
 * connection. A host that limits them (`ufw limit`: 6 per 30 s) drops one
 * silently; wait out the window once and try again.
 */
export const TUNNEL_CONNECT_RETRY_MS = 30_000;
async function retryOnConnectFailure<T>(
  signal: AbortSignal,
  run: () => Promise<T>,
  sleep: (ms: number, signal: AbortSignal) => Promise<void> = abortableSleep,
): Promise<T> {
  try {
    return await run();
  } catch (error) {
    if (signal.aborted || !isSshConnectFailureText(message(error))) throw error;
    await sleep(TUNNEL_CONNECT_RETRY_MS, signal);
    try {
      return await run();
    } catch (retryError) {
      if (!isSshConnectFailureText(message(retryError))) throw retryError;
      throw new Error(`${message(retryError)} ${CONNECT_RETRY_HINT}`, { cause: retryError });
    }
  }
}

const MAX_SSH_PASSWORD_ATTEMPTS = 3;

/** True when ssh refused us but the server would take a password. */
function wantsSshPassword(error: unknown): boolean {
  const methods = parseSshAuthMethods(message(error)) ?? [];
  return methods.some((method) => method === "password" || method === "keyboard-interactive");
}

/**
 * Probes the host; when ssh is refused and the server offers password
 * sign-in, asks for the password and probes again, until it gets in or the
 * user gives up. Returns the target that worked, so later steps reuse it.
 */
async function probeWithSshPassword(
  input: DeployToHostInput,
  deps: DeployToHostDeps,
  context: StepContext,
): Promise<{ probe: SshDeployProbe; target: SshDeployTarget }> {
  let password: string | undefined;
  for (let attempt = 0; ; attempt += 1) {
    const target = password ? { ...input.target, sshPassword: password } : input.target;
    try {
      return { probe: await deps.probe(target), target };
    } catch (error) {
      if (isCancelled(error, context.signal)) throw error;
      if (
        !deps.requestSshPassword ||
        !wantsSshPassword(error) ||
        attempt >= MAX_SSH_PASSWORD_ATTEMPTS
      )
        return context.fail("ssh_failed", message(error));
      const answer = await deps.requestSshPassword(
        {
          host: target.host,
          rejected: attempt > 0 || Boolean(target.sshPassword),
        },
        context.signal,
      );
      context.signal.throwIfAborted();
      if (!answer) return context.fail("ssh_failed", message(error));
      password = answer;
    }
  }
}

export async function runDeployToHost(
  requested: DeployToHostInput,
  deps: DeployToHostDeps,
  options: {
    signal: AbortSignal;
    onStep: (step: DeployStepId, status: DeployStepStatus) => void;
    /** The platform report, as soon as SSH answers (labels the install as deploy or upgrade). */
    onProbe?: (probe: SshDeployProbe) => void;
  },
): Promise<DeployedHost> {
  const { signal, onStep } = options;
  let step: DeployStepId = "connect";
  const begin = (next: DeployStepId) => {
    signal.throwIfAborted();
    step = next;
    onStep(next, "running");
  };
  const fail = (code: DeployErrorCode, detail: string): never => {
    throw new DeployToHostError(step, code, detail);
  };
  const context: StepContext = { fail, signal };

  try {
    begin("connect");
    const connected = await probeWithSshPassword(requested, deps, context);
    const probe = connected.probe;
    // Later steps reuse the target that got in, password included.
    const input = { ...requested, target: connected.target };
    options.onProbe?.(probe);
    if (!SUPPORTED_OS.has(probe.os) || !SUPPORTED_ARCH.has(probe.arch)) {
      fail("unsupported_platform", [probe.os, probe.arch].filter(Boolean).join(" "));
    }
    onStep("connect", "done");

    begin("install");
    const listen = await installWithDownloadAuth(input, deps, context);
    // Connect where the daemon really answered, not where we asked it to
    // listen: an upgrade can keep a port, and an older app can disagree.
    const verifiedPort = portOfListen(listen);
    if (verifiedPort !== null) input.daemonPort = verifiedPort;
    onStep("install", "done");

    // Lock the box down before a pairing code exists, so the window in which
    // the daemon is both reachable and unauthenticated is never opened. Only
    // on a first deploy: flipping the setting on a host that was already
    // running would cut off LAN clients the operator is relying on.
    begin("secure");
    const lanLockedDown = await lockDownHost(input, probe, deps, context, onStep);

    begin("pairCode");
    const pairing = await resolvePairing(input, deps, context);
    checkPinnedFingerprint(pairing, deps, context);
    onStep("pairCode", pairing.code ? "done" : "skipped");

    begin("pair");
    const { credentialed, ...paired } = await performPairing(input, deps, context, pairing);
    const expectedServerId = pairing.offer?.serverId ?? pairing.link?.serverId ?? null;
    if (expectedServerId && paired.serverId !== expectedServerId) {
      fail("server_mismatch", `${paired.serverId} ≠ ${expectedServerId}`);
    }
    await pinOnFirstDeploy(pairing, paired.serverId, deps);
    onStep("pair", "done");
    // Verified means the daemon SSH named issued *this device* a credential,
    // not merely that SSH reached a daemon.
    return {
      ...paired,
      verified: credentialed && (pairing.offer !== null || pairing.link !== null),
      lanLockedDown,
      probe,
    };
  } catch (error) {
    if (error instanceof DeployToHostError) {
      onStep(error.step, "failed");
      throw error;
    }
    onStep(step, "failed");
    if (isCancelled(error, signal)) throw new DeployToHostError(step, "cancelled", "Cancelled");
    throw new DeployToHostError(step, "connect_failed", message(error));
  }
}
