/**
 * Archived chats: a minimal transcript (user and assistant messages only) written when a
 * session is archived, so the app can browse and search old chats without unarchiving them.
 *
 * Files live at `<froggHome>/archives/chats/<agentId>.json`. A chat is listed only while its
 * session record is still archived: unarchiving or deleting the session hides it.
 *
 * COMPAT(archivedChats): added in v1.6.15. Wire: archive.chats.search / get_transcript.
 */
import { mkdir, readFile, readdir, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";

import type { ArchivedChat, ArchivedChatMessage } from "@frogg/protocol/messages";

import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";

export const ARCHIVED_CHATS_DIR = join("archives", "chats");

export interface ArchivedChatFile {
  version: 1;
  agentId: string;
  workspaceId: string;
  title: string | null;
  provider: string;
  createdAt: string;
  archivedAt: string;
  branch: string | null;
  workspaceTitle: string | null;
  messages: ArchivedChatMessage[];
}

/**
 * User and assistant messages only; no tools, reasoning or errors. Consecutive assistant rows
 * are streamed chunks of one reply, so they join into one message.
 */
export function toMinimalMessages(rows: readonly AgentTimelineRow[]): ArchivedChatMessage[] {
  const messages: ArchivedChatMessage[] = [];
  for (const row of rows) {
    const item = row.item;
    if (item.type !== "user_message" && item.type !== "assistant_message") continue;
    const role = item.type === "user_message" ? "user" : "assistant";
    const last = messages.at(-1);
    if (role === "assistant" && last?.role === "assistant") {
      last.text += item.text;
      continue;
    }
    messages.push({ role, text: item.text, timestamp: row.timestamp });
  }
  for (const m of messages) m.text = m.text.trim();
  return messages.filter((m) => m.text !== "");
}

function chatPath(froggHome: string, agentId: string): string {
  return join(froggHome, ARCHIVED_CHATS_DIR, `${encodeURIComponent(agentId)}.json`);
}

async function readChatFile(path: string): Promise<ArchivedChatFile | null> {
  try {
    const parsed = JSON.parse(await readFile(path, "utf8")) as ArchivedChatFile;
    return parsed?.version === 1 && Array.isArray(parsed.messages) ? parsed : null;
  } catch {
    return null;
  }
}

/**
 * Writes a session's archived chat. An archive that finds no history (a session never loaded
 * this run) keeps the chat already on file from an earlier archive.
 */
export async function writeArchivedChat(froggHome: string, chat: ArchivedChatFile): Promise<void> {
  const path = chatPath(froggHome, chat.agentId);
  if (chat.messages.length === 0) {
    const existing = await readChatFile(path);
    if (existing && existing.messages.length > 0) {
      chat = { ...chat, messages: existing.messages };
    }
  }
  await mkdir(join(froggHome, ARCHIVED_CHATS_DIR), { recursive: true });
  const tmp = `${path}.tmp`;
  await writeFile(tmp, JSON.stringify(chat), "utf8");
  await rename(tmp, path);
}

/** Every archived chat on file, newest archive first. */
export async function listArchivedChats(froggHome: string): Promise<ArchivedChatFile[]> {
  let names: string[];
  try {
    names = await readdir(join(froggHome, ARCHIVED_CHATS_DIR));
  } catch {
    return [];
  }
  const out: ArchivedChatFile[] = [];
  for (const name of names) {
    if (!name.endsWith(".json")) continue;
    const chat = await readChatFile(join(froggHome, ARCHIVED_CHATS_DIR, name));
    if (chat) out.push(chat);
  }
  return out.sort((a, b) => b.archivedAt.localeCompare(a.archivedAt));
}

function snippetAround(text: string, at: number, length: number): string {
  const start = Math.max(0, at - 60);
  const end = Math.min(text.length, at + length + 100);
  const body = text.slice(start, end).replace(/\s+/g, " ").trim();
  return `${start > 0 ? "…" : ""}${body}${end < text.length ? "…" : ""}`;
}

function toHit(chat: ArchivedChatFile, snippet: string | null): ArchivedChat {
  return {
    workspaceId: chat.workspaceId,
    agentId: chat.agentId,
    title: chat.title,
    provider: chat.provider,
    archivedAt: chat.archivedAt,
    createdAt: chat.createdAt,
    branch: chat.branch,
    workspaceTitle: chat.workspaceTitle,
    messageCount: chat.messages.length,
    snippet,
  };
}

/**
 * Full-text search: every whitespace-separated term must appear (case-insensitive) in the
 * chat's title or messages. An empty query lists all.
 */
export function searchArchivedChats(
  chats: readonly ArchivedChatFile[],
  query: string,
  limit: number,
): ArchivedChat[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hits: ArchivedChat[] = [];
  for (const chat of chats) {
    const haystack = [chat.title ?? "", ...chat.messages.map((m) => m.text)]
      .join("\n")
      .toLowerCase();
    if (!terms.every((term) => haystack.includes(term))) continue;
    let snippet: string | null = null;
    const first = terms[0];
    if (first) {
      for (const m of chat.messages) {
        const at = m.text.toLowerCase().indexOf(first);
        if (at >= 0) {
          snippet = snippetAround(m.text, at, first.length);
          break;
        }
      }
    }
    snippet ??= chat.messages[0] ? snippetAround(chat.messages[0].text, 0, 0) : null;
    hits.push(toHit(chat, snippet));
    if (hits.length >= limit) break;
  }
  return hits;
}

export interface ArchivedChatsDependencies {
  froggHome: string;
  /** True while the session's record exists and is archived. */
  isArchived: (agentId: string) => Promise<boolean>;
}

/** The search RPC: chats whose sessions are still archived, matching `query`. */
export async function findArchivedChats(
  deps: ArchivedChatsDependencies,
  query: string,
  limit: number,
): Promise<ArchivedChat[]> {
  const live: ArchivedChatFile[] = [];
  for (const chat of await listArchivedChats(deps.froggHome)) {
    if (await deps.isArchived(chat.agentId)) live.push(chat);
  }
  return searchArchivedChats(live, query, limit);
}

/** One archived chat for the read-only viewer. */
export async function readArchivedChat(
  deps: ArchivedChatsDependencies,
  workspaceId: string,
  agentId: string,
): Promise<{ chat: ArchivedChat; messages: ArchivedChatMessage[] } | null> {
  const chat = await readChatFile(chatPath(deps.froggHome, agentId));
  if (!chat || chat.workspaceId !== workspaceId || !(await deps.isArchived(agentId))) {
    return null;
  }
  const [hit] = searchArchivedChats([chat], "", 1);
  return hit ? { chat: hit, messages: chat.messages } : null;
}

interface RecorderRecord {
  id: string;
  provider: string;
  createdAt: string;
  title?: string | null;
  workspaceId?: string;
  archivedAt?: string | null;
  internal?: boolean;
}

/**
 * The archive listener: writes the session's minimal transcript. Internal sessions and ones
 * without a workspace are skipped.
 */
export function createArchivedChatRecorder(deps: {
  froggHome: string;
  getRecord: (agentId: string) => Promise<RecorderRecord | null>;
  readRows: (agentId: string) => Promise<AgentTimelineRow[]>;
  getWorkspace: (workspaceId: string) => Promise<{
    title: string | null;
    displayName: string;
    branch: string | null;
  } | null>;
}): (agentId: string) => Promise<void> {
  return async (agentId) => {
    const record = await deps.getRecord(agentId);
    if (!record || record.internal || !record.workspaceId) return;
    const rows = await deps.readRows(agentId).catch(() => []);
    const workspace = await deps.getWorkspace(record.workspaceId).catch(() => null);
    await writeArchivedChat(deps.froggHome, {
      version: 1,
      agentId,
      workspaceId: record.workspaceId,
      title: record.title ?? null,
      provider: record.provider,
      createdAt: record.createdAt,
      archivedAt: record.archivedAt ?? new Date().toISOString(),
      branch: workspace?.branch ?? null,
      workspaceTitle: workspace ? (workspace.title ?? workspace.displayName) : null,
      messages: toMinimalMessages(rows),
    });
  };
}
