// CHANGELOG.md is a list of `## <version> — <date>` sections, newest first, with an
// `## Unreleased` section on top for changes not yet in a published build.

export interface ChangelogEntry {
  /** `null` for the Unreleased section. */
  version: string | null;
  date: string | null;
  /** Markdown body of the section, trimmed. */
  notes: string;
}

const HEADING = /^##\s+(.+?)\s*$/;
const VERSION_HEADING = /^v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)(?:\s+[—–-]\s+(.+))?$/;

export function parseChangelog(markdown: string): ChangelogEntry[] {
  const entries: ChangelogEntry[] = [];
  let current: {
    version: string | null;
    date: string | null;
    lines: string[];
  } | null = null;
  const flush = () => {
    if (!current) return;
    const notes = unwrapSoftBreaks(current.lines).join("\n").trim();
    if (notes) entries.push({ version: current.version, date: current.date, notes });
    current = null;
  };
  for (const line of markdown.split(/\r?\n/)) {
    const heading = HEADING.exec(line);
    if (heading) {
      flush();
      const title = heading[1] ?? "";
      if (/^unreleased$/i.test(title)) {
        current = { version: null, date: null, lines: [] };
        continue;
      }
      const version = VERSION_HEADING.exec(title);
      if (version)
        current = {
          version: version[1] ?? null,
          date: version[2] ?? null,
          lines: [],
        };
      continue;
    }
    current?.lines.push(line);
  }
  flush();
  return entries;
}

const BLOCK_START = /^(?:[-*+]\s|\d+[.)]\s|#|>|\||```|~~~)/;

/**
 * CHANGELOG.md hard-wraps prose at 100 columns. Markdown treats those newlines as spaces,
 * but the app's renderer keeps them, so join each wrapped line onto the one before it.
 */
function unwrapSoftBreaks(lines: readonly string[]): string[] {
  const out: string[] = [];
  let inFence = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (/^(```|~~~)/.test(trimmed)) inFence = !inFence;
    const previous = out[out.length - 1];
    const joins =
      !inFence &&
      previous !== undefined &&
      previous.trim() !== "" &&
      !/^\s*(```|~~~)/.test(previous) &&
      trimmed !== "" &&
      !BLOCK_START.test(trimmed);
    if (joins) out[out.length - 1] = `${previous} ${trimmed}`;
    else out.push(line);
  }
  return out;
}

export function normalizeVersion(version: string): string {
  return version.trim().replace(/^v/i, "");
}

/**
 * The notes for `version`. A release without its own section (betas are cut from main
 * without moving Unreleased) gets the Unreleased notes, flagged as such.
 */
export function findChangelogEntry(
  entries: readonly ChangelogEntry[],
  version: string,
): { entry: ChangelogEntry; exact: boolean } | null {
  const wanted = normalizeVersion(version);
  const exact = entries.find((entry) => entry.version === wanted);
  if (exact) return { entry: exact, exact: true };
  const unreleased = entries.find((entry) => entry.version === null);
  return unreleased ? { entry: unreleased, exact: false } : null;
}
