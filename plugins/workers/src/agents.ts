// What makes the browsers of agents' scripts open on a worker.
import { copyFile, mkdir, rename } from "node:fs/promises";
import path from "node:path";

const FILES = ["files.cjs", "browser.cjs"];

/**
 * The environment for agents. The add-on is copied to the data folder first: every Node program of an
 * agent fails to start when the file is gone, and the plugin's own folder is replaced by updates.
 */
export async function agentEnvironment(client: string, dataDir: string, port: number) {
  const dir = path.join(dataDir, "agents");
  await mkdir(dir, { recursive: true });
  for (const f of FILES) {
    // In one step, since agents may be reading it.
    await copyFile(path.join(client, f), path.join(dir, `${f}.tmp`));
    await rename(path.join(dir, `${f}.tmp`), path.join(dir, f));
  }
  const file = path.join(dir, "browser.cjs").replaceAll("\\", "\\\\").replaceAll('"', '\\"');
  return {
    NODE_OPTIONS: `--require="${file}"`,
    FROGG_BROWSER_URL: `ws://127.0.0.1:${port}/`,
  };
}
