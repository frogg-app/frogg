import {
  buildInstallCommand,
  parseMethod,
  parseRequest,
  parseTarget,
  record,
  shellQuote,
  type DeployBrand,
  type DeployMethod,
  type SshTarget,
} from "./args.js";
import { parseProbeOutput } from "./probe.js";
import {
  DOWNLOAD_AUTH_MARKER,
  describeDownloadAuthFailure,
  isDownloadAuthRefusal,
  downloadAuthPreamble,
  downloadAuthSecrets,
  parseDownloadAuthMarker,
  redactSecrets,
  type DownloadAuth,
  type DownloadAuthFailure,
} from "./download-auth.js";
import type { ExecuteScript, SshForward, SshForwards } from "./execute.js";
import type { PairCodeResult } from "./pair-code.js";
import type { HardenResult } from "./harden.js";
import { findLastIndex } from "./lines.js";
import { withConnectRetry } from "./connect-retry.js";

/** The installer prints this with the address it verified the daemon on. */
export const DAEMON_LISTEN_MARKER = "FROGG_DAEMON_LISTEN ";

export type DeployEvent =
  | { jobId: string; kind: "log"; text: string; stream: "stdout" | "stderr" }
  | { jobId: string; kind: "done"; text: string; listen?: string }
  | {
      jobId: string;
      kind: "error";
      detail: string;
      cancelled: boolean;
      failure?:
        | {
            kind: "ssh-auth";
            methods: string[];
            passwordTried: boolean;
          }
        | (DownloadAuthFailure & {
            /** This app can download the package itself and upload it over SSH. */
            clientTransfer: boolean;
          });
    };

/** A package this computer downloaded, ready to upload; see `ManagerOptions.fetchBundle`. */
export interface FetchedBundle {
  /** File name, already checked to be a plain `[A-Za-z0-9._+-]` name. */
  name: string;
  sha256: string;
  open(): AsyncIterable<Uint8Array>;
  cleanup(): void;
}
interface ManagerOptions {
  execute: ExecuteScript;
  brand: DeployBrand;
  defaultVersion: string;
  probeScript: string;
  script(method: DeployMethod, uninstall?: boolean): string;
  emit(event: DeployEvent): void;
  jobTimeoutMs?: number;
  /** Pauses before re-running a step ssh could not connect for; see `connect-retry.ts`. */
  connectRetryDelaysMs?: readonly number[];
  /** The pairing-code script (already branded) and its output parser. */
  pairCode?: { script: string; parse(stdout: string): PairCodeResult };
  /** The lock-down script (already branded) and its output parser; see `harden.ts`. */
  harden?: { script: string; parse(stdout: string): HardenResult };
  /** Opens short-lived loopback forwards so a tunnel deploy can pair; see `forward.ts`. */
  forwards?: SshForwards;
  /**
   * Downloads the daemon package on this computer (with `auth`, if given) so
   * it can be uploaded over SSH. Absent where the app cannot (mobile), which
   * hides the "download on this computer" choice.
   */
  fetchBundle?(input: {
    url: string;
    auth?: DownloadAuth;
    signal: AbortSignal;
    log(text: string): void;
  }): Promise<FetchedBundle>;
  /** Job ids only need to be unique within this manager. */
  createJobId?: () => string;
}

interface JobExtras {
  /** Masked out of every log line and error the job emits. */
  secrets: string[];
  /** Runs before the install (an upload); returns script lines to prepend. */
  prepare?(jobId: string, signal: AbortSignal): Promise<string>;
}

let jobCounter = 0;
function defaultJobId(): string {
  jobCounter += 1;
  return `deploy-${Date.now().toString(36)}-${jobCounter}-${Math.random()
    .toString(36)
    .slice(2, 10)}`;
}

export class DeployManager {
  private jobs = new Map<string, AbortController>();
  private probes = new Set<AbortController>();
  private earlyPairCode: { key: string; at: number; result: PairCodeResult } | null = null;

  private takeEarlyPairCode(target: SshTarget): PairCodeResult | null {
    const early = this.earlyPairCode;
    this.earlyPairCode = null;
    if (!early || early.key !== targetKey(target) || Date.now() - early.at > 60_000) return null;
    return early.result;
  }

  /** Every SSH step goes through this: it rides out hosts that rate-limit connections. */
  private readonly execute: ExecuteScript;

