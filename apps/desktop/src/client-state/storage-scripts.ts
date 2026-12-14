/**
 * Scripts run in the hidden storage page of a client state run, as source text for
 * `executeJavaScript`. Pure functions of their arguments, so tests run them against a fake
 * `localStorage`.
 */

export function readEntriesScript(prefix: string): string {
  return `(() => {
    const prefix = ${JSON.stringify(prefix)};
    const entries = {};
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i);
      if (key !== null && key.startsWith(prefix)) entries[key.slice(prefix.length)] = localStorage.getItem(key);
    }
    return entries;
  })()`;
}

export function readKeysScript(prefix: string, keys: readonly string[]): string {
  return `(() => {
    const prefix = ${JSON.stringify(prefix)};
    const out = {};
    for (const key of ${JSON.stringify(keys)}) out[key] = localStorage.getItem(prefix + key);
    return out;
  })()`;
}

/**
 * Writes `values` (null removes a key) and reads them back. Any failure part-way, a full quota
 * included, puts every key back as `previous` had it before answering. The read-back is the
 * page's own view of storage, not proof of what is on disk; `flushStorageData` does that part.
 */
export function writeKeysScript(
  prefix: string,
  values: Record<string, string | null>,
  previous: Record<string, string | null>,
): string {
  return `(() => {
    const prefix = ${JSON.stringify(prefix)};
    const values = ${JSON.stringify(values)};
    const previous = ${JSON.stringify(previous)};
    const put = (entries) => {
      for (const [key, value] of Object.entries(entries)) {
        if (value === null) localStorage.removeItem(prefix + key);
        else localStorage.setItem(prefix + key, value);
      }
    };
    try {
      put(values);
      const wrong = Object.keys(values).find((key) => localStorage.getItem(prefix + key) !== values[key]);
      if (wrong === undefined) return { ok: true };
      put(previous);
      return { ok: false, message: wrong + " did not read back as written" };
    } catch (error) {
      try { put(previous); } catch (restoreError) {
        return { ok: false, restored: false, message: String(error) + "; restoring failed: " + String(restoreError) };
      }
      return { ok: false, message: String(error) };
    }
  })()`;
}
