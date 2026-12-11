import { mkdir, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import { basename, dirname, join, sep } from "node:path";
import { promisify } from "node:util";
import { gunzip } from "node:zlib";

import { strFromU8, strToU8, unzipSync, zipSync } from "fflate";

import type { AgentTimelineItem } from "./agent/agent-sdk-types.js";
import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import type { StoredAgentRecord } from "./agent/agent-storage.js";
import { runGitCommand } from "../utils/run-git-command.js";
import { hasRealChanges } from "../utils/worktree-archive-disk.js";

const gunzipAsync = promisify(gunzip);

export const ARCHIVE_BUNDLE_FILE = "session.zip";
const LEGACY_BUNDLE_FILE = "session.json.gz";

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

/** One chat message in the minimal transcript: user and assistant text only. */
export interface MinimalMessage {
  role: "user" | "assistant";
  text: string;
  timestamp: string;
}

export interface MinimalSession {
  agentId: string;
  title: string | null;
  provider: string;
  createdAt: string;
  messages: MinimalMessage[];
}

/** `<dir>/transcript.json`: what browsing and search read without unarchiving. */
export interface MinimalTranscript {
  version: 1;
  workspaceId: string;
  archivedAt: string;
  workspace: ArchiveBundle["workspace"];
  sessions: MinimalSession[];
}

export const MINIMAL_TRANSCRIPT_FILE = "transcript.json";

/**
 * User and assistant messages only; no tools, reasoning or errors. Consecutive assistant rows
 * are streamed chunks of one reply, so they join into one message.
 */
export function toMinimalSession(agent: ArchiveBundleAgent): MinimalSession {
  const messages: MinimalMessage[] = [];
  // Only rows directly after an assistant row are chunks of it; a tool call in between
  // starts a new reply.
  let chunking = false;
  for (const row of agent.timeline) {
    const item = row.item;
    if (item.type !== "user_message" && item.type !== "assistant_message") {
      chunking = false;
      continue;
    }
    const role = item.type === "user_message" ? "user" : "assistant";
    const last = messages.at(-1);
    if (role === "assistant" && chunking && last?.role === "assistant") {
      last.text += item.text;
      continue;
    }
    chunking = role === "assistant";
    messages.push({ role, text: item.text, timestamp: row.timestamp });
  }
  for (const m of messages) m.text = m.text.trim();
  return {
    agentId: agent.record.id,
    title: agent.record.title ?? null,
    provider: agent.record.provider,
    createdAt: agent.record.createdAt,
    messages: messages.filter((m) => m.text !== ""),
  };
}

/** Every attachment path a session's timeline points at (prompt images, uploaded files). */
export function collectAttachmentPaths(froggHome: string, agents: ArchiveBundleAgent[]): string[] {
  const found = new Set<string>();
  const uploadsRoot = join(froggHome, "uploads");
  const visit = (value: unknown): void => {
    if (typeof value === "string") {
      for (const m of value.matchAll(/upload_[A-Za-z0-9._-]+/g)) {
        found.add(join(uploadsRoot, m[0]));
      }
    } else if (Array.isArray(value)) {
      value.forEach(visit);
    } else if (value && typeof value === "object") {
      Object.values(value).forEach(visit);
    }
  };
  for (const agent of agents) {
    for (const row of agent.timeline) {
      const item = row.item;
      if (item.type === "user_message") {
        for (const image of item.images ?? []) found.add(image.path);
      }
      visit(item);
    }
  }
  return [...found];
}

async function addPathToZip(
  entries: Record<string, Uint8Array>,
  manifest: ArchiveAttachment[],
  path: string,
): Promise<void> {
  let info;
  try {
    info = await stat(path);
  } catch {
    return;
  }
  if (info.isDirectory()) {
    for (const name of await readdir(path)) {
      await addPathToZip(entries, manifest, join(path, name));
    }
    return;
  }
  if (!info.isFile() || manifest.some((a) => a.path === path)) return;
  const name = `attachments/${manifest.length}-${basename(path)}`;
  entries[name] = new Uint8Array(await readFile(path));
  manifest.push({ entry: name, path });
}

export interface ArchiveAttachment {
  /** Entry name inside session.zip. */
  entry: string;
  /** Absolute path the file came from, and where restore puts it back. */
  path: string;
}

/**
 * Writes `<dir>/chat-*.txt` per session (readable transcript), `<dir>/transcript.json` (the
 * minimal transcript browse and search read) and `<dir>/session.zip`: records, full timelines
 * and every attachment the sessions reference. The zip is what restore rebuilds from.
 */
export async function writeArchiveBundle(input: {
  froggHome: string;
  bundle: ArchiveBundle;
}): Promise<{ dir: string; transcripts: string[]; attachments: ArchiveAttachment[] }> {
  const dir = archiveBundleDir(input.froggHome, input.bundle.workspaceId);
  await mkdir(dir, { recursive: true });
  const transcripts: string[] = [];
  for (const agent of input.bundle.agents) {
    const path = join(dir, transcriptFileName(agent.record));
    await writeFile(path, renderChatTranscript(agent), "utf8");
    transcripts.push(path);
  }
  const minimal: MinimalTranscript = {
    version: 1,
    workspaceId: input.bundle.workspaceId,
    archivedAt: input.bundle.archivedAt,
    workspace: input.bundle.workspace,
    sessions: input.bundle.agents.map(toMinimalSession),
  };
  await writeFile(join(dir, MINIMAL_TRANSCRIPT_FILE), JSON.stringify(minimal), "utf8");

  const entries: Record<string, Uint8Array> = {};
  const attachments: ArchiveAttachment[] = [];
  for (const path of collectAttachmentPaths(input.froggHome, input.bundle.agents)) {
    await addPathToZip(entries, attachments, path);
  }
  entries["session.json"] = strToU8(JSON.stringify(input.bundle));
  entries["attachments.json"] = strToU8(JSON.stringify(attachments));
  const zipped = zipSync(entries, { level: 6 });
  const tmp = join(dir, `${ARCHIVE_BUNDLE_FILE}.tmp`);
  await writeFile(tmp, zipped);
  // Read back before anything is deleted on the strength of it.
  unzipSync(new Uint8Array(await readFile(tmp)));
  await rename(tmp, join(dir, ARCHIVE_BUNDLE_FILE));
  await rm(join(dir, LEGACY_BUNDLE_FILE), { force: true });
  return { dir, transcripts, attachments };
}

export interface ReadArchive {
  bundle: ArchiveBundle;
  attachments: ArchiveAttachment[];
  files: Record<string, Uint8Array>;
}

export async function readArchive(
  froggHome: string,
  workspaceId: string,
): Promise<ReadArchive | null> {
  const dir = archiveBundleDir(froggHome, workspaceId);
  try {
    const files = unzipSync(new Uint8Array(await readFile(join(dir, ARCHIVE_BUNDLE_FILE))));
    const bundle = JSON.parse(strFromU8(files["session.json"])) as ArchiveBundle;
    const attachments = files["attachments.json"]
      ? (JSON.parse(strFromU8(files["attachments.json"])) as ArchiveAttachment[])
      : [];
    return { bundle, attachments, files };
  } catch {
    // COMPAT(archiveCleanup): archives written by 9355c414d used session.json.gz, no attachments.
    try {
      const raw = await readFile(join(dir, LEGACY_BUNDLE_FILE));
      const bundle = JSON.parse((await gunzipAsync(raw)).toString("utf8")) as ArchiveBundle;
      return { bundle, attachments: [], files: {} };
    } catch {
      return null;
    }
  }
}

export async function readArchiveBundle(
  froggHome: string,
  workspaceId: string,
): Promise<ArchiveBundle | null> {
  return (await readArchive(froggHome, workspaceId))?.bundle ?? null;
}

/** Puts archived attachments back where they were; existing files are left alone. */
export async function restoreArchiveAttachments(archive: ReadArchive): Promise<number> {
  let restored = 0;
  for (const a of archive.attachments) {
    const data = archive.files[a.entry];
    if (!data) continue;
    try {
      await stat(a.path);
      continue;
    } catch {
      // missing: restore it
    }
    await mkdir(dirname(a.path), { recursive: true });
    await writeFile(a.path, data);
    restored += 1;
  }
  return restored;
}

/** Upload folders (under `<froggHome>/uploads`) the archive holds; safe to delete once zipped. */
export function ownedUploadDirs(froggHome: string, attachments: ArchiveAttachment[]): string[] {
  const root = join(froggHome, "uploads") + sep;
  const dirs = new Set<string>();
  for (const a of attachments) {
    if (!a.path.startsWith(root)) continue;
    const id = a.path.slice(root.length).split(sep)[0];
    if (id?.startsWith("upload_")) dirs.add(join(froggHome, "uploads", id));
  }
  return [...dirs];
}

export async function readMinimalTranscript(dir: string): Promise<MinimalTranscript | null> {
  try {
    return JSON.parse(
      await readFile(join(dir, MINIMAL_TRANSCRIPT_FILE), "utf8"),
    ) as MinimalTranscript;
  } catch {
    return null;
  }
}

/** Every archive folder that has a minimal transcript, newest first. */
export async function listMinimalTranscripts(froggHome: string): Promise<MinimalTranscript[]> {
  let names: string[];
  try {
    names = await readdir(join(froggHome, "archives"));
  } catch {
    return [];
  }
  const out: MinimalTranscript[] = [];
  for (const name of names) {
    const t = await readMinimalTranscript(join(froggHome, "archives", name));
    if (t) out.push(t);
  }
  return out.sort((a, b) => b.archivedAt.localeCompare(a.archivedAt));
}

export interface ArchivedChatHit {
  workspaceId: string;
  agentId: string;
  title: string | null;
  provider: string;
  archivedAt: string;
  createdAt: string;
  branch: string | null;
  workspaceTitle: string | null;
  messageCount: number;
  /** The first matching message, trimmed around the match; the first message with no query. */
  snippet: string | null;
}

function snippetAround(text: string, at: number, length: number): string {
  const start = Math.max(0, at - 60);
  const end = Math.min(text.length, at + length + 100);
  const body = text.slice(start, end).replace(/\s+/g, " ").trim();
  return `${start > 0 ? "…" : ""}${body}${end < text.length ? "…" : ""}`;
}

function firstMatchSnippet(messages: MinimalMessage[], term: string | undefined): string | null {
  if (!term) return null;
  for (const m of messages) {
    const at = m.text.toLowerCase().indexOf(term);
    if (at >= 0) return snippetAround(m.text, at, term.length);
  }
  return null;
}

/**
 * Full-text search over the minimal transcripts: every whitespace-separated term must appear
 * (case-insensitive) somewhere in the session's title or messages. An empty query lists all.
 */
export function searchMinimalTranscripts(
  transcripts: MinimalTranscript[],
  query: string,
  limit: number,
): ArchivedChatHit[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hits: ArchivedChatHit[] = [];
  for (const t of transcripts) {
    for (const session of t.sessions) {
      const haystack = [session.title ?? "", ...session.messages.map((m) => m.text)]
        .join("\n")
        .toLowerCase();
      if (!terms.every((term) => haystack.includes(term))) continue;
      let snippet = firstMatchSnippet(session.messages, terms[0]);
      snippet ??= session.messages[0] ? snippetAround(session.messages[0].text, 0, 0) : null;
      hits.push({
        workspaceId: t.workspaceId,
        agentId: session.agentId,
        title: session.title,
        provider: session.provider,
        archivedAt: t.archivedAt,
        createdAt: session.createdAt,
        branch: t.workspace?.branch ?? null,
        workspaceTitle: t.workspace?.title ?? null,
        messageCount: session.messages.length,
        snippet,
      });
      if (hits.length >= limit) return hits;
    }
  }
  return hits;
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

/**
 * Restore's first step: puts back session records (still archived, stamped with the archive
 * time so restore's unarchive picks them up) and attachments from the archive zip. Records
 * that still exist are left alone. Returns the agent ids it wrote.
 */
export async function restoreSessionsFromArchive(
  deps: {
    froggHome: string;
    hasRecord: (agentId: string) => Promise<boolean>;
    upsertRecord: (record: StoredAgentRecord) => Promise<void>;
  },
  workspaceId: string,
): Promise<string[]> {
  const archive = await readArchive(deps.froggHome, workspaceId);
  if (!archive) return [];
  await restoreArchiveAttachments(archive);
  const restored: string[] = [];
  for (const { record } of archive.bundle.agents) {
    if (await deps.hasRecord(record.id)) continue;
    await deps.upsertRecord({ ...record, archivedAt: archive.bundle.archivedAt });
    restored.push(record.id);
  }
  return restored;
}

/** One archived chat for the read-only viewer, from its workspace's minimal transcript. */
export async function readArchivedChat(
  froggHome: string,
  workspaceId: string,
  agentId: string,
): Promise<{ chat: ArchivedChatHit; messages: MinimalMessage[] } | null> {
  const t = await readMinimalTranscript(archiveBundleDir(froggHome, workspaceId));
  const session = t?.sessions.find((s) => s.agentId === agentId);
  if (!t || !session) return null;
  const [chat] = searchMinimalTranscripts([{ ...t, sessions: [session] }], "", 1);
  return chat ? { chat, messages: session.messages } : null;
}
