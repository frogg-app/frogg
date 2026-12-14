import { brand } from "@frogg/branding";
import os from "node:os";
import path from "node:path";
import { resolveFroggHome } from "../frogg-home.js";

export type ChannelId = "stable" | "beta";

export interface ChannelHome {
  channel: ChannelId;
  name: string;
  cliName: string;
  home: string;
}

export interface MigrationHomes {
  source: ChannelHome;
  destination: ChannelHome;
}

export class ChannelMigrationError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ChannelMigrationError";
  }
}

function channelHome(channel: ChannelId, userHome: string): ChannelHome {
  const identity = brand.channels[channel];
  return {
    channel,
    name: identity.name,
    cliName: identity.cliName,
    home: path.resolve(userHome, identity.homeDir),
  };
}

/**
 * The two homes a migration may touch: the brand's default stable and beta homes, nothing else.
 * This build is always the importing side, and it must itself run on its channel's default home,
 * so a development or test daemon on a custom home can never read from or write to a real one.
 * Tests move both homes together by pointing HOME at a temporary directory.
 */
export function resolveMigrationHomes(input: {
  from: string;
  env?: NodeJS.ProcessEnv;
}): MigrationHomes {
  const env = input.env ?? process.env;
  const userHome = os.homedir();
  const ownChannel: ChannelId = brand.channel === "beta" ? "beta" : "stable";
  const otherChannel: ChannelId = ownChannel === "beta" ? "stable" : "beta";
  if (input.from !== otherChannel) {
    throw new ChannelMigrationError(
      "INVALID_SOURCE",
      `${brand.name} imports sessions from the ${otherChannel} channel only: use --from ${otherChannel}. ` +
        `To move sessions the other way, run the other channel's CLI (${brand.channels[otherChannel].cliName} migrate --from ${ownChannel}).`,
    );
  }
  const destination = channelHome(ownChannel, userHome);
  const ownHome = path.resolve(resolveFroggHome(env));
  if (ownHome !== destination.home) {
    throw new ChannelMigrationError(
      "CUSTOM_HOME",
      `Migration only runs between the installed channels' default homes, and this CLI is using ` +
        `${ownHome} instead of ${destination.home}. A development or test home cannot migrate.`,
    );
  }
  return { source: channelHome(otherChannel, userHome), destination };
}
