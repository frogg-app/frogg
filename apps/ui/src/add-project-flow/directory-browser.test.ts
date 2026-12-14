import { describe, expect, it, vi } from "vitest";
import {
  breadcrumbSegments,
  buildDirectoryBrowserRows,
  buildDirectoryPlaces,
  directoryNavigationTarget,
} from "./directory-browser";
import { parentDirectory } from "./options";

vi.mock("lucide-react-native", () => ({
  Folder: () => null,
  RotateCw: () => null,
}));

const listing = {
  path: ".",
  absolutePath: "/home/dev",
  entries: [
    {
      name: "beta",
      kind: "directory" as const,
      path: "beta",
      size: 0,
      modifiedAt: "",
    },
    {
      name: "alpha",
      kind: "directory" as const,
      path: "alpha",
      size: 0,
      modifiedAt: "",
    },
    {
      name: ".config",
      kind: "directory" as const,
      path: ".config",
      size: 0,
      modifiedAt: "",
    },
    {
      name: "alpha.txt",
      kind: "file" as const,
      path: "alpha.txt",
      size: 0,
      modifiedAt: "",
    },
  ],
};
function input(overrides = {}) {
  return {
    directory: "~",
    query: "",
    listing,
    pending: false,
    showHiddenFolders: false,
    failed: false,
    navigate: vi.fn(),
    retry: vi.fn(),
    ...overrides,
  };
}

describe("directory browsing", () => {
  it("lists sorted immediate subdirectories as selectable folders", () => {
    const context = input();
    const rows = buildDirectoryBrowserRows(context);
    expect(rows.map(({ id, kind, path }) => ({ id, kind, path }))).toEqual([
      { id: "/home/dev/alpha", kind: "folder", path: "/home/dev/alpha" },
      { id: "/home/dev/beta", kind: "folder", path: "/home/dev/beta" },
    ]);
    rows[0]!.select();
    expect(context.navigate).toHaveBeenCalledWith("/home/dev/alpha");
  });
  it("hides dot-prefixed folders by default and shows them when enabled", () => {
    expect(buildDirectoryBrowserRows(input({ query: "conf" })).map((row) => row.id)).toEqual([]);
    expect(
      buildDirectoryBrowserRows(input({ showHiddenFolders: true })).map((row) => row.id),
    ).toEqual(["/home/dev/.config", "/home/dev/alpha", "/home/dev/beta"]);
  });
  it("still navigates into an explicitly typed hidden path", () => {
    const context = input({ query: "~/.config" });
    const rows = buildDirectoryBrowserRows(context);
    rows[0]!.select();
    expect(context.navigate).toHaveBeenCalledWith("~/.config");
  });
  it("filters child names", () => {
    expect(buildDirectoryBrowserRows(input({ query: "ALP" })).map((row) => row.id)).toEqual([
      "/home/dev/alpha",
    ]);
  });
  it("navigates home again when typing tilde, clears the query and refreshes", () => {
    const context = input({ query: "~" });
    const rows = buildDirectoryBrowserRows(context);
    expect(rows).toHaveLength(1);
    rows[0]!.select();
    expect(context.navigate).toHaveBeenCalledWith("~");
    expect(context.retry).toHaveBeenCalledOnce();
  });
  it("hides cached children while refreshing", () => {
    const rows = buildDirectoryBrowserRows(input({ pending: true }));
    expect(rows).toEqual([]);
  });
  it("offers retry after a failed listing", () => {
    const context = input({ failed: true });
    const rows = buildDirectoryBrowserRows(context);
    expect(rows.map((row) => row.id)).toEqual(["retry"]);
    rows[0]!.select();
    expect(context.retry).toHaveBeenCalledOnce();
  });
  it("accepts a listing from a daemon without the optional absolute path", () => {
    const rows = buildDirectoryBrowserRows(
      input({ listing: { path: ".", entries: listing.entries } }),
    );
    expect(rows.map((row) => row.id)).toEqual(["~/alpha", "~/beta"]);
  });
  it.each(["/", "C:\\", "C:/", "\\\\server\\share\\"])("omits parent at root %s", (root) => {
    expect(parentDirectory(root)).toBeNull();
  });
  it.each([
    ["/home/dev", "~", "~"],
    ["/home/dev", "../other", "/home/dev/../other"],
    ["/home/dev", "child/grandchild", "/home/dev/child/grandchild"],
    ["C:\\Users\\dev", "C:\\projects", "C:\\projects"],
    ["C:\\Users\\dev", "\\\\server\\share", "\\\\server\\share"],
    ["/home/dev", "alpha", null],
  ])("resolves navigation from %s with %s", (current, query, target) => {
    expect(directoryNavigationTarget(current, query)).toBe(target);
  });
});

describe("breadcrumbs", () => {
  it("splits POSIX, drive and UNC paths root first", () => {
    expect(breadcrumbSegments("/home/dev/src")).toEqual([
      { label: "/", path: "/" },
      { label: "home", path: "/home" },
      { label: "dev", path: "/home/dev" },
      { label: "src", path: "/home/dev/src" },
    ]);
    expect(breadcrumbSegments("/")).toEqual([{ label: "/", path: "/" }]);
    expect(breadcrumbSegments("C:\\Users\\dev")).toEqual([
      { label: "C:\\", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "dev", path: "C:\\Users\\dev" },
    ]);
    expect(breadcrumbSegments("\\\\server\\share\\games").map((s) => s.path)).toEqual([
      "\\\\server\\share",
      "\\\\server\\share\\games",
    ]);
    expect(breadcrumbSegments("~/dev").map((s) => s.path)).toEqual(["~", "~/dev"]);
  });
});

describe("sidebar places", () => {
  it("lists home, brand and root places, then distinct project parents", () => {
    const { places, locations } = buildDirectoryPlaces({
      brandDirectory: "/srv/projects",
      currentPath: "/home/dev",
      projectPaths: ["/home/dev/src/a", "/home/dev/src/b", "/srv/projects/c", "/work/games/d"],
    });
    expect(places.map((p) => p.path)).toEqual(["~", "/srv/projects", "/"]);
    expect(locations.map((p) => [p.label, p.path])).toEqual([
      ["src", "/home/dev/src"],
      ["games", "/work/games"],
    ]);
  });
});