  constructor(private readonly options: ManagerOptions) {
    this.execute = withConnectRetry(
      options.execute,
      options.connectRetryDelaysMs ? { delaysMs: options.connectRetryDelaysMs } : {},
    );
  }

  async probe(args: unknown): Promise<Record<string, unknown>> {
    const target = parseTarget(args);
    const controller = new AbortController();
    this.probes.add(controller);
    try {
      const result = await this.execute({
        target,
        command: "sh -s",
        script: this.options.probeScript,
        signal: controller.signal,
        timeoutMs: 45000,
      });
      if (result.code !== 0)
        throw new Error(result.stderr.trim() || `SSH probe exited with code ${result.code}`);
      return parseProbeOutput(result.stdout);
    } finally {
      this.probes.delete(controller);
    }
  }

  /** Runs the daemon's pairing command over SSH; see `pair-code.ts` for the contract. */
  async pairCode(args: unknown): Promise<PairCodeResult> {
    const adapter = this.options.pairCode;
    if (!adapter) throw new Error("Pairing over SSH is unavailable in this build.");
    const target = parseTarget(args);
    // Fetched in the lock-down's session moments ago: no second connection.
    const early = this.takeEarlyPairCode(target);
    if (early) return early;
    const controller = new AbortController();
    this.probes.add(controller);
    try {
      const result = await this.execute({
        target,
        command: "sh -s",
        script: adapter.script,
        signal: controller.signal,
        timeoutMs: 45000,
      });
      if (result.code !== 0)
        throw new Error(result.stderr.trim() || `Pairing command exited with code ${result.code}`);
      return adapter.parse(result.stdout);
    } finally {
      this.probes.delete(controller);
    }
  }

  /**
   * Turns trusted LAN off on the deployed daemon; see `harden.ts` for why the
   * deploy does this before it mints a pairing code.
   */
  async harden(args: unknown): Promise<HardenResult> {
    const adapter = this.options.harden;
    if (!adapter) throw new Error("Locking down a host is unavailable in this build.");
    const target = parseTarget(args);
    const controller = new AbortController();
    this.probes.add(controller);
    try {
      const pair = this.options.pairCode;
      // The pairing code is always the next step: fetch it in this session,
      // after the lock-down succeeded, so hosts that limit new SSH
      // connections see one fewer.
      const result = await this.execute({
        target,
        command: "sh -s",
        script: pair ? combineHardenAndPair(adapter.script, pair.script) : adapter.script,
        signal: controller.signal,
        timeoutMs: 45000,
      });
      const [hardenOut, pairPart] = splitPairPart(result.stdout);
      if (result.code !== 0)
        throw new Error(result.stderr.trim() || `Lock-down exited with code ${result.code}`);
      const hardened = adapter.parse(hardenOut);
      if (pair && pairPart?.code === 0) {
        try {
          this.earlyPairCode = {
            key: targetKey(target),
            at: Date.now(),
            result: pair.parse(pairPart.stdout),
          };
        } catch {
          // Unparsed: the pairing step runs its own command instead.
        }
      }
      return hardened;
    } finally {
      this.probes.delete(controller);
    }
  }

  /**
   * Opens a loopback forward to the deployed daemon so the app can redeem its
   * pairing code over the tunnel; see `forward.ts`. Always paired with
   * `closeForward`, which the caller runs whether pairing succeeded or not.
   */
  async openForward(args: unknown): Promise<SshForward> {
    const forwards = this.options.forwards;
    if (!forwards) throw new Error("Pairing over a tunnel is unavailable in this build.");
    const target = parseTarget(args);
    const daemonPort = record(args).daemonPort;
    if (
      typeof daemonPort !== "number" ||
      !Number.isInteger(daemonPort) ||
      daemonPort < 1 ||
      daemonPort > 65535
    )
      throw new Error("Daemon port must be between 1 and 65535.");
    return forwards.open(target, daemonPort);
  }

  closeForward(args: unknown): { closed: boolean } {
    const forwardId = record(args).forwardId;
    if (typeof forwardId !== "string" || !forwardId) throw new Error("forwardId is required");
    return this.options.forwards?.close(forwardId) ?? { closed: false };
  }

