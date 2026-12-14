import { brand } from "@frogg/branding";
import { note } from "@clack/prompts";
import path from "node:path";

import { describeAccessMode, listLanAddresses, type DaemonAccessMode } from "./daemon/readiness.js";

/**
 * What onboarding prints once the daemon is up: where to reach it, who may
 * connect, and the short command reference. Kept out of onboard.ts so the flow
 * there stays readable.
 */
const plainNoteFormat = (line: string): string => line;

export function renderNote(message: string, title: string): void {
  note(message, title, { format: plainNoteFormat });
}

export function printLines(lines: string[], title: string, richUi: boolean): void {
  if (lines.length === 0) return;
  if (!richUi) {
    console.log("");
    console.log(`${title}:`);
    for (const line of lines) console.log(line);
    return;
  }
  renderNote(lines.join("\n"), title);
}

/**
 * Where to reach this daemon, and who is allowed to. Printed whether or not
 * pairing is needed, because the LAN address is what people type into the app.
 */
export function describeReachability(input: {
  listen: string;
  accessMode: DaemonAccessMode;
  pairingRequired: boolean;
}): string[] {
  const lines = [`Listening on ${input.listen}`];
  const addresses = listLanAddresses(input.listen);
  if (addresses.length > 0) {
    lines.push(`On this network: ${addresses.join("  ")}`);
    lines.push(`Type one of those into the ${brand.name} app to add this host.`);
  } else {
    lines.push(
      `This daemon listens on loopback only. Restart it with --listen 0.0.0.0:${brand.daemonPort} to reach it from other devices.`,
    );
  }
  lines.push(describeAccessMode(input.accessMode));
  if (input.pairingRequired) {
    lines.push(`Pair a device: ${brand.cliName} pair`);
    lines.push(`Or use a password instead: ${brand.cliName} auth set-password`);
  }
  return lines;
}

/**
 * Where to get the desktop app. `<releaseBase>/latest` is GitHub's newest stable release: right
 * for a stable GitHub build, wrong for a beta build, and not a page at all on GitLab, whose
 * `/-/releases/permalink/latest` would also hand a stable user a beta. Those link to the releases
 * list instead.
 */
export function desktopDownloadUrl(distribution = brand.distribution, channel = brand.channel) {
  const base = distribution.releaseBase?.replace(/\/+$/, "");
  if (!base) return null;
  return distribution.provider === "github" && channel === "stable" ? `${base}/latest` : base;
}

export function printNextSteps(
  pairingUrl: string | null,
  froggHome: string,
  richUi: boolean,
): void {
  const daemonLogPath = path.join(froggHome, "daemon.log");
  printLines(
    [
      pairingUrl
        ? `1. Open ${brand.name} and scan the QR code above, or paste the pairing link.`
        : `1. Open ${brand.name} and connect to your daemon.`,
      `2. Pairing links open in the ${brand.name} app directly.`,
      ...(desktopDownloadUrl() ? [`Desktop app: ${desktopDownloadUrl()}`] : []),
      ...(brand.links.docs ? [`Docs: ${brand.links.docs}`] : []),
      `5. Example: ${brand.cliName} run --output-schema schema.json "extract fields"`,
    ],
    "Next steps",
    richUi,
  );
  printLines(
    [
      `1. ${brand.cliName} --help`,
      `2. ${brand.cliName} ls`,
      `3. ${brand.cliName} run "your prompt"`,
      `4. ${brand.cliName} status`,
      `5. Daemon logs: ${daemonLogPath}`,
    ],
    "CLI quick reference",
    richUi,
  );
}
