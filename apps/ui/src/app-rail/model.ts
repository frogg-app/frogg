/**
 * The left rail's destinations, ported from Frogg Next's rail (`Rail.tsx` TOOLS). Each one maps
 * to a classic screen or panel; Next tools with no classic equivalent (Terminals, Usage, Inbox)
 * are left out.
 */
export type RailToolId =
  | "projects"
  | "addProject"
  | "sessions"
  | "search"
  | "files"
  | "scm"
  | "prs"
  | "tasks"
  | "hosts"
  | "archive"
  | "storage"
  | "plugins"
  | "companion"
  | "settings";

/** Work, Host, App: the rail's three groups, top to bottom. */
export type RailGroup = 0 | 1 | 2;

export interface RailToolMeta {
  id: RailToolId;
  group: RailGroup;
  labelKey: string;
  /** Acts on the open workspace (explorer panels, its project's to-dos); idle elsewhere. */
  needsWorkspace?: boolean;
}

export const RAIL_TOOLS: readonly RailToolMeta[] = [
  { id: "projects", group: 0, labelKey: "rail.tools.projects" },
  { id: "addProject", group: 0, labelKey: "sidebar.actions.addProject" },
  { id: "sessions", group: 0, labelKey: "rail.tools.sessions" },
  { id: "search", group: 0, labelKey: "rail.tools.search" },
  { id: "files", group: 0, labelKey: "rail.tools.files", needsWorkspace: true },
  { id: "scm", group: 0, labelKey: "rail.tools.scm", needsWorkspace: true },
  { id: "prs", group: 0, labelKey: "rail.tools.prs", needsWorkspace: true },
  { id: "tasks", group: 0, labelKey: "rail.tools.tasks", needsWorkspace: true },
  { id: "archive", group: 1, labelKey: "archive.title" },
  { id: "hosts", group: 1, labelKey: "rail.tools.hosts" },
  { id: "storage", group: 1, labelKey: "rail.tools.storage" },
  { id: "plugins", group: 1, labelKey: "rail.tools.plugins" },
  { id: "companion", group: 2, labelKey: "companion.title" },
  { id: "settings", group: 2, labelKey: "rail.tools.settings" },
];

/** The explorer panels a rail pick opens on the workspace screen. */
export const RAIL_PANEL_TOOLS = ["files", "scm", "prs"] as const;
export type RailPanelToolId = (typeof RAIL_PANEL_TOOLS)[number];

export function isRailPanelTool(id: RailToolId): id is RailPanelToolId {
  return (RAIL_PANEL_TOOLS as readonly string[]).includes(id);
}

export function railGroups(shown: (id: RailToolId) => boolean): RailToolMeta[][] {
  return ([0, 1, 2] as const).map((group) =>
    RAIL_TOOLS.filter((tool) => tool.group === group && shown(tool.id)),
  );
}

/**
 * Which item the rail marks active. Routes decide first; on a workspace the explorer panel last
 * picked from the rail stays active while the explorer is open.
 */
export function resolveActiveRailTool(input: {
  pathname: string;
  /** A workspace is on screen (its route, or restored at "/"). */
  hasWorkspace: boolean;
  explorerOpen: boolean;
  lastPanelTool: RailPanelToolId | null;
}): RailToolId | null {
  const { pathname } = input;
  if (pathname === "/projects" || pathname === "/open-project") return "projects";
  if (pathname === "/archive") return "archive";
  if (pathname === "/prs") return "prs";
  if (pathname === "/hosts") return "hosts";
  if (pathname === "/search") return "search";
  if (pathname === "/files") return "files";
  if (pathname === "/plugins") return "plugins";
  if (pathname === "/sessions" || /^\/h\/[^/]+\/sessions$/u.test(pathname)) return "sessions";
  if (pathname === "/scm") return "scm";
  if (/^\/h\/[^/]+\/projects\/[^/]+\/todos$/u.test(pathname)) return "tasks";
  if (pathname === "/storage") return "storage";
  const host = /^\/settings\/hosts\/[^/]+(?:\/([^/]+))?/u.exec(pathname);
  if (host) {
    if (host[1] === "resources") return "storage";
    return "hosts";
  }
  if (pathname === "/settings" || pathname.startsWith("/settings/")) return "settings";
  if (input.hasWorkspace && input.explorerOpen && input.lastPanelTool) {
    return input.lastPanelTool;
  }
  return null;
}
