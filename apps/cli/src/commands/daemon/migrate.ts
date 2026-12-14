import { brand } from "@frogg/branding";
import {
  ChannelMigrationError,
  claimHomes,
  executeMigration,
  prepareMigration,
  readHomeSnapshot,
  recoverMigration,
  resolveDaemonVersion,
  resolveMigrationHomes,
  type MigrationPlan,
  type MigrationProgress,
  type MigrationResult,
  type PlanUnit,
} from "@frogg/server";
import type { Command } from "commander";

/**
 * `<cli> migrate --from <channel>`: move sessions from the other channel's home into this one.
 * Without `--yes` it only prints the plan. With `--json` it writes one JSON object per line
 * (`plan`, `progress`, then `result` or `error`); an external tool can drive the migration through that stream,
 * so its shape is a contract (`MIGRATION_PLAN_FORMAT`).
 */
export interface MigrateOptions {
  from?: string;
  project?: string[];
  unit?: string[];
  /** `<workspace id>=<destination project>` for an orphaned workspace. */
  attach?: string[];
  leaveBehind?: string[];
  chats?: boolean;
  all?: boolean;
  yes?: boolean;
  acceptOlder?: boolean;
  recover?: boolean;
  json?: boolean;
}

type MigrateEvent =
  | { type: "plan"; plan: MigrationPlan }
  | MigrationProgress
  | { type: "result"; result: MigrationResult }
  | { type: "error"; error: { code: string; message: string } };

export interface MigrateIo {
  write: (text: string) => void;
}

function otherChannel(): "stable" | "beta" {
  return brand.channel === "beta" ? "stable" : "beta";
}

function describeUnit(unit: PlanUnit, selected: boolean): string[] {
  let mark = selected ? "[x]" : "[ ]";
  if (unit.leftBehind) mark = "[-]";
  const counts = `${unit.workspaces.length} workspace(s), ${unit.agents.length} session(s)`;
  const lines = [`${mark} ${unit.id}  "${unit.title}"  ${counts}`];
  for (const dir of unit.directories) {
    lines.push(
      `      ${dir.kind} ${dir.from} -> ${dir.to}${dir.state === "missing" ? " (gone; records only)" : ""}`,
    );
  }
  for (const memory of unit.claudeMemory) {
    lines.push(
      `      claude memory ${memory.from}${memory.retireSource ? "" : " (copied; also kept here)"}`,
    );
  }
  for (const workspace of unit.workspaces) {
    if (workspace.reparentedTo) {
      lines.push(
        `      "${workspace.title}" has lost its project; joins ${workspace.reparentedTo}` +
          ` (--leave-behind ${workspace.workspaceId} keeps it here instead)`,
      );
    }
  }
  if (unit.leftBehind) lines.push(`      left behind: ${unit.leftBehind}`);
  for (const blocker of unit.blockers) lines.push(`      blocked: ${blocker}`);
  return lines;
}

/** @param running True when this plan is about to run (--yes), so it does not ask for --yes. */
export function renderPlan(plan: MigrationPlan, running = false): string {
  const lines = [
    `${plan.source.name} (${plan.source.home}, ${plan.source.version ?? "build before the store stamp"})`,
    `  -> ${plan.destination.name} (${plan.destination.home}, ${plan.destination.version ?? "unknown"})`,
    "",
  ];
  if (plan.version.status !== "ok" && plan.version.message) {
    lines.push(`Version: ${plan.version.message}`);
    if (plan.version.status === "needs-acknowledgement")
      lines.push("  Pass --accept-older to go ahead.");
    lines.push("");
  }
  for (const daemon of plan.daemonsRunning) {
    lines.push(`Running: PID ${daemon.pid} from ${daemon.home} (${daemon.file}). Stop it first.`);
  }
  for (const problem of plan.problems) lines.push(`Problem: ${problem}`);
  const selected = new Set(plan.selected.unitIds);
  lines.push(`Units in ${plan.source.name}:`);
  for (const unit of plan.units) lines.push(...describeUnit(unit, selected.has(unit.id)));
  if (plan.units.length === 0) lines.push("  (none)");
  lines.push("");
  for (const project of plan.selected.projects) {
    const how =
      project.action === "merge" ? `merges into ${project.destinationProjectId}` : "is created";
    lines.push(
      `Project "${project.name}" ${how}${project.retireSource ? "" : "; the rest stays behind"}`,
    );
  }
  const mb = (bytes: number) => `${(bytes / 1_048_576).toFixed(1)} MB`;
  const { totals, unowned } = plan.uploads;
  if (totals.move.count + totals.copy.count + totals.keep.count > 0) {
    lines.push(
      `Uploads: ${totals.move.count} move (${mb(totals.move.bytes)}), ` +
        `${totals.copy.count} copy (${mb(totals.copy.bytes)}), ` +
        `${totals.keep.count} stay (${mb(totals.keep.bytes)})`,
    );
  }
  if (unowned.count > 0) {
    lines.push(
      `Uploads with no recorded conversation: ${unowned.count} (${mb(unowned.bytes)}); they stay in ${plan.source.name}`,
    );
  }
  const { added } = plan.accounts;
  if (added.length > 0) {
    const count = `${added.length} provider sign-in${added.length === 1 ? "" : "s"}`;
    lines.push(`Brings ${count} to ${plan.destination.name}:`);
    for (const account of added) {
      lines.push(`  ${account.provider} "${account.name}" (${account.configDir})`);
    }
  }
  for (const warning of plan.selected.warnings) lines.push(`Warning: ${warning}`);
  for (const blocker of plan.selected.blockers) lines.push(`Blocked: ${blocker}`);
  if (selected.size === 0) {
    lines.push("Nothing selected. Choose with --project <name|id>, --unit <id>, --chats or --all.");
  } else if (plan.ready && !running) {
    lines.push("Ready. Run again with --yes to move the selected units.");
  }
  return lines.join("\n");
}

