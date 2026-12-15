import { describe, expect, it } from "vitest";
import { RAIL_TOOLS, railGroups, resolveActiveRailTool } from "./model";

const base = { hasWorkspace: false, explorerOpen: false, lastPanelTool: null };

describe("resolveActiveRailTool", () => {
  it.each([
    ["/open-project", "projects"],
    ["/projects", "projects"],
    ["/sessions", "sessions"],
    ["/h/srv/sessions", "sessions"],
    ["/h/srv/projects/p1/todos", "tasks"],
    ["/scm", "scm"],
    ["/settings/hosts/srv", "hosts"],
    ["/settings/hosts/srv/updates", "hosts"],
    ["/settings/hosts/srv/providers", "hosts"],
    ["/files", "files"],
    ["/archive", "archive"],
    ["/prs", "prs"],
    ["/hosts", "hosts"],
    ["/search", "search"],
    ["/plugins", "plugins"],
    ["/settings/hosts/srv/resources", "storage"],
    ["/storage", "storage"],
    ["/settings", "settings"],
    ["/settings/appearance", "settings"],
    ["/h/srv/workspace/w1", null],
  ])("%s -> %s", (pathname, expected) => {
    expect(resolveActiveRailTool({ ...base, pathname })).toBe(expected);
  });

  it("keeps the picked explorer panel active while the explorer is open", () => {
    const input = {
      pathname: "/h/srv/workspace/w1",
      hasWorkspace: true,
      lastPanelTool: "scm" as const,
    };
    expect(resolveActiveRailTool({ ...input, explorerOpen: true })).toBe("scm");
    expect(resolveActiveRailTool({ ...input, explorerOpen: false })).toBeNull();
  });
});

describe("railGroups", () => {
  it("splits tools into Work, Host and App and drops hidden ones", () => {
    const ids = (group: { id: string }[]) => group.map((tool) => tool.id);
    const groups = railGroups((id) => id !== "companion");
    expect(groups.map(ids)).toEqual([
      ["projects", "addProject", "sessions", "search", "files", "scm", "prs", "tasks"],
      ["archive", "hosts", "storage", "plugins"],
      ["settings"],
    ]);
    expect(RAIL_TOOLS).toHaveLength(14);
  });
});
