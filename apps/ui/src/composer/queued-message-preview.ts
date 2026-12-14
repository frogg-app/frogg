/**
 * Plain-text preview of a queued message. The queue row shows two clamped lines, so markdown
 * syntax (quote markers, backticks, emphasis, links) is dropped rather than rendered.
 */
export function queuedMessagePreview(markdown: string): string {
  return markdown
    .replace(/^```[^\n]*$/gm, "")
    .split("\n")
    .map((line) =>
      line
        .replace(/^\s{0,3}(?:>\s?)+/, "")
        .replace(/^\s{0,3}#{1,6}\s+/, "")
        .replace(/^\s*(?:[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?/, "")
        .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
        .replace(/`+([^`]+)`+/g, "$1")
        .replace(/(\*\*|__)(?=\S)(.+?)(?<=\S)\1/g, "$2")
        .replace(/(^|[^\w*])([*_])(?=\S)(.+?)(?<=\S)\2(?![\w*])/g, "$1$3")
        .replace(/~~(.+?)~~/g, "$1")
        .trim(),
    )
    .filter((line) => line.length > 0)
    .join("\n");
}
