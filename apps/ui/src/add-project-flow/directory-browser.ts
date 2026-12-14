import type { FileExplorerResponse } from "@frogg/protocol/messages";
import type { ComponentType } from "react";
import { Folder, RotateCw } from "lucide-react-native";
import { i18n } from "@/localisation/i18next";
import { shortenPath } from "@/utils/shorten-path";
import { joinDirectoryPath, parentDirectory } from "./options";

type DirectoryListing = NonNullable<FileExplorerResponse["payload"]["directory"]>;

interface DirectoryBrowserInput {
  directory: string;
  query: string;
  listing: DirectoryListing | undefined;
  pending: boolean;
  showHiddenFolders: boolean;
  failed: boolean;
  navigate: (path: string) => void;
  retry: () => void;
}

export interface DirectoryBrowserRow {
  id: string;
  /** A folder row can be selected as the target; the others are actions. */
  kind: "folder" | "navigate" | "retry";
  /** The folder's path, for folder rows. */
  path?: string;
  title: string;
  subtitle: string | null;
  icon: ComponentType<{ size?: number; color?: string }>;
  disabled?: boolean;
  testID: string;
  select: () => void;
}

export function directoryNavigationTarget(currentPath: string, query: string): string | null {
  const typed = query.trim();
  if (!typed) return null;
  if (/^(~(?:[\\/]|$)|\/|\\\\|[A-Za-z]:[\\/])/.test(typed)) return typed;
  if (typed === "." || typed === ".." || /[\\/]/.test(typed)) {
    return joinDirectoryPath(currentPath, typed);
  }
  return null;
}

/** Dot-prefixed folders are hidden from listings unless the user opts in. */
export function isVisibleDirectoryName(name: string, showHiddenFolders: boolean): boolean {
  return showHiddenFolders || !name.startsWith(".");
}

/**
 * The directory the browser is showing. Older 0.6 daemons omit the resolved
 * path, so the requested one stands in.
 */
export function browsedDirectoryPath(
  directory: string,
  listing: DirectoryListing | undefined,
): string {
  // COMPAT(directoryAbsolutePath): remove once the daemon floor includes this field (after 2027-03-13).
  return listing?.absolutePath ?? directory;
}

/**
 * The rows of the shared directory browser: the subfolders of the current
 * directory, after a "navigate to the typed path" or retry action when those
 * apply. Going up is the toolbar's job (Up button, breadcrumbs), as in a file
 * manager, so the list holds only real folders.
 */
export function buildDirectoryBrowserRows(input: DirectoryBrowserInput): DirectoryBrowserRow[] {
  const { listing, pending, failed, navigate } = input;
  const currentPath = browsedDirectoryPath(input.directory, listing);
  const rows: DirectoryBrowserRow[] = [];
  const target = directoryNavigationTarget(currentPath, input.query);
  if (target)
    rows.push({
      id: `navigate:${target}`,
      kind: "navigate",
      title: i18n.t("directoryBrowser.navigatePath", {
        path: input.query.trim(),
      }),
      subtitle: null,
      icon: Folder,
      testID: "add-project-flow-navigate-directory",
      select: () => {
        navigate(target);
        if (target === input.directory) input.retry();
      },
    });
  if (failed)
    rows.push({
      id: "retry",
      kind: "retry",
      title: i18n.t("common.actions.retry"),
      subtitle: null,
      icon: RotateCw,
      testID: "add-project-flow-retry-directory",
      select: input.retry,
    });
  if (!listing || pending || failed || target) return rows;
  const filter = input.query.trim().toLowerCase();
  const directories = listing.entries.filter(
    (entry) =>
      entry.kind === "directory" &&
      isVisibleDirectoryName(entry.name, input.showHiddenFolders) &&
      entry.name.toLowerCase().includes(filter),
  );
  directories.sort((left, right) =>
    left.name.localeCompare(right.name, undefined, { numeric: true }),
  );
  for (const entry of directories) {
    const childPath = joinDirectoryPath(currentPath, entry.name);
    rows.push({
      id: childPath,
      kind: "folder",
      path: childPath,
      title: entry.name,
      subtitle: null,
      icon: Folder,
      testID: `add-project-flow-path-${encodeURIComponent(childPath)}`,
      select: () => navigate(childPath),
    });
  }
  return rows;
}

export interface BreadcrumbSegment {
  label: string;
  path: string;
}

/**
 * Splits an absolute path into clickable breadcrumbs, root first. Handles
 * POSIX (`/a/b`), drive (`C:\a`) and UNC (`\\server\share\a`) paths.
 */
export function breadcrumbSegments(path: string): BreadcrumbSegment[] {
  const separator = path.includes("\\") && !path.includes("/") ? "\\" : "/";
  const normalized = path.replace(/\\/g, "/");
  let root: string;
  let rest: string;
  const unc = normalized.match(/^\/\/[^/]+\/[^/]+/);
  const drive = normalized.match(/^[A-Za-z]:/);
  if (unc) {
    root = unc[0];
    rest = normalized.slice(root.length);
  } else if (drive) {
    root = `${drive[0]}/`;
    rest = normalized.slice(drive[0].length);
  } else if (normalized.startsWith("/")) {
    root = "/";
    rest = normalized;
  } else {
    // A relative or `~` path: the first segment is its own root.
    const [first = normalized, ...others] = normalized.split("/");
    root = first;
    rest = others.join("/");
  }
  const toNative = (value: string) => (separator === "\\" ? value.replace(/\//g, "\\") : value);
  const segments: BreadcrumbSegment[] = [
    { label: unc ? root.slice(2).replace("/", "\\") : toNative(root), path: toNative(root) },
  ];
  let current = root;
  for (const part of rest.split("/").filter(Boolean)) {
    current = current.endsWith("/") ? `${current}${part}` : `${current}/${part}`;
    segments.push({ label: part, path: toNative(current) });
  }
  return segments;
}

export interface DirectoryPlace {
  id: string;
  label: string;
  path: string;
  kind: "home" | "projects" | "root" | "location";
}

/**
 * The browser sidebar: fixed places (home, the brand's project root, the
 * filesystem root), then the distinct parents of the host's existing
 * projects, which is where new ones usually go too.
 */
export function buildDirectoryPlaces(input: {
  brandDirectory: string;
  currentPath: string;
  projectPaths: string[];
  limit?: number;
}): { places: DirectoryPlace[]; locations: DirectoryPlace[] } {
  const places: DirectoryPlace[] = [
    { id: "home", label: i18n.t("directoryBrowser.places.home"), path: "~", kind: "home" },
  ];
  if (input.brandDirectory !== "~") {
    places.push({
      id: "projects",
      label: i18n.t("directoryBrowser.places.projects"),
      path: input.brandDirectory,
      kind: "projects",
    });
  }
  const root = breadcrumbSegments(input.currentPath)[0]?.path;
  if (root && root !== "~") {
    places.push({
      id: "root",
      label: i18n.t("directoryBrowser.places.root"),
      path: root,
      kind: "root",
    });
  }
  const seen = new Set(places.map((place) => shortenPath(place.path)));
  const locations: DirectoryPlace[] = [];
  for (const projectPath of input.projectPaths) {
    const parent = parentDirectory(projectPath);
    if (!parent) continue;
    const key = shortenPath(parent);
    if (seen.has(key)) continue;
    seen.add(key);
    const label =
      parent
        .replace(/[\\/]+$/, "")
        .split(/[\\/]/)
        .pop() || parent;
    locations.push({ id: `location:${parent}`, label, path: parent, kind: "location" });
    if (locations.length >= (input.limit ?? 8)) break;
  }
  return { places, locations };
}
