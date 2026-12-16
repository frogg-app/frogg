import { brand } from "@frogg/branding";
import { useFetchQuery } from "@/data/query";
import { parseChangelog, type ChangelogEntry } from "./parse-changelog";

const repository = brand.distribution.repository;
/** Branch and file holding the short per-release notes. Move to `frogg-next` once merged there. */
const CHANGELOG_REF = "feat/next-changelog";
const CHANGELOG_PATH = "CHANGELOG.next.md";

/**
 * The changelog is fetched at runtime from the repository, so an update
 * prompt shows notes for versions newer than this build. GitHub raw files allow CORS on
 * web and need no token. `null` when the brand does not publish to a GitHub repository.
 */
export const CHANGELOG_SOURCE_URL = repository
  ? `https://raw.githubusercontent.com/${repository}/${CHANGELOG_REF}/${CHANGELOG_PATH}`
  : null;
/** Human-readable changelog, for "View on web". */
export const CHANGELOG_WEB_URL = repository
  ? `https://github.com/${repository}/blob/${CHANGELOG_REF}/${CHANGELOG_PATH}`
  : brand.distribution.releaseBase;

async function fetchChangelog(): Promise<ChangelogEntry[]> {
  if (!CHANGELOG_SOURCE_URL) return [];
  const response = await fetch(CHANGELOG_SOURCE_URL, { cache: "no-cache" });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return parseChangelog(await response.text());
}

export function useChangelog(enabled = true) {
  return useFetchQuery({
    queryKey: ["changelog", CHANGELOG_SOURCE_URL],
    queryFn: fetchChangelog,
    dataShape: "list",
    staleTimeMs: 10 * 60 * 1000,
    remountReadsCache: true,
    enabled: enabled && CHANGELOG_SOURCE_URL !== null,
  });
}