  start(args: unknown): { jobId: string } {
    const request = parseRequest(args, this.options.defaultVersion, this.options.brand);
    const command = buildInstallCommand(request, this.options.brand);
    const script = this.options.script(request.method);
    const auth = request.downloadAuth;
    const secrets = downloadAuthSecrets(auth);
    if (request.transfer === "client") {
      const fetchBundle = this.options.fetchBundle;
      if (!fetchBundle)
        throw new Error("Downloading on this computer is unavailable in this build.");
      const url = request.bundleUrl as string;
      return this.launch(request.target, command, script, {
        secrets,
        prepare: (jobId, signal) =>
          this.uploadBundle(jobId, request.target, url, auth, fetchBundle, signal),
      });
    }
    let preamble = "";
    if (auth && request.method === "native") {
      // parseRequest guarantees an origin whenever there is a credential.
      preamble = downloadAuthPreamble(
        auth,
        request.downloadAuthOrigin as string,
        this.options.brand.envPrefix,
      );
    }
    return this.launch(request.target, command, `${preamble}${script}`, {
      secrets,
    });
  }

  /**
   * Downloads the package here and uploads it into a private temporary
   * directory on the host; returns the script lines that point the installer
   * at it (with its checksum) and have the installer delete it afterwards.
   */
  private async uploadBundle(
    jobId: string,
    target: SshTarget,
    url: string,
    auth: DownloadAuth | undefined,
    fetchBundle: NonNullable<ManagerOptions["fetchBundle"]>,
    signal: AbortSignal,
  ): Promise<string> {
    const log = (text: string) => this.options.emit({ jobId, kind: "log", text, stream: "stdout" });
    const bundle = await fetchBundle({
      url,
      ...(auth ? { auth } : {}),
      signal,
      log,
    });
    try {
      if (!/^[A-Za-z0-9._+-]{1,200}$/u.test(bundle.name) || !/^[0-9a-f]{64}$/u.test(bundle.sha256))
        throw new Error("The downloaded package has an unexpected name or checksum.");
      log(`uploading ${bundle.name} to the host`);
      const result = await this.execute({
        target,
        command: `d="$(umask 077; mktemp -d "\${TMPDIR:-/tmp}/bundle-upload.XXXXXX")" && cat > "$d/${bundle.name}" && printf 'UPLOAD_DIR %s\\n' "$d"`,
        script: "",
        body: bundle.open(),
        signal,
        timeoutMs: this.options.jobTimeoutMs ?? 30 * 60 * 1000,
      });
      const dir = /^UPLOAD_DIR (\/\S+)$/mu.exec(result.stdout)?.[1];
      if (result.code !== 0 || !dir)
        throw new Error(result.stderr.trim() || `Upload exited with code ${result.code}`);
      const file = `${dir}/${bundle.name}`;
      const prefix = this.options.brand.envPrefix;
      return [
        `printf '%s  %s\\n' '${bundle.sha256}' '${bundle.name}' > ${shellQuote(
          `${file}.sha256`,
        )} || exit 1`,
        `export ${prefix}_BUNDLE_FILE=${shellQuote(file)} ${prefix}_BUNDLE_FILE_TEMPORARY=1`,
        "",
      ].join("\n");
    } finally {
      bundle.cleanup();
    }
  }
  uninstall(args: unknown): { jobId: string } {
    return this.launch(parseTarget(args), "bash -s", this.options.script(parseMethod(args), true));
  }
  cancel(args: unknown): { cancelled: boolean } {
    const jobId = record(args).jobId;
    if (typeof jobId !== "string" || !jobId) throw new Error("jobId is required");
    const controller = this.jobs.get(jobId);
    controller?.abort();
    return { cancelled: Boolean(controller) };
  }
  cancelAll(): void {
    for (const controller of [...this.jobs.values(), ...this.probes]) controller.abort();
    this.options.forwards?.closeAll();
  }

