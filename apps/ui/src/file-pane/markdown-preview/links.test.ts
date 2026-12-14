import { describe, expect, it } from "vitest";
import { createMarkdownParser } from "@/utils/markdown-parser";
import {
  findHeadingForAnchor,
  markdownHeadingSlug,
  parseLineAnchor,
  resolveMarkdownPreviewLink,
} from "./links";

const parser = createMarkdownParser({ linkify: true });

/** The href the Preview's parser hands the link handler for a markdown link destination. */
function hrefOf(destination: string): string {
  const inline = parser.parseInline(`[x](${destination})`, {})[0];
  const link = inline?.children?.find((token) => token.type === "link_open");
  const href = link?.attrGet("href");
  if (href == null) throw new Error(`no link parsed from ${destination}`);
  return href;
}

function resolve(destination: string, documentPath = "docs/guide/index.md", root = "/repo") {
  return resolveMarkdownPreviewLink({
    href: hrefOf(destination),
    documentPath,
    workspaceRoot: root,
  });
}

describe("resolveMarkdownPreviewLink", () => {
  it("opens only web links externally", () => {
    expect(resolve("https://example.com/a.md")).toEqual({ kind: "external" });
    expect(resolve("HTTP://example.com")).toEqual({ kind: "external" });
  });

  it("reports other schemes as unsupported instead of passing them on", () => {
    expect(resolve("mailto:someone@example.com")).toEqual({ kind: "unsupported" });
    expect(resolve("vscode://file/x")).toEqual({ kind: "unsupported" });
    expect(resolve("//example.com/a")).toEqual({ kind: "unsupported" });
  });

  it("treats a bare fragment as a heading in the current document", () => {
    expect(resolve("#Getting%20started")).toEqual({ kind: "anchor", anchor: "Getting started" });
    expect(
      resolveMarkdownPreviewLink({ href: "#", documentPath: "a.md", workspaceRoot: "/r" }),
    ).toBeNull();
  });

  it("resolves relative paths against the document's folder", () => {
    expect(resolve("other.md")).toEqual({
      kind: "path",
      path: "docs/guide/other.md",
      absolutePath: "/repo/docs/guide/other.md",
      anchor: null,
      rootRelative: null,
    });
    expect(resolve("./a/b.md")).toMatchObject({ path: "docs/guide/a/b.md" });
    expect(resolve("../folder/doc.md#setup")).toMatchObject({
      path: "docs/folder/doc.md",
      anchor: "setup",
    });
  });

  it("decodes encoded paths and drops query strings", () => {
    expect(resolve("my%20doc.md?plain=1")).toMatchObject({ path: "docs/guide/my doc.md" });
    expect(resolve("<my doc.md>")).toMatchObject({ path: "docs/guide/my doc.md" });
  });

  it("accepts the workspace root itself", () => {
    expect(resolve("../../")).toMatchObject({ path: ".", absolutePath: "/repo" });
    expect(resolve("..", "docs/x.md", "/repo/")).toMatchObject({ path: "." });
  });

  it("keeps targets outside the workspace root absolute", () => {
    expect(resolve("../../../notes/kb.md")).toMatchObject({ path: "/notes/kb.md" });
    expect(resolve("linked.md", "/home/me/kb/index.md")).toMatchObject({
      path: "/home/me/kb/linked.md",
    });
  });

  it("tries a leading-slash link as a filesystem path, then under the workspace root", () => {
    expect(resolve("/docs/a.md")).toMatchObject({
      path: "/docs/a.md",
      rootRelative: { path: "docs/a.md", absolutePath: "/repo/docs/a.md" },
    });
    expect(resolve("/repo/README.md")).toMatchObject({ path: "README.md" });
    expect(resolve("/")).toMatchObject({ path: ".", absolutePath: "/repo", rootRelative: null });
  });

  it("handles Windows paths as markdown-it encodes them", () => {
    expect(hrefOf("C:\\kb\\x.md")).toBe("C:%5Ckb%5Cx.md");
    expect(resolve("C:\\kb\\x.md", "notes/a.md", "C:\\Work\\repo")).toMatchObject({
      kind: "path",
      path: "C:/kb/x.md",
      rootRelative: null,
    });
    expect(resolve("..\\b\\c.md", "src/a/doc.md", "C:\\Work\\repo")).toMatchObject({
      path: "src/b/c.md",
      absolutePath: "C:/Work/repo/src/b/c.md",
    });
    expect(resolve("D:/kb/x.md")).toMatchObject({ path: "D:/kb/x.md" });
  });
});

describe("parseLineAnchor", () => {
  it("reads GitHub line anchors", () => {
    expect(parseLineAnchor("L10")).toEqual({ lineStart: 10 });
    expect(parseLineAnchor("L10-L20")).toEqual({ lineStart: 10, lineEnd: 20 });
    expect(parseLineAnchor("setup")).toBeNull();
  });
});

describe("markdownHeadingSlug", () => {
  it("follows GitHub's heading slugs", () => {
    expect(markdownHeadingSlug("Getting Started!")).toBe("getting-started");
    expect(markdownHeadingSlug("API: v2 (beta)")).toBe("api-v2-beta");
    expect(markdownHeadingSlug("snake_case & kebab-case")).toBe("snake_case--kebab-case");
  });

  it("keeps combining marks, as GitHub does", () => {
    expect(markdownHeadingSlug("Cafe\u0301 notes")).toBe("cafe\u0301-notes");
    expect(markdownHeadingSlug("हिन्दी")).toBe("हिन्दी");
  });
});

describe("findHeadingForAnchor", () => {
  const headings = new Map([
    ["setup", ["first", "second", "third"]],
    ["notes", ["only"]],
  ]);

  it("numbers repeated headings like GitHub", () => {
    expect(findHeadingForAnchor(headings, "setup")).toBe("first");
    expect(findHeadingForAnchor(headings, "setup-1")).toBe("second");
    expect(findHeadingForAnchor(headings, "setup-2")).toBe("third");
    expect(findHeadingForAnchor(headings, "setup-3")).toBeNull();
    expect(findHeadingForAnchor(headings, "Notes")).toBe("only");
  });
});
