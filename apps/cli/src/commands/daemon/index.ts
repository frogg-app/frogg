import { brand } from "@frogg/branding";
import { Command, Option } from "commander";
import { runConfigFormatCommand } from "./config-format.js";
import { startCommand } from "./start.js";
import { runStatusCommand } from "./status.js";
import { runExecutionStatusCommand } from "./execution-status.js";
import { runStopCommand } from "./stop.js";
import { runRestartCommand } from "./restart.js";
import { runMigrateCommand } from "./migrate.js";
import { runSetPasswordCommand } from "./set-password.js";
import { runClaimModeCommand } from "./claim-mode.js";
import { runTrustLanCommand } from "./trust-lan.js";
import { pairCommand } from "./pair.js";
import { runDaemonReloadCommand } from "./reload.js";
import { runClaimStatusCommand, runResetClaimCommand } from "./claim.js";
import { runAuthClaimCommand } from "./auth-claim.js";
import { selfUpdateCommand } from "./self-update/command.js";
import { runInstallServiceCommand, runUninstallServiceCommand } from "./service/command.js";
import { withOutput } from "../../output/index.js";
import {
  addJsonAndDaemonHostOptions,
  addJsonOption,
  collectMultiple,
} from "../../utils/command-options.js";

function resolveHostnamesOption(hostnames: unknown, allowedHosts: unknown): string | undefined {
  if (typeof hostnames === "string") return hostnames;
  if (typeof allowedHosts === "string") return allowedHosts;
  return undefined;
}

/**
 * Daemon lifecycle, attached directly to the root.
 *
 * `frogg` is the daemon's own binary, so `frogg daemon start` said the same thing
 * twice. These are the verbs you reach for most and they now sit at the top
 * level; the pairing and access verbs live under `frogg auth` instead.
 */
export function addDaemonLifecycleCommands(program: Command): Command {
  program.addCommand(startCommand());
  addJsonOption(
    program
      .command("config-format")
      .description("Prettify config.json, preserving existing settings"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runConfigFormatCommand));
  // Renamed from `self-update`: there is nothing else it could update. Absent when the brand
  // ships without updates.
  if (brand.distribution.updateMode !== "disabled") {
    program.addCommand(selfUpdateCommand().name("update"));
  }

  addJsonAndDaemonHostOptions(
    program.command("reload").description("Reload config.json without restarting the daemon"),
  ).action(withOutput(runDaemonReloadCommand));

  addJsonOption(program.command("status").description("Show local daemon status"))
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runStatusCommand));

  addJsonOption(
    program.command("execution-status").description("Show independent agent execution status"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runExecutionStatusCommand));

  addJsonOption(program.command("stop").description("Stop the local daemon"))
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .option("--timeout <seconds>", "Wait timeout before failing (default: 15)")
    .option("--force", "Send SIGKILL if graceful stop times out")
    .option("--all", "Also stop independent execution and all of its agents")
    .option("--kill-timeout <seconds>", "Wait after SIGKILL before failing (default: 3)")
    .action(withOutput(runStopCommand));

  const otherChannel = brand.channel === "beta" ? "stable" : "beta";
  addJsonOption(
    program
      .command("migrate")
      .description(
        `Move sessions, workspaces, projects and worktrees from the ${otherChannel} channel into this one`,
      ),
  )
    .option("--from <channel>", `The channel to import from (${otherChannel})`)
    .option(
      "--project <name|id>",
      "Move this project's workspaces (repeatable)",
      collectMultiple,
      [],
    )
    .option("--unit <id>", "Move this unit from the plan (repeatable)", collectMultiple, [])
    .option(
      "--attach <workspace=project>",
      "Move a workspace whose project is gone into this destination project (repeatable)",
      collectMultiple,
      [],
    )
    .option(
      "--leave-behind <workspace>",
      "Keep a workspace whose project is gone in the source (repeatable)",
      collectMultiple,
      [],
    )
    .option("--chats", "Move the standalone chats")
    .option("--all", "Move everything")
    .option("--yes", "Run the migration; without it only the plan is shown")
    .option(
      "--accept-older",
      "Import into a build that may be older than the one that wrote the sessions",
    )
    .option("--recover", "Finish or undo a migration that was interrupted")
    .action(runMigrateCommand);

  addJsonOption(program.command("restart").description("Restart the local daemon"))
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .option("--timeout <seconds>", "Wait timeout before force step (default: 15)")
    .option("--force", "Send SIGKILL if graceful stop times out")
    .option(
      "--listen <listen>",
      "Listen target for restarted daemon (host:port, port, or unix socket)",
    )
    .option("--port <port>", "Port for restarted daemon listen target")
    .option("--relay", "Enable relay on restarted daemon")
    .option("--no-relay", "Disable relay on restarted daemon")
    .option("--no-mcp", "Disable Agent MCP on restarted daemon")
    .option("--no-inject-mcp", `Disable auto-injecting the ${brand.name} MCP into created agents`)
    .option("--web-ui", "Enable the bundled daemon web UI on restarted daemon")
    .option("--no-web-ui", "Disable the bundled daemon web UI on restarted daemon")
    .option(
      "--hostnames <hosts>",
      'Daemon hostnames (comma-separated, e.g. "myhost,.example.com" or "true" for any)',
    )
    .addOption(new Option("--allowed-hosts <hosts>").hideHelp())
    .action(
      withOutput((...args) => {
        const [options, command] = args.slice(-2) as [(typeof args)[number], Command];
        return runRestartCommand(
          {
            ...options,
            hostnames: resolveHostnamesOption(options.hostnames, options.allowedHosts),
          },
          command,
        );
      }),
    );

  addJsonOption(
    program
      .command("install-service")
      .description(`Start the ${brand.name} daemon automatically when you log in`),
  )
    .option(
      "--listen <listen>",
      `Listen target for the service (default: ${brand.daemon.bindHost}:${brand.daemonPort})`,
    )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runInstallServiceCommand));

  addJsonOption(
    program
      .command("uninstall-service")
      .description(`Stop starting the ${brand.name} daemon when you log in`),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runUninstallServiceCommand));

  return program;
}

