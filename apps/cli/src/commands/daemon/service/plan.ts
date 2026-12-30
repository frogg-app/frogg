import { brand } from "@frogg/branding";
import path from "node:path";
import { SERVICE_UNIT_VERSION, SERVICE_UNIT_VERSION_KEY } from "@frogg/server";

export const brandEnvKey = (suffix: string) => `${brand.envPrefix}_${suffix}`;

/**
 * What "start Frogg when I log in" means on each platform, as data: a file to
 * write and commands to run. Pure — the caller supplies the home directory,
 * environment, and the command that starts the daemon — so the generated unit,
 * plist, and Windows command line are all testable against a scratch home.
 *
 * The Linux unit is the one `deploy/install.sh` writes, ported here so a host
 * that was set up by hand gets the same service as one set up by the installer.
 */
export const SERVICE_NAME = brand.serviceName;
/** The status/admin page's own unit: up while the daemon is down (`frogg supervisor`). */
export const SUPERVISOR_SERVICE_NAME = `${brand.serviceName}-supervisor`;
export const LAUNCHD_LABEL = brand.launchdLabel;
/**
 * The per-user Run key value that starts the daemon at login on Windows. It is
 * the brand's service slug, so it never contains a space.
 */
export const WINDOWS_RUN_VALUE = brand.serviceName;
export const WINDOWS_RUN_KEY = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/**
 * Earlier builds registered an ONLOGON scheduled task under this name. Creating
 * one needs an elevated prompt, so on a normal account it failed silently and
 * nothing started at login; it is only removed now, never created.
 */
export const LEGACY_WINDOWS_TASK_NAME = `${brand.name} Daemon`;
export const DEFAULT_SERVICE_LISTEN = `${brand.daemon.bindHost}:${brand.daemonPort}`;

export type ServicePlatform = "linux" | "darwin" | "win32";

export interface ServiceCommand {
  program: string;
  args: string[];
  /** A failure is expected on some machines (clearing a registration that may not exist). */
  optional?: boolean;
  /** Pass `args` to the Windows process untouched, for `cmd.exe /s /c` quoting. */
  verbatim?: boolean;
}

export interface ServicePlanInput {
  platform: ServicePlatform;
  /** The user's home directory (`os.homedir()` in production). */
  homeDir: string;
  env: NodeJS.ProcessEnv;
  /** How to start the daemon in the foreground. */
  command: ServiceCommand;
  listen: string;
  /** Only explicit launch overrides should mask future config.json edits. */
  persistListen?: boolean;
  /**
   * Start the web client with the daemon by default. Off for new services; an installed one
   * that had it keeps it, so an update does not take a browser-only user's access away.
   */
  webUi?: boolean;
  /** Written into the unit as `FROGG_HOME` when the caller pinned one. */
  froggHome?: string;
  /** Prepended to the service's PATH so agent CLIs stay visible to the daemon. */
  pathPrepend?: string;
  /** How to start the supervisor in the foreground; Linux installs it as a second unit. */
  supervisorCommand?: ServiceCommand;
}

export interface ServiceFile {
  path: string;
  contents: string;
}

export interface ServicePlan {
  platform: ServicePlatform;
  label: string;
  /** The unit, plist or Windows launcher script to write. */
  file: ServiceFile | null;
  /** Commands that register and start the service, in order; any non-optional failure fails the install. */
  install: ServiceCommand[];
  /** Commands that stop and deregister it, in order. Failures are tolerated. */
  uninstall: ServiceCommand[];
  /** Shown after a successful install; empty when there is nothing to add. */
  hints: string[];
  /** Run after a successful install; on failure `lingerHint` is shown instead. */
  linger?: ServiceCommand;
  /** Further unit files written next to `file` (the supervisor unit), removed on uninstall. */
  extraFiles?: ServiceFile[];
}

export const LINGER_HINT =
  "To keep the daemon running after you log out: sudo loginctl enable-linger $(id -un)";

/** One argument for a `.cmd` line: always quoted, with `%` doubled so nothing expands. */
function batchQuote(value: string): string {
  if (value.includes('"') || /[\r\n]/.test(value)) {
    throw new Error(`Cannot start the daemon at login from a path containing quotes: ${value}`);
  }
  return `"${value.replaceAll("%", "%%")}"`;
}

function windowsLauncherPath(input: ServicePlanInput): string {
  const home = input.froggHome ?? path.join(input.homeDir, brand.homeDir);
  return path.join(home, "service", `${WINDOWS_RUN_VALUE}.cmd`);
}

/**
 * The script the Run key points at. A Run value is capped near 260 characters
 * and has no quoting rules worth trusting, so the full command line (node, the
 * CLI entry, `--home`, `--listen`) lives here and the value is just this path.
 */
