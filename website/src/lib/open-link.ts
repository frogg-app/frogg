/**
 * https://frogg.app/open/<path> → frogg://<path>.
 *
 * Discord and most chat apps only hyperlink http(s), so Frogg shares session
 * links as https://frogg.app/open/h/<serverId>/agent/<agentId>. The /open page
 * turns that back into the app's custom-scheme deep link
 * (packages/protocol/src/agent-deep-link.ts).
 *
 * Only shapes the app parses are accepted, the scheme is fixed and each
 * segment is limited to a conservative ID charset, so the page can never
 * redirect to another scheme or host.
 */

export const OPEN_PREFIX = "/open/";
const SCHEME = "frogg";
const SEGMENT = /^[A-Za-z0-9._~:@-]{1,200}$/;

export interface OpenTarget {
  serverId: string;
  agentId: string;
  deepLink: string;
}

function decodeSegment(raw: string): string | null {
  let value: string;
  try {
    value = decodeURIComponent(raw).trim();
  } catch {
    return null;
  }
  return SEGMENT.test(value) ? value : null;
}

/** Parse a /open/... pathname into a frogg:// deep link, or null if it is not a supported shape. */
export function parseOpenPath(pathname: string): OpenTarget | null {
  if (!pathname.startsWith(OPEN_PREFIX)) return null;
  const segments = pathname.slice(OPEN_PREFIX.length).split("/");
  if (segments.at(-1) === "") segments.pop();
  if (segments.length !== 4 || segments[0] !== "h" || segments[2] !== "agent") return null;
  const serverId = decodeSegment(segments[1] ?? "");
  const agentId = decodeSegment(segments[3] ?? "");
  if (!serverId || !agentId) return null;
  return {
    serverId,
    agentId,
    deepLink: `${SCHEME}://h/${encodeURIComponent(serverId)}/agent/${encodeURIComponent(agentId)}`,
  };
}
