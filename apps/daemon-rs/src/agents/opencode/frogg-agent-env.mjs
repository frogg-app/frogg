// Tells commands OpenCode runs which Frogg agent they belong to. One OpenCode server serves
// several agents, so its own environment cannot. The daemon writes `agent-env/<session>.json`.
import { readFile } from "node:fs/promises";

async function envOf(client, sessionID, directory) {
  const seen = new Set();
  for (let id = sessionID; id && !seen.has(id); ) {
    seen.add(id);
    if (!/^[\w-]+$/.test(id)) return null;
    try {
      return JSON.parse(await readFile(new URL(`agent-env/${id}.json`, import.meta.url), "utf8"));
    } catch {
      // A sub-agent's session: its parent's agent.
      const found = await client.session.get({ path: { id }, query: { directory } });
      id = found?.data?.parentID;
    }
  }
  return null;
}

export default async function froggAgentEnv({ client }) {
  return {
    "shell.env": async ({ cwd, sessionID }, output) => {
      try {
        Object.assign(output.env, await envOf(client, sessionID, cwd));
      } catch (error) {
        console.error("[frogg-agent-env]", error instanceof Error ? error.message : error);
      }
    },
  };
}