  private launch(
    target: SshTarget,
    command: string,
    script: string,
    extra: JobExtras = { secrets: [] },
  ): { jobId: string } {
    const jobId = (this.options.createJobId ?? defaultJobId)();
    const controller = new AbortController();
    this.jobs.set(jobId, controller);
    // Defer until the invoke result containing jobId can reach the renderer.
    setTimeout(() => void this.run(jobId, target, command, script, controller, extra), 0);
    return { jobId };
  }
  private async run(
    jobId: string,
    target: SshTarget,
    command: string,
    script: string,
    controller: AbortController,
    extra: JobExtras = { secrets: [] },
  ): Promise<void> {
    const redact = (text: string) => redactSecrets(text, extra.secrets);
    try {
      // Where the installer verified the daemon; the app connects there.
      let listen: string | undefined;
      const preamble = extra.prepare ? await extra.prepare(jobId, controller.signal) : "";
      controller.signal.throwIfAborted();
      const result = await this.execute({
        target,
        command,
        script: `${preamble}${script}`,
        signal: controller.signal,
        timeoutMs: this.options.jobTimeoutMs ?? 30 * 60 * 1000,
        onLine: (stream, text) => {
          // The marker is for this engine; the installer's own error line follows it.
          if (text.startsWith(DOWNLOAD_AUTH_MARKER)) return;
          if (text.startsWith(DAEMON_LISTEN_MARKER)) {
            listen = text.slice(DAEMON_LISTEN_MARKER.length).trim() || listen;
            return;
          }
          this.options.emit({ jobId, kind: "log", text: redact(text), stream });
        },
      });
      if (controller.signal.aborted) throw new Error("Cancelled");
      const parsed = result.code !== 0 ? parseDownloadAuthMarker(result.stderr) : null;
      const marker = parsed && isDownloadAuthRefusal(parsed) ? parsed : null;
      if (marker) {
        const detail = result.stderr
          .split(/\r?\n/u)
          .findLast((line) => line.trim() && !line.startsWith(DOWNLOAD_AUTH_MARKER));
        this.options.emit({
          jobId,
          kind: "error",
          detail: redact(detail?.trim() || `Download refused (HTTP ${marker.status})`),
          cancelled: false,
          failure: {
            ...describeDownloadAuthFailure(marker),
            clientTransfer: Boolean(
              marker.bundleUrl && this.options.fetchBundle && this.options.execute.supportsBody,
            ),
          },
        });
      } else if (result.code !== 0) {
        const methods =
          result.stderr.match(/Permission denied \(([^)]+)\)/iu)?.[1].split(",") ?? [];
        this.options.emit({
          jobId,
          kind: "error",
          // A marker this engine did not act on (e.g. a 404 with a credential
          // sent: the package really is missing) is not for people to read.
          detail:
            redact(
              result.stderr
                .split(/\r?\n/u)
                .filter((line) => !line.startsWith(DOWNLOAD_AUTH_MARKER))
                .join("\n")
                .trim(),
            ) || `SSH exited with code ${result.code}`,
          cancelled: false,
          ...(methods.some((method) => method === "password" || method === "keyboard-interactive")
            ? {
                failure: {
                  kind: "ssh-auth",
                  methods,
                  passwordTried: Boolean(target.sshPassword),
                } as const,
              }
            : {}),
        });
      } else
        this.options.emit({
          jobId,
          kind: "done",
          text: "Finished",
          ...(listen ? { listen } : {}),
        });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      this.options.emit({
        jobId,
        kind: "error",
        detail: controller.signal.aborted ? "Cancelled" : redact(message),
        cancelled: controller.signal.aborted,
      });
    } finally {
      this.jobs.delete(jobId);
    }
  }
}

const PAIR_PART_MARKER = "FROGG_PAIR_PART ";

/** Lock-down, then (only if it succeeded) the pairing command, in one session. */
function combineHardenAndPair(harden: string, pair: string): string {
  return [
    "( ",
    harden,
    "\n)",
    "frogg_status=$?",
    'if [ "$frogg_status" -eq 0 ]; then',
    "  ( ",
    pair,
    "\n  )",
    `  printf '\\n${PAIR_PART_MARKER}%s\\n' "$?"`,
    "fi",
    'exit "$frogg_status"',
    "",
  ].join("\n");
}

/** Splits the combined output: lock-down's stdout, then the pairing part if it ran. */
function splitPairPart(stdout: string): [string, { code: number; stdout: string } | null] {
  const lines = stdout.split(/\r?\n/u);
  const end = findLastIndex(lines, (line) => line.startsWith(PAIR_PART_MARKER));
  if (end < 0) return [stdout, null];
  const code = Number(lines[end].slice(PAIR_PART_MARKER.length).trim());
  // The pairing command's output sits between lock-down's and the marker;
  // lock-down's parser reads its own marker line, so pass everything before
  // the end marker to both and let each find its own.
  const before = lines.slice(0, end).join("\n");
  return [before, { code: Number.isInteger(code) ? code : 1, stdout: before }];
}

function targetKey(target: SshTarget): string {
  return JSON.stringify([target.host, target.sshPort ?? null, target.identityFile ?? null]);
}
