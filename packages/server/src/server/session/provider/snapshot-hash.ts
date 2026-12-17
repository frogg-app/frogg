/**
 * Canonical JSON for hashing a providers snapshot: object keys sorted (UTF-16
 * order) at every depth, `undefined` members dropped, otherwise
 * `JSON.stringify`. The Rust daemon (`agents::canonical_json`) serialises the
 * same way, so a snapshot hash is the same from either daemon.
 */
export function canonicalSnapshotJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value) ?? "null";
  }
  if (Array.isArray(value)) {
    const items = value.map((item) => (item === undefined ? "null" : canonicalSnapshotJson(item)));
    return `[${items.join(",")}]`;
  }
  const record = value as Record<string, unknown>;
  const members = Object.keys(record)
    .filter((key) => record[key] !== undefined)
    .sort()
    .map((key) => `${JSON.stringify(key)}:${canonicalSnapshotJson(record[key])}`);
  return `{${members.join(",")}}`;
}