function emit(io: MigrateIo, json: boolean, event: MigrateEvent, running = false): void {
  if (json) {
    io.write(`${JSON.stringify(event)}\n`);
    return;
  }
  if (event.type === "plan") io.write(`${renderPlan(event.plan, running)}\n`);
  if (event.type === "progress") io.write(`${event.message}...\n`);
  if (event.type === "result") io.write(`${event.result.message}\n`);
  if (event.type === "error") io.write(`Error: ${event.error.message}\n`);
}

function parseAttach(values: string[]): Record<string, string> {
  const attach: Record<string, string> = {};
  for (const value of values) {
    const at = value.indexOf("=");
    if (at <= 0 || at === value.length - 1) {
      throw new ChannelMigrationError(
        "INVALID_SELECTION",
        `--attach takes <workspace id>=<project>, not "${value}"`,
      );
    }
    attach[value.slice(0, at)] = value.slice(at + 1);
  }
  return attach;
}

function daemonVersion(): string {
  try {
    return resolveDaemonVersion();
  } catch {
    return "unknown";
  }
}

/** Runs the command; returns the exit code. */
export function migrate(options: MigrateOptions, io: MigrateIo): number {
  const json = options.json === true;
  try {
    if (!options.recover && !options.from) {
      throw new ChannelMigrationError(
        "INVALID_SOURCE",
        `Say where to import from: --from ${otherChannel()}`,
      );
    }
    const homes = resolveMigrationHomes({ from: options.from ?? otherChannel() });
    if (options.recover) {
      const release = claimHomes(homes);
      try {
        emit(io, json, {
          type: "result",
          result: recoverMigration(homes, (event) => emit(io, json, event)),
        });
      } finally {
        release();
      }
      return 0;
    }
    const selection = {
      all: options.all,
      chats: options.chats,
      projects: options.project,
      units: options.unit,
      attach: parseAttach(options.attach ?? []),
      leaveBehind: options.leaveBehind,
    };
    const prepare = () =>
      prepareMigration({
        homes,
        source: readHomeSnapshot(homes.source.home),
        destination: readHomeSnapshot(homes.destination.home),
        selection,
        daemonVersion: daemonVersion(),
        acceptOlder: options.acceptOlder,
      });
    if (!options.yes) {
      emit(io, json, { type: "plan", plan: prepare().plan });
      return 0;
    }
    // Claim both homes before reading them, so the plan that runs is the plan that was read.
    const release = claimHomes(homes);
    try {
      const prepared = prepare();
      emit(io, json, { type: "plan", plan: prepared.plan }, true);
      if (!prepared.plan.ready) {
        throw new ChannelMigrationError(
          "NOT_READY",
          "The plan above is not ready; nothing was moved.",
        );
      }
      const result = executeMigration(prepared, {
        cliName: brand.cliName,
        report: (event) => emit(io, json, event),
      });
      emit(io, json, { type: "result", result });
    } finally {
      release();
    }
    return 0;
  } catch (error) {
    const code = error instanceof ChannelMigrationError ? error.code : "MIGRATION_FAILED";
    const message =
      code === "DAEMON_RUNNING"
        ? `${(error as Error).message} Stop both channels (${brand.channels.stable.cliName} stop --all, ${brand.channels.beta.cliName} stop --all) and try again.`
        : (error as Error).message;
    emit(io, json, { type: "error", error: { code, message } });
    return 1;
  }
}

export function runMigrateCommand(
  options: MigrateOptions,
  command: Command,
  run: (options: MigrateOptions, io: MigrateIo) => number = migrate,
): void {
  // The root program also owns --json (and --format json), so commander hands the flag to the
  // globals rather than this command's own options; read both, as the other --json commands do.
  const globals = command.optsWithGlobals() as MigrateOptions & { format?: string };
  const merged: MigrateOptions = {
    ...options,
    json: options.json === true || globals.json === true || globals.format === "json",
  };
  const code = run(merged, { write: (text) => process.stdout.write(text) });
  if (code !== 0) process.exitCode = code;
}
