import { brand } from "@frogg/branding";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import type { CommandError } from "../../output/index.js";

export async function connectForUploads(host: string | undefined) {
  try {
    return await connectToDaemon({ host });
  } catch (err) {
    const error: CommandError = {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${getDaemonHost({ host })}: ${
        err instanceof Error ? err.message : String(err)
      }`,
      details: `Start the daemon with: ${brand.cliName} daemon start`,
    };
    throw error;
  }
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
