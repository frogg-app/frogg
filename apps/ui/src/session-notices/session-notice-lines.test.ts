import { describe, expect, it } from "vitest";
import type { AgentSessionNotice } from "@frogg/protocol/messages";
import { i18n } from "@/localisation/i18next";
import {
  MAX_REMEMBERED_SESSIONS,
  addDismissals,
  sessionNoticeSessionKey,
} from "@/stores/session-notice-dismissals-store";
import {
  buildSessionNoticeLines,
  formatMcpServerName,
  selectVisibleNotices,
} from "./session-notice-lines";

function notice(
  issue: AgentSessionNotice["items"][number]["issue"],
  server: string,
  error?: string,
): AgentSessionNotice {
  return {
    type: "session_notice",
    id: `mcp_unavailable:${issue}:${server}`,
    severity: issue === "failed" ? "error" : "warning",
    kind: "mcp_unavailable",
    items: [{ server, issue, ...(error ? { error } : {}) }],
  };
}

describe("session notice lines", () => {
  it("formats one line per server with its fix hint", () => {
    const lines = buildSessionNoticeLines([
      notice("needs-auth", "plugin:jira:atlassian"),
      notice("failed", "local", "spawn ENOENT"),
      notice("failed", "other"),
      notice("dropped", "plugin:slack:slack"),
    ]);
    expect(lines.map((line) => line.text)).toEqual([
      "Jira needs sign-in: run `claude` in a terminal, then /mcp",
      "local failed to connect: spawn ENOENT",
      "other failed to connect",
      "Slack was replaced by a claude.ai connector with the same URL; its tools are unavailable",
    ]);
    expect(new Set(lines.map((line) => line.key)).size).toBe(4);
  });

  it("renders in the active app language", async () => {
    await i18n.changeLanguage("fr");
    try {
      expect(buildSessionNoticeLines([notice("failed", "local")])[0]?.text).toBe(
        "local n'a pas pu se connecter",
      );
    } finally {
      await i18n.changeLanguage("en");
    }
  });

  it("prettifies plugin server names only", () => {
    expect(formatMcpServerName("plugin:jira:atlassian")).toBe("Jira");
    expect(formatMcpServerName("my-server")).toBe("my-server");
  });

  it("hides dismissed notices and shows new ones", () => {
    const jira = notice("needs-auth", "plugin:jira:atlassian");
    const local = notice("failed", "local");
    expect(selectVisibleNotices(undefined, undefined)).toEqual([]);
    expect(selectVisibleNotices([jira, local], [jira.id])).toEqual([local]);
  });
});

describe("session notice dismissals", () => {
  it("merges dismissals per session without duplicates", () => {
    const key = sessionNoticeSessionKey("srv", "agent");
    const once = addDismissals({}, key, ["a"]);
    expect(addDismissals(once, key, ["a", "b"])).toEqual({ [key]: ["a", "b"] });
  });

  it("forgets the oldest sessions past the cap", () => {
    let state: Record<string, string[]> = {};
    for (let index = 0; index <= MAX_REMEMBERED_SESSIONS; index += 1) {
      state = addDismissals(state, `s${index}`, ["n"]);
    }
    expect(Object.keys(state)).toHaveLength(MAX_REMEMBERED_SESSIONS);
    expect(state.s0).toBeUndefined();
    expect(state[`s${MAX_REMEMBERED_SESSIONS}`]).toEqual(["n"]);
  });
});
