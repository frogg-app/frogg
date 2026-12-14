// Classifies Claude Code MCP server status after a session starts, so the daemon can tell the
// user about servers that will not work in a headless session (OAuth needs a terminal) or that
// Claude Code silently dropped (a claude.ai connector with the same URL replaces a plugin server).

import type { AgentSessionNotice } from "@frogg/protocol/messages";

export type ClaudeMcpServerState = "connected" | "failed" | "needs-auth" | "pending" | "disabled";

export interface ClaudeMcpServerEntry {
  name: string;
  status: string;
  scope?: string;
  error?: string;
}

export type ClaudeMcpIssueKind = "needs-auth" | "failed" | "dropped";

export interface ClaudeMcpIssue {
  name: string;
  kind: ClaudeMcpIssueKind;
  error?: string;
}

export function readMcpServerEntries(value: unknown): ClaudeMcpServerEntry[] {
  if (!Array.isArray(value)) return [];
  const entries: ClaudeMcpServerEntry[] = [];
  for (const raw of value) {
    if (!raw || typeof raw !== "object") continue;
    const record = raw as Record<string, unknown>;
    if (typeof record.name !== "string" || typeof record.status !== "string") continue;
    entries.push({
      name: record.name,
      status: record.status,
      ...(typeof record.scope === "string" ? { scope: record.scope } : {}),
      ...(typeof record.error === "string" ? { error: record.error } : {}),
    });
  }
  return entries;
}

export function isClaudeAiConnector(entry: { name: string; scope?: string }): boolean {
  return entry.scope === "claudeai" || entry.name.startsWith("claude.ai ");
}

export function hasPendingMcpServers(entries: ClaudeMcpServerEntry[]): boolean {
  return entries.some((entry) => entry.status === "pending");
}

/**
 * claude.ai connectors are skipped: Claude Code lists every connector the account could use, and
 * ones the user never connected sit in needs-auth forever. Plugin, user and project servers are
 * reported.
 */
export function classifyMcpStatus(
  initial: ClaudeMcpServerEntry[],
  current: ClaudeMcpServerEntry[],
): ClaudeMcpIssue[] {
  const issues: ClaudeMcpIssue[] = [];
  const currentNames = new Set(current.map((entry) => entry.name));
  for (const entry of current) {
    if (isClaudeAiConnector(entry)) continue;
    if (entry.status === "needs-auth") issues.push({ name: entry.name, kind: "needs-auth" });
    else if (entry.status === "failed") {
      issues.push({
        name: entry.name,
        kind: "failed",
        ...(entry.error ? { error: entry.error } : {}),
      });
    }
  }
  for (const entry of initial) {
    if (isClaudeAiConnector(entry) || currentNames.has(entry.name)) continue;
    issues.push({ name: entry.name, kind: "dropped" });
  }
  return issues;
}

/** `plugin:jira:atlassian` -> `Jira (plugin:jira:atlassian)`; other names are returned as-is. */
export function formatMcpServerLabel(name: string): string {
  const match = /^plugin:([^:]+):/.exec(name);
  if (!match) return name;
  const plugin = match[1]!;
  return `${plugin.charAt(0).toUpperCase()}${plugin.slice(1)} (${name})`;
}

export function formatMcpIssue(issue: ClaudeMcpIssue): string {
  const label = formatMcpServerLabel(issue.name);
  switch (issue.kind) {
    case "needs-auth":
      return `${label} needs sign-in: run \`claude\` in a terminal, then /mcp, and sign in to it once.`;
    case "failed":
      return `${label} failed to connect${issue.error ? `: ${issue.error}` : "."}`;
    case "dropped":
      return `${label} was dropped by Claude Code, most likely because a claude.ai connector with the same URL took its place. Its tools are not available in this session.`;
  }
}

export function formatMcpIssuesNotice(issues: ClaudeMcpIssue[]): string | null {
  if (issues.length === 0) return null;
  const lines = issues.map((issue) => `- ${formatMcpIssue(issue)}`);
  return `Some MCP servers are unavailable in this session:\n${lines.join("\n")}`;
}

/** Stable notice id for one issue, so re-reports replace rather than duplicate. */
export function mcpIssueNoticeId(issue: ClaudeMcpIssue): string {
  return `mcp_unavailable:${issue.kind}:${issue.name}`;
}

/** One structured session notice per issue; the client renders one banner line each. */
export function buildMcpIssueNotices(issues: ClaudeMcpIssue[]): AgentSessionNotice[] {
  return issues.map((issue) => ({
    type: "session_notice",
    id: mcpIssueNoticeId(issue),
    severity: issue.kind === "failed" ? "error" : "warning",
    kind: "mcp_unavailable",
    items: [
      {
        server: issue.name,
        issue: issue.kind,
        ...(issue.error ? { error: issue.error } : {}),
      },
    ],
  }));
}