/**
 * Pairing and access control. Separated from lifecycle because these decide
 * *who may connect*, which is a different question from whether the daemon is
 * running - and because flattening all thirteen daemon commands to the root
 * would just move the bloat.
 */
export function createAuthCommand(): Command {
  const auth = new Command("auth").description("Manage pairing and daemon access");

  auth.addCommand(pairCommand());

  addJsonOption(
    auth
      .command("claim")
      .description(
        "Claim this unclaimed daemon (claim mode) from the host and print the owner credential",
      ),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .option("--device-name <name>", `Name for the owner device (default: ${brand.cliName} CLI)`)
    .action(withOutput(runAuthClaimCommand));

  addJsonOption(
    auth
      .command("claim-status")
      .description("Show whether a device has paired with (claimed) this daemon"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runClaimStatusCommand));

  addJsonOption(
    auth
      .command("reset-claim")
      .description("Forget all paired devices so the next LAN visitor sees the pairing page"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runResetClaimCommand));

  addJsonOption(
    auth
      .command("set-password")
      .description("Prompt for and save a hashed daemon password to config.json"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runSetPasswordCommand));

  addJsonOption(
    auth
      .command("trust-lan")
      .description(
        `on: private-network clients connect without pairing or a password; off: they must pair (default: ${brand.daemon.trustLan ? "on" : "off"})`,
      )
      .argument("<mode>", "on or off"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runTrustLanCommand));

  addJsonOption(
    auth
      .command("claim-mode")
      .description(
        "on: the LAN is untrusted and the first client claims this daemon; off: the usual rules. With no mode, report the current one",
      )
      .argument("[mode]", "on or off; omit to read the current mode"),
  )
    .option("--home <path>", `${brand.name} home directory (default: ~/${brand.homeDir})`)
    .action(withOutput(runClaimModeCommand));

  return auth;
}

/** Preserve commands embedded in installed services and older client integrations. */
export function createLegacyDaemonCommand(): Command {
  const daemon = new Command("daemon").description("Legacy daemon commands");
  addDaemonLifecycleCommands(daemon);
  daemon.addCommand(selfUpdateCommand());
  for (const command of createAuthCommand().commands) {
    daemon.addCommand(command);
  }
  return daemon;
}
