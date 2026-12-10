/**
 * Claude weekly usage, read the same way the daemon's quota fetcher does
 * (packages/server/src/services/quota-fetcher/providers/claude.ts): the Claude CLI's OAuth token
 * from `<configDir>/.credentials.json`, then GET /api/oauth/usage. Read-only on credentials.
 * macOS keychain credentials are not read yet.
 */
import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import type { UsageSnapshot } from "./budget.js";

export function parseUsage(body: unknown): UsageSnapshot | null {
  const w = (body as { seven_day?: { utilization?: unknown; resets_at?: unknown } } | null)
    ?.seven_day;
  const util = Number(w?.utilization);
  const resetsAt = typeof w?.resets_at === "string" ? Date.parse(w.resets_at) : NaN;
  if (!Number.isFinite(util) || Number.isNaN(resetsAt)) return null;
  return { utilizationPct: util, resetsAt };
}

export async function fetchClaudeUsage(configDir?: string): Promise<UsageSnapshot> {
  const dir = configDir || process.env.CLAUDE_CONFIG_DIR || join(homedir(), ".claude");
  const creds = JSON.parse(await readFile(join(dir, ".credentials.json"), "utf8"));
  const token: string | undefined = creds?.claudeAiOauth?.accessToken;
  if (!token) throw new Error(`no Claude OAuth token in ${dir}`);
  const res = await fetch("https://api.anthropic.com/api/oauth/usage", {
    headers: { Authorization: `Bearer ${token}`, "anthropic-beta": "oauth-2025-04-20" },
    signal: AbortSignal.timeout(15_000),
  });
  if (!res.ok) throw new Error(`Claude usage API ${res.status}`);
  const snap = parseUsage(await res.json());
  if (!snap) throw new Error("Claude usage response has no weekly window");
  return snap;
}
