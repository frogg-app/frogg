/**
 * Titles never show markdown quote markers. Current daemons already send a
 * quote-derived title as “text”; this gives titles stored by older daemons
 * (`> text`) the same form.
 */
export function displayQuotedTitle(title: string): string;
export function displayQuotedTitle(title: string | null): string | null;
export function displayQuotedTitle(title: string | null): string | null {
  if (title === null) return null;
  const trimmed = title.trim();
  if (!trimmed.startsWith(">")) return title;
  const text = trimmed.replace(/^(?:\s*>)+\s*/, "").trim();
  return text ? `“${text}”` : "";
}