function windowsLauncher(input: ServicePlanInput): string {
  const line = ["call", ...[input.command.program, ...input.command.args].map(batchQuote)].join(
    " ",
  );
  return `@echo off\r
rem Starts the ${brand.name} daemon when you log in. Written by: ${brand.cliName} daemon install-service\r
${line}\r
`;
}

/**
 * What the Run key executes at login. Started directly, a `.cmd` opens a console window (or a
 * Windows Terminal tab where that is the default terminal) that stays up while `daemon start`
 * waits for the daemon. A headless conhost runs the same script with no window; the daemon it
 * starts is detached and hidden, so nothing is left on screen.
 */
export function windowsRunCommand(launcher: string): string {
  return `conhost.exe --headless cmd.exe /d /c "${launcher}"`;
}

function systemdUnitPath(input: ServicePlanInput): string {
  const configHome = input.env.XDG_CONFIG_HOME?.trim() || path.join(input.homeDir, ".config");
  return path.join(configHome, "systemd", "user", `${SERVICE_NAME}.service`);
}

function servicePath(input: ServicePlanInput): string {
  const prepend = input.pathPrepend?.trim();
  const inherited = input.env.PATH ?? "";
  return prepend ? `${prepend}:${inherited}` : inherited;
}

function unitQuote(value: string): string {
  return (
    '"' +
    value
      .replaceAll("\\", "\\\\")
      .replaceAll('"', '\\"')
      .replaceAll("%", "%%")
      .replaceAll("\n", "\\n")
      .replaceAll("\r", "\\r") +
    '"'
  );
}
function xml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}
function systemdUnit(input: ServicePlanInput): string {
  const exec = [input.command.program, ...input.command.args].map(unitQuote).join(" ");
  const home = input.froggHome
    ? `Environment=${unitQuote(`${brand.envPrefix}_HOME=${input.froggHome}`)}\n`
    : "";
  const execution = input.env.FROGG_EXECUTION_SERVICE === "1";
  const executionEnv = execution ? "Environment=FROGG_EXECUTION_SERVICE=1\n" : "";
  const killMode = execution ? "process" : "mixed";
  let stop = "";
  if (execution) {
    const startIndex = input.command.args.lastIndexOf("start");
    if (startIndex < 0)
      throw new Error("Independent execution service requires a daemon start command");
    const stopArgs = [...input.command.args.slice(0, startIndex), "stop", "--force"];
    const stopExec = [input.command.program, ...stopArgs].map(unitQuote).join(" ");
    stop = `ExecStop=${stopExec}\n`;
  }
  return `# ${SERVICE_UNIT_VERSION_KEY}: ${SERVICE_UNIT_VERSION}
[Unit]
Description=${brand.serviceDescription}
After=network-online.target
Wants=network-online.target
# Never give up restarting: the daemon must always come back.
StartLimitIntervalSec=0

[Service]
# The daemon sends READY=1 once listening and WATCHDOG=1 from its event loop; a hung
# loop misses the watchdog and systemd restarts it. The notifier is a child of
# ExecStart (CLI -> daemon), so the socket is open to the whole unit; the daemon
# strips NOTIFY_SOCKET from its own children.
Type=notify
NotifyAccess=all
WatchdogSec=30
ExecStart=${exec}
${stop}${input.persistListen === false ? "" : `Environment=${brandEnvKey("LISTEN")}=${input.listen}\n`}${input.webUi ? `Environment=${brandEnvKey("WEB_UI_ENABLED")}=true\n` : ""}Environment=${unitQuote(`PATH=${servicePath(input)}`)}
${home}${executionEnv}Restart=always
RestartSec=5
KillMode=${killMode}
TimeoutStopSec=30
# A build child hitting the OOM killer must not stop the daemon (#146).
# The daemon raises its children's oom_score_adj so they are killed first.
OOMPolicy=continue
MemoryAccounting=yes

[Install]
WantedBy=default.target
`;
}

function supervisorUnit(input: ServicePlanInput, command: ServiceCommand): string {
  const exec = [command.program, ...command.args].map(unitQuote).join(" ");
  const home = input.froggHome
    ? `Environment=${unitQuote(`${brand.envPrefix}_HOME=${input.froggHome}`)}\n`
    : "";
  return `[Unit]
Description=${brand.name} supervisor (status page; independent of the daemon)
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
# Deliberately not bound to ${SERVICE_NAME}.service: it must stay up while the daemon is down.
Type=simple
ExecStart=${exec}
Environment=${unitQuote(`PATH=${servicePath(input)}`)}
${home}${input.persistListen === false ? "" : `Environment=${brandEnvKey("LISTEN")}=${input.listen}\n`}Restart=always
RestartSec=3
# Small and bounded: a status page must never be what pushes the host into OOM.
MemoryMax=192M
OOMScoreAdjust=-500

[Install]
WantedBy=default.target
`;
}

function plistEntry(key: string, value: string): string {
  return `    <key>${xml(key)}</key><string>${xml(value)}</string>\n`;
}

