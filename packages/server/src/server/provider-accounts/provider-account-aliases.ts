import { randomUUID } from "node:crypto";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";

import {
  parseProviderAccountDefaultId,
  PROVIDER_ACCOUNT_DEFAULT_NAME,
  type ProviderAccount,
  type ProviderAccountCapability,
} from "@frogg/protocol/provider-accounts";

/** Line 2 of every alias, after the comment marker and before the owning daemon home. */
const OWNER_PREFIX = "Frogg account alias, managed by ";

export interface SyncProviderAccountAliasesInput {
  froggHome: string;
  homeDir: string;
  /** Stored accounts only: an untouched default sign-in is already the plain command. */
  accounts: readonly ProviderAccount[];
  capabilities: readonly ProviderAccountCapability[];
  platform?: NodeJS.Platform;
}

/**
 * Keeps one command per named account in `~/.local/bin`, e.g. `claude-work`, which runs the
 * provider's CLI on that account. They are small scripts rather than shell aliases so every
 * shell sees them at once and no rc file is edited. On Windows they are `.cmd` files.
 *
 * Only files this daemon home wrote are replaced or removed. Returns warnings and never throws.
 * Kept in step with `apps/daemon-rs/src/agents/account_aliases.rs`: either may own the files.
 */
export function syncProviderAccountAliases(input: SyncProviderAccountAliasesInput): string[] {
  const windows = (input.platform ?? process.platform) === "win32";
  const binDir = path.join(input.homeDir, ".local", "bin");
  const warnings: string[] = [];
  const wanted = new Map<string, string>();

  for (const account of input.accounts) {
    const capability = input.capabilities.find((item) => item.provider === account.provider);
    const isDefault = parseProviderAccountDefaultId(account.id) !== null;
    if (!capability?.enabled) continue;
    if (isDefault && account.name === PROVIDER_ACCOUNT_DEFAULT_NAME) continue;
    if (windows && capability.configDirMode === "home") {
      // These CLIs find their home through USERPROFILE there, so HOME would not move them.
      warnings.push(
        `No command was added for account "${account.name}": not supported on Windows.`,
      );
      continue;
    }
    const suffix = aliasSuffix(account.name);
    if (!suffix) {
      warnings.push(`No command was added for account "${account.name}": its name has no letters.`);
      continue;
    }
    const alias = `${account.provider}-${suffix}${windows ? ".cmd" : ""}`;
    if (wanted.has(alias)) {
      warnings.push(`Accounts share the command "${alias}"; it runs the first one.`);
      continue;
    }
    const launch = { capability, configDir: isDefault ? null : account.configDir };
    wanted.set(
      alias,
      windows ? cmdScript(input.froggHome, launch) : shScript(input.froggHome, launch),
    );
  }

  try {
    removeStaleAliases(binDir, input.froggHome, wanted);
    for (const [alias, script] of wanted) {
      const warning = writeAlias(path.join(binDir, alias), script, input.froggHome);
      if (warning) warnings.push(warning);
    }
  } catch (error) {
    warnings.push(
      `Could not update account commands in ${binDir}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  return warnings;
}

function aliasSuffix(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
}

interface AliasLaunch {
  capability: ProviderAccountCapability;
  /** Null for the provider's own default directory. */
  configDir: string | null;
}

function launchCommand({ command, args }: ProviderAccountCapability["loginCommand"]): string[] {
  // The arguments are the sign-in subcommand, except under npx, where they name the CLI.
  return [command, ...(command === "npx" ? args : [])];
}

function shScript(froggHome: string, { capability, configDir }: AliasLaunch): string {
  const launch = launchCommand(capability.loginCommand).map(shellQuote).join(" ");
  const lines = ["#!/bin/sh", `# ${OWNER_PREFIX}${froggHome}`];
  if (configDir !== null) {
    lines.push(`export ${capability.configDirEnv}=${shellQuote(configDir)}`);
  } else if (capability.configDirMode !== "home") {
    // The primary directory is the CLI's own default. Naming it explicitly would move state
    // such as ~/.claude.json, so the default account clears the variable instead.
    lines.push(`unset ${capability.configDirEnv}`);
  }
  return `${[...lines, `exec ${launch} "$@"`].join("\n")}\n`;
}

function cmdScript(froggHome: string, { capability, configDir }: AliasLaunch): string {
  const launch = launchCommand(capability.loginCommand).join(" ");
  // `%` is the only character a quoted `set` still expands. An empty value unsets the variable.
  const value = (configDir ?? "").replaceAll("%", "%%");
  return [
    "@echo off",
    `rem ${OWNER_PREFIX}${froggHome}`,
    "setlocal",
    `set "${capability.configDirEnv}=${value}"`,
    // Without `call`, which would expand the arguments a second time.
    `${launch} %*`,
    "",
  ].join("\r\n");
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

/** The daemon home that wrote `file`, or null when Frogg did not. */
function aliasOwner(file: string): string | null {
  try {
    if (!lstatSync(file).isFile()) return null;
    const line = readFileSync(file, "utf8")
      .split(/\r?\n/, 2)[1]
      ?.replace(/^(#|rem) /, "");
    return line?.startsWith(OWNER_PREFIX) ? line.slice(OWNER_PREFIX.length) : null;
  } catch {
    return null;
  }
}

function removeStaleAliases(
  binDir: string,
  froggHome: string,
  wanted: ReadonlyMap<string, string>,
): void {
  if (!existsSync(binDir)) return;
  for (const name of readdirSync(binDir)) {
    const file = path.join(binDir, name);
    // Aliases are tiny; the size check keeps this from reading every binary in the folder.
    if (wanted.has(name) || !name.includes("-") || !isSmallFile(file)) continue;
    if (aliasOwner(file) === froggHome) rmSync(file, { force: true });
  }
}

function isSmallFile(file: string): boolean {
  try {
    const stat = lstatSync(file);
    return stat.isFile() && stat.size < 16_384;
  } catch {
    return false;
  }
}

function writeAlias(file: string, script: string, froggHome: string): string | null {
  if (lstatSync(file, { throwIfNoEntry: false })) {
    const owner = aliasOwner(file);
    // Another daemon on this machine keeps its alias while its home exists.
    const taken = owner === null || (owner !== froggHome && existsSync(owner));
    if (taken) {
      return owner !== null && aliasBody(readFileSync(file, "utf8")) === aliasBody(script)
        ? null
        : `Left ${file} alone: it already exists and this daemon did not create it.`;
    }
    if (readFileSync(file, "utf8") === script) return null;
  }
  mkdirSync(path.dirname(file), { recursive: true });
  const temp = path.join(path.dirname(file), `.${path.basename(file)}.${randomUUID()}.tmp`);
  try {
    writeFileSync(temp, script);
    chmodSync(temp, 0o755);
    renameSync(temp, file);
  } catch (error) {
    rmSync(temp, { force: true });
    throw error;
  }
  return null;
}

function aliasBody(script: string): string {
  return script.split("\n").slice(2).join("\n");
}
