import { isAbsolutePath } from "@/utils/path";

export interface MarkdownPreviewPathTarget {
  /** Workspace-relative when inside the workspace root ("." for the root), otherwise absolute. */
  path: string;
  absolutePath: string;
}

export type MarkdownPreviewLink =
  | { kind: "external" }
  | { kind: "unsupported" }
  | { kind: "anchor"; anchor: string }
  | (MarkdownPreviewPathTarget & {
      kind: "path";
      anchor: string | null;
      /** For a link starting with "/": the same path under the workspace root, tried when the
       * filesystem path does not exist (GitHub resolves such links against the repository). */
      rootRelative: MarkdownPreviewPathTarget | null;
    });

const WEB_URL_PATTERN = /^https?:\/\//i;
const URL_SCHEME_PATTERN = /^[A-Za-z][A-Za-z0-9+.-]*:/;
const WINDOWS_DRIVE_PATTERN = /^[A-Za-z]:\//;
const LINE_ANCHOR_PATTERN = /^L(\d+)(?:-L?(\d+))?$/;

/**
 * Classify a link from a markdown document shown in the file Preview. Relative paths resolve
 * against the folder of the document. Only http(s) links open externally; any other scheme is
 * reported as unsupported so the caller can say so.
 */
export function resolveMarkdownPreviewLink(input: {
  href: string;
  documentPath: string;
  workspaceRoot: string;
}): MarkdownPreviewLink | null {
  const href = input.href.trim();
  if (!href) return null;
  if (WEB_URL_PATTERN.test(href)) return { kind: "external" };
  if (href.startsWith("//")) return { kind: "unsupported" };

  const hashIndex = href.indexOf("#");
  const anchor = hashIndex >= 0 ? decodeLinkPart(href.slice(hashIndex + 1)) : "";
  const encodedPath = (hashIndex >= 0 ? href.slice(0, hashIndex) : href).replace(/\?.*$/, "");
  if (!encodedPath) {
    return anchor ? { kind: "anchor", anchor } : null;
  }

  // Decode first: markdown-it percent-encodes backslashes, so C:\kb\x.md arrives as C:%5Ckb%5Cx.md.
  const linkPath = toSlashes(decodeLinkPart(encodedPath));
  if (URL_SCHEME_PATTERN.test(linkPath) && !isAbsolutePath(linkPath)) {
    return { kind: "unsupported" };
  }

  const root = toSlashes(input.workspaceRoot.trim()).replace(/(.)\/+$/, "$1");
  const documentPath = toSlashes(input.documentPath.trim());
  const absoluteDocument = isAbsolutePath(documentPath) ? documentPath : `${root}/${documentPath}`;
  // A bare "/" means the repository root, as on GitHub, not the filesystem root.
  const bareSlash = linkPath.replace(/\/+$/, "") === "" && isAbsolutePath(root);
  let absoluteLink = linkPath;
  if (bareSlash) absoluteLink = root;
  else if (!isAbsolutePath(linkPath)) absoluteLink = `${parentOf(absoluteDocument)}/${linkPath}`;
  const target = pathTarget(absoluteLink, root);
  const rootRelative =
    linkPath.startsWith("/") && isAbsolutePath(root)
      ? pathTarget(`${root}/${linkPath}`, root)
      : null;
  return {
    kind: "path",
    ...target,
    anchor: anchor || null,
    rootRelative:
      rootRelative && rootRelative.absolutePath !== target.absolutePath ? rootRelative : null,
  };
}

/** GitHub's line anchors: `#L10` or `#L10-L20`. */
export function parseLineAnchor(anchor: string): { lineStart: number; lineEnd?: number } | null {
  const match = LINE_ANCHOR_PATTERN.exec(anchor);
  if (!match) return null;
  const lineStart = Number(match[1]);
  return match[2] ? { lineStart, lineEnd: Number(match[2]) } : { lineStart };
}

/** GitHub-style heading slug: lower case, punctuation dropped, spaces become hyphens. */
export function markdownHeadingSlug(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}\s_-]/gu, "")
    .replace(/\s/g, "-");
}

/**
 * Find the heading an anchor names. `headingsBySlug` lists the headings sharing each base slug
 * in document order; GitHub names repeats `slug-1`, `slug-2`, … so those pick the nth one.
 */
export function findHeadingForAnchor<T>(
  headingsBySlug: ReadonlyMap<string, readonly T[]>,
  anchor: string,
): T | null {
  const slug = markdownHeadingSlug(anchor);
  const exact = headingsBySlug.get(slug)?.[0];
  if (exact) return exact;
  const repeat = /^(.*)-(\d+)$/.exec(slug);
  if (!repeat) return null;
  return headingsBySlug.get(repeat[1])?.[Number(repeat[2])] ?? null;
}

export function parentOf(path: string): string {
  const index = path.lastIndexOf("/");
  if (index < 0) return ".";
  if (index === 0) return "/";
  const parent = path.slice(0, index);
  return WINDOWS_DRIVE_PATTERN.test(`${parent}/`) && parent.length === 2 ? `${parent}/` : parent;
}

function decodeLinkPart(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function toSlashes(value: string): string {
  return value.replace(/\\/g, "/");
}

function collapsePath(path: string): string {
  const prefix = WINDOWS_DRIVE_PATTERN.test(path) ? path.slice(0, 3) : "/";
  const segments: string[] = [];
  for (const segment of path.slice(prefix.length).split("/")) {
    if (!segment || segment === ".") continue;
    if (segment === "..") segments.pop();
    else segments.push(segment);
  }
  return prefix + segments.join("/");
}

function pathTarget(path: string, root: string): MarkdownPreviewPathTarget {
  const absolutePath = collapsePath(path);
  return { path: relativeToRoot(absolutePath, root) ?? absolutePath, absolutePath };
}

function relativeToRoot(path: string, root: string): string | null {
  const base = root.replace(/\/+$/, "");
  if (!base || !isAbsolutePath(base)) return null;
  const caseless = WINDOWS_DRIVE_PATTERN.test(path);
  const comparePath = caseless ? path.toLowerCase() : path;
  const compareBase = caseless ? base.toLowerCase() : base;
  if (comparePath === compareBase) return ".";
  if (!comparePath.startsWith(`${compareBase}/`)) return null;
  return path.slice(base.length + 1);
}
