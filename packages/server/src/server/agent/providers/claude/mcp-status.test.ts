import { describe, expect, it } from "vitest";
import {
  buildMcpIssueNotices,
  classifyMcpStatus,
  formatMcpIssuesNotice,
  formatMcpServerLabel,
  hasPendingMcpServers,
  readMcpServerEntries,
} from "./mcp-status.js";

describe("classifyMcpStatus", () => {
  it("reports a plugin server that disappears after claude.ai connectors load", () => {
    const initial = [
      { name: "plugin:jira:atlassian", status: "pending" },
      { name: "claude.ai Atlassian Rovo", status: "pending" },
    ];
    const current = [
      {
        name: "claude.ai Atlassian Rovo",
        status: "connected",
        scope: "claudeai",
      },
    ];
    expect(classifyMcpStatus(initial, current)).toEqual([
      { name: "plugin:jira:atlassian", kind: "dropped" },
    ]);
  });

  it("reports needs-auth and failed plugin/user servers, skips claude.ai connectors", () => {
    const current = [
      { name: "plugin:jira:atlassian", status: "needs-auth", scope: "dynamic" },
      { name: "local-tool", status: "failed", error: "spawn ENOENT" },
      { name: "claude.ai Miro", status: "needs-auth", scope: "claudeai" },
      { name: "claude.ai Other", status: "failed" },
      { name: "ok", status: "connected" },
      { name: "off", status: "disabled" },
    ];
    expect(classifyMcpStatus(current, current)).toEqual([
      { name: "plugin:jira:atlassian", kind: "needs-auth" },
      { name: "local-tool", kind: "failed", error: "spawn ENOENT" },
    ]);
  });

  it("returns nothing when all servers connected", () => {
    const s = [{ name: "a", status: "connected" }];
    expect(classifyMcpStatus(s, s)).toEqual([]);
    expect(formatMcpIssuesNotice([])).toBeNull();
  });
});

describe("helpers", () => {
  it("parses entries defensively and detects pending", () => {
    const entries = readMcpServerEntries([{ name: "a", status: "pending" }, { name: 1 }, null]);
    expect(entries).toEqual([{ name: "a", status: "pending" }]);
    expect(hasPendingMcpServers(entries)).toBe(true);
    expect(readMcpServerEntries(undefined)).toEqual([]);
  });

  it("formats labels and the notice", () => {
    expect(formatMcpServerLabel("plugin:jira:atlassian")).toBe("Jira (plugin:jira:atlassian)");
    expect(formatMcpServerLabel("local")).toBe("local");
    expect(
      formatMcpIssuesNotice([{ name: "plugin:jira:atlassian", kind: "needs-auth" }]),
    ).toContain(
      "Jira (plugin:jira:atlassian) needs sign-in: run `claude` in a terminal, then /mcp",
    );
  });
});

describe("buildMcpIssueNotices", () => {
  it("builds one structured notice per issue with a stable id", () => {
    const notices = buildMcpIssueNotices([
      { name: "plugin:jira:atlassian", kind: "needs-auth" },
      { name: "local", kind: "failed", error: "spawn ENOENT" },
      { name: "plugin:x:y", kind: "dropped" },
    ]);
    expect(notices).toEqual([
      {
        type: "session_notice",
        id: "mcp_unavailable:needs-auth:plugin:jira:atlassian",
        severity: "warning",
        kind: "mcp_unavailable",
        items: [{ server: "plugin:jira:atlassian", issue: "needs-auth" }],
      },
      {
        type: "session_notice",
        id: "mcp_unavailable:failed:local",
        severity: "error",
        kind: "mcp_unavailable",
        items: [{ server: "local", issue: "failed", error: "spawn ENOENT" }],
      },
      {
        type: "session_notice",
        id: "mcp_unavailable:dropped:plugin:x:y",
        severity: "warning",
        kind: "mcp_unavailable",
        items: [{ server: "plugin:x:y", issue: "dropped" }],
      },
    ]);
    expect(buildMcpIssueNotices([{ name: "a", kind: "needs-auth" }])[0]!.id).toBe(
      buildMcpIssueNotices([{ name: "a", kind: "needs-auth" }])[0]!.id,
    );
  });
});