function launchdPlist(input: ServicePlanInput): string {
  const programArguments = [input.command.program, ...input.command.args]
    .map((part) => `    <string>${xml(part)}</string>`)
    .join("\n");
  const logPath = path.join(input.homeDir, "Library", "Logs", `${LAUNCHD_LABEL}.log`);
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>${LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
${programArguments}
  </array>
  <key>EnvironmentVariables</key>
  <dict>
${input.persistListen === false ? "" : plistEntry(brandEnvKey("LISTEN"), input.listen)}${
    input.webUi ? plistEntry(brandEnvKey("WEB_UI_ENABLED"), "true") : ""
  }${plistEntry("PATH", servicePath(input))}${
    input.froggHome ? plistEntry(`${brand.envPrefix}_HOME`, input.froggHome) : ""
  }  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>StandardOutPath</key><string>${xml(logPath)}</string>
  <key>StandardErrorPath</key><string>${xml(logPath)}</string>
</dict>
</plist>
`;
}

export function resolveServicePlan(input: ServicePlanInput): ServicePlan {
  if (input.platform === "linux") {
    const unitPath = systemdUnitPath(input);
    const supervisor: ServiceFile | null = input.supervisorCommand
      ? {
          path: path.join(path.dirname(unitPath), `${SUPERVISOR_SERVICE_NAME}.service`),
          contents: supervisorUnit(input, input.supervisorCommand),
        }
      : null;
    return {
      platform: "linux",
      label: SERVICE_NAME,
      file: { path: unitPath, contents: systemdUnit(input) },
      install: [
        { program: "systemctl", args: ["--user", "daemon-reload"], optional: true },
        { program: "systemctl", args: ["--user", "enable", SERVICE_NAME] },
        { program: "systemctl", args: ["--user", "restart", SERVICE_NAME] },
        // The supervisor is a convenience: its failure never fails the daemon install.
        ...(supervisor
          ? [
              {
                program: "systemctl",
                args: ["--user", "enable", SUPERVISOR_SERVICE_NAME],
                optional: true,
              },
              {
                program: "systemctl",
                args: ["--user", "restart", SUPERVISOR_SERVICE_NAME],
                optional: true,
              },
            ]
          : []),
      ],
      uninstall: [
        {
          program: "systemctl",
          args: ["--user", "disable", "--now", SERVICE_NAME],
        },
        {
          program: "systemctl",
          args: ["--user", "disable", "--now", SUPERVISOR_SERVICE_NAME],
          optional: true,
        },
        { program: "systemctl", args: ["--user", "daemon-reload"] },
      ],
      extraFiles: supervisor ? [supervisor] : [],
      // Keep the user manager (and so the daemon) running with no session open.
      linger: { program: "loginctl", args: ["enable-linger"] },
      hints: [],
    };
  }

  if (input.platform === "darwin") {
    const plistPath = path.join(input.homeDir, "Library", "LaunchAgents", `${LAUNCHD_LABEL}.plist`);
    const domain = `gui/${input.env.UID ?? process.getuid?.() ?? ""}`;
    return {
      platform: "darwin",
      label: LAUNCHD_LABEL,
      file: { path: plistPath, contents: launchdPlist(input) },
      install: [
        // Clears a previous registration; fails on a clean machine.
        { program: "launchctl", args: ["bootout", domain, plistPath], optional: true },
        { program: "launchctl", args: ["bootstrap", domain, plistPath] },
      ],
      uninstall: [{ program: "launchctl", args: ["bootout", domain, plistPath] }],
      hints: [],
    };
  }

  const launcher = windowsLauncherPath(input);
  const removeLegacyTask: ServiceCommand = {
    program: "schtasks",
    args: ["/Delete", "/TN", LEGACY_WINDOWS_TASK_NAME, "/F"],
    optional: true,
  };
  return {
    platform: "win32",
    label: WINDOWS_RUN_VALUE,
    file: { path: launcher, contents: windowsLauncher(input) },
    install: [
      removeLegacyTask,
      {
        program: "reg",
        args: [
          "add",
          WINDOWS_RUN_KEY,
          "/v",
          WINDOWS_RUN_VALUE,
          "/t",
          "REG_SZ",
          "/d",
          windowsRunCommand(launcher),
          "/f",
        ],
      },
      // Start it now too. `/s` strips the outer quotes and keeps the inner pair
      // around the path; Node would escape them, so the line is passed verbatim.
      { program: "cmd.exe", args: ["/d", "/s", "/c", `""${launcher}""`], verbatim: true },
    ],
    uninstall: [
      {
        program: "reg",
        args: ["delete", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE, "/f"],
        optional: true,
      },
      removeLegacyTask,
    ],
    hints: [
      `A daemon that was already running keeps its settings until: ${brand.cliName} daemon restart`,
    ],
  };
}
