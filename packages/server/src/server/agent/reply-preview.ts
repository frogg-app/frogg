/** Max length of `lastReplyPreview`. */
export const REPLY_PREVIEW_MAX = 200;

/**
 * A short plain-text preview of an assistant reply for notifications: code blocks dropped,
 * light markdown stripped, whitespace collapsed, cut to {@link REPLY_PREVIEW_MAX} chars.
 */
export function toReplyPreview(text: string): string | undefined {
  const plain = text
    .replace(/```[\s\S]*?(```|$)/g, " ")
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s{0,3}(#{1,6}\s+|>\s?|[-*+]\s+|\d+\.\s+)/gm, "")
    .replace(/(\*\*|__|~~|`)/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (!plain) return undefined;
  const chars = Array.from(plain);
  if (chars.length <= REPLY_PREVIEW_MAX) return plain;
  return `${chars
    .slice(0, REPLY_PREVIEW_MAX - 1)
    .join("")
    .trimEnd()}…`;
}
