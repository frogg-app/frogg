import type { AgentSessionNotice } from "@frogg/protocol/messages";
import { i18n } from "@/localisation/i18next";

export interface SessionNoticeLine {
  key: string;
  severity: AgentSessionNotice["severity"];
  text: string;
}

/** `plugin:jira:atlassian` -> `Jira`; any other server name is shown as-is. */
export function formatMcpServerName(server: string): string {
  const match = /^plugin:([^:]+):/.exec(server);
  if (!match) return server;
  const plugin = match[1]!;
  return `${plugin.charAt(0).toUpperCase()}${plugin.slice(1)}`;
}

/** Notices the user has not dismissed for this session, in daemon order. */
export function selectVisibleNotices(
  notices: readonly AgentSessionNotice[] | undefined,
  dismissedIds: readonly string[] | undefined,
): AgentSessionNotice[] {
  if (!notices || notices.length === 0) return [];
  const dismissed = new Set(dismissedIds ?? []);
  return notices.filter((notice) => !dismissed.has(notice.id));
}

/** One banner line per server, each carrying the fix hint for its issue. */
export function buildSessionNoticeLines(
  notices: readonly AgentSessionNotice[],
): SessionNoticeLine[] {
  const lines: SessionNoticeLine[] = [];
  for (const notice of notices) {
    notice.items.forEach((item, index) => {
      const server = formatMcpServerName(item.server);
      let text: string;
      switch (item.issue) {
        case "needs-auth":
          text = i18n.t("sessionNotices.mcpUnavailable.needsAuth", { server });
          break;
        case "failed":
          text = item.error
            ? i18n.t("sessionNotices.mcpUnavailable.failedWithError", { server, error: item.error })
            : i18n.t("sessionNotices.mcpUnavailable.failed", { server });
          break;
        case "dropped":
          text = i18n.t("sessionNotices.mcpUnavailable.dropped", { server });
          break;
      }
      lines.push({ key: `${notice.id}#${index}`, severity: notice.severity, text });
    });
  }
  return lines;
}
