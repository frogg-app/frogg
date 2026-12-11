import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { gunzip, gzip } from "node:zlib";

import type { AgentTimelineItem } from "./agent/agent-sdk-types.js";
import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import type { StoredAgentRecord } from "./agent/agent-storage.js";
import { runGitCommand } from "../utils/run-git-command.js";
import { hasRealChanges } from "../utils/worktree-archive-disk.js";

const gzipAsync = promisify(gzip);
const gunzipAsync = promisify(gunzip);

export const ARCHIVE_BUNDLE_FILE = "session.json.gz";

/** `<froggHome>/archives/<workspaceId>`: the archived workspace's chat text and session bundle. */
export function archiveBundleDir(froggHome: string, workspaceId: string): string {
  return join(froggHome, "archives", workspaceId.replace(/[^A-Za-z0-9._-]/g, "_"));
}

export interface ArchiveBundleAgent {
  record: StoredAgentRecord;
  timeline: AgentTimelineRow[];
}

export interface ArchiveBundle {
  version: 1;
  workspaceId: string;
  archivedAt: string;
  workspace: { cwd: string | null; branch: string | null; title: string | null } | null;
  agents: ArchiveBundleAgent[];
}

function renderItem(item: AgentTimelineItem): string | null {
  switch (item.type) {
    case "user_message":
      return `You:\n${item.text.trim()}`;
    case "assistant_message":
      return `Agent:\n${item.text.trim()}`;
    case "tool_call":
      return item.status === "running" ? null : `  [tool: ${item.name} — ${item.status}]`;
    case "error":
      return `  [error: ${item.message}]`;
    case "todo":
      return item.items.length > 0
        ? `  [tasks]\n${item.items.map((t) => `   - ${t.completed ? "[x]" : "[ ]"} ${t.text}`).join("\n")}`
        : null;
    default:
      return null;
  }
}

/** The chat as plain text: one block per message, tools and errors as one-line notes. */
export function renderChatTranscript(agent: ArchiveBundleAgent): string {
  const { record } = agent;
  const header = [
    `# ${record.title?.trim() || "Untitled session"}`,
    `Session: ${record.id}`,
    `Provider: ${record.provider}`,
    `Folder: ${record.cwd}`,
    `Started: ${record.createdAt}`,
    "",
  ];
  const body: string[] = [];
  for (const row of agent.timeline) {
    const text = renderItem(row.item);
    if (text) body.push(`${row.item.type.endsWith("message") ? `[${row.timestamp}] ` : ""}${text}`);
  }
  return `${header.join("\n")}\n${body.join("\n\n")}\n`;
}

function transcriptFileName(record: StoredAgentRecord): string {
  const slug = (record.title ?? "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
  return `chat-${slug ? `${slug}-` : ""}${record.id.slice(0, 8)}.txt`;
}

/**
 * Writes `<dir>/chat-*.txt` per session (readable transcript) and `<dir>/session.json.gz`
 * (records plus full timelines). The agent records stay in agent storage, so unarchive
 * restores the session as before; the bundle is the durable, compressed copy.
 */
export async function writeArchiveBundle(input: {
  froggHome: string;
  bundle: ArchiveBundle;
}): Promise<{ dir: string; transcripts: string[] }> {
  const dir = archiveBundleDir(input.froggHome, input.bundle.workspaceId);
  await mkdir(dir, { recursive: true });
  const transcripts: string[] = [];
  for (const agent of input.bundle.agents) {
    const path = join(dir, transcriptFileName(agent.record));
    await writeFile(path, renderChatTranscript(agent), "utf8");
    transcripts.push(path);
  }
  const packed = await gzipAsync(Buffer.from(JSON.stringify(input.bundle)));
  await writeFile(join(dir, ARCHIVE_BUNDLE_FILE), packed);
  return { dir, transcripts };
}

export async function readArchiveBundle(
  froggHome: string,
  workspaceId: string,
): Promise<ArchiveBundle | null> {
  try {
    const raw = await readFile(join(archiveBundleDir(froggHome, workspaceId), ARCHIVE_BUNDLE_FILE));
    return JSON.parse((await gunzipAsync(raw)).toString("utf8")) as ArchiveBundle;
  } catch {
    return null;
  }
}

export type CheckoutSafety =
  | { safe: true }
  | { safe: false; reason: "uncommitted" | "unpushed" | "unknown" };

/**
 * Whether deleting the checkout loses nothing: no real uncommitted changes and every commit
 * on HEAD is on some remote. Any git failure counts as unsafe.
 */
export async function checkCheckoutSafeToRemove(worktreePath: string): Promise<CheckoutSafety> {
  try {
    const status = await runGitCommand(["status", "--porcelain", "--untracked-files=normal"], {
      cwd: worktreePath,
      timeout: 60_000,
    });
    if (hasRealChanges(status.stdout)) return { safe: false, reason: "uncommitted" };
    const unpushed = await runGitCommand(["rev-list", "--count", "HEAD", "--not", "--remotes"], {
      cwd: worktreePath,
      timeout: 60_000,
    });
    if (Number.parseInt(unpushed.stdout.trim(), 10) !== 0) {
      return { safe: false, reason: "unpushed" };
    }
    return { safe: true };
  } catch {
    return { safe: false, reason: "unknown" };
  }
}

/** Sessions archived within this window of their workspace count as archived with it. */
const ARCHIVED_WITH_WORKSPACE_MS = 60_000;

/**
 * Unarchive restores the sessions that were archived together with the workspace. Sessions
 * archived on their own earlier stay archived. Returns the unarchived agent ids.
 */
export async function unarchiveSessionsArchivedWithWorkspace(
  deps: {
    listByWorkspace: (workspaceId: string) => Promise<StoredAgentRecord[]>;
    unarchive: (agentId: string) => Promise<boolean>;
  },
  workspaceId: string,
  workspaceArchivedAt: string | null | undefined,
): Promise<string[]> {
  if (!workspaceArchivedAt) return [];
  const cutoff = Date.parse(workspaceArchivedAt) - ARCHIVED_WITH_WORKSPACE_MS;
  if (Number.isNaN(cutoff)) return [];
  const restored: string[] = [];
  for (const record of await deps.listByWorkspace(workspaceId)) {
    if (!record.archivedAt || Date.parse(record.archivedAt) < cutoff) continue;
    if (await deps.unarchive(record.id)) restored.push(record.id);
  }
  return restored;
}
