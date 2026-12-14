import { realpath } from "node:fs/promises";
import { areEquivalentPaths, getLexicalRelativePath } from "./path.js";

/**
 * Realpath-aware path matching for hot paths such as file watcher callbacks.
 *
 * `getRealpathAwareRelativePath` and friends call `realpathSync` on both paths
 * for every comparison. Each call lstats every path component, which costs
 * milliseconds on drvfs/9p mounts (`/mnt/<drive>` under WSL) and can stall the
 * event loop for minutes when a watcher delivers a burst of events.
 *
 * This cache resolves each root's realpath once, asynchronously, and compares
 * candidates lexically against the root's known spellings. Until a root has
 * resolved, only its given spelling is used; watcher event paths are built
 * from the watched root string, so that spelling already matches them.
 */
export class RealpathVariantCache {
  private readonly variants = new Map<string, string[]>();
  private readonly pending = new Set<string>();

  /** Spellings of `root` known so far. Starts an async resolve on first use. */
  get(root: string): string[] {
    const known = this.variants.get(root);
    if (known) return known;
    void this.prime(root);
    return [root];
  }

  async prime(root: string): Promise<void> {
    if (this.variants.has(root) || this.pending.has(root)) return;
    this.pending.add(root);
    try {
      const resolved = await realpath(root).catch(() => null);
      this.variants.set(root, resolved && resolved !== root ? [root, resolved] : [root]);
    } finally {
      this.pending.delete(root);
    }
  }

  /**
   * Spellings of `candidate`: as given, plus the same suffix under each known
   * spelling of `watchRoot` when the candidate came from a watcher on that root.
   */
  candidateVariants(watchRoot: string, candidate: string): string[] {
    const variants = [candidate];
    const roots = this.get(watchRoot);
    for (const root of roots) {
      const relative = getLexicalRelativePath(root, candidate);
      if (relative === null) continue;
      for (const other of roots) {
        if (other === root) continue;
        variants.push(relative === "" ? other : `${other.replace(/[\\/]+$/u, "")}/${relative}`);
      }
      break;
    }
    return variants;
  }

  relativePath(root: string, candidates: string[]): string | null {
    for (const rootVariant of this.get(root)) {
      for (const candidate of candidates) {
        const relative = getLexicalRelativePath(rootVariant, candidate);
        if (relative !== null) return relative;
      }
    }
    return null;
  }

  isInside(root: string, candidates: string[]): boolean {
    return this.relativePath(root, candidates) !== null;
  }

  matches(root: string, candidates: string[]): boolean {
    return this.get(root).some((rootVariant) =>
      candidates.some((candidate) => areEquivalentPaths(rootVariant, candidate)),
    );
  }

  clear(): void {
    this.variants.clear();
  }
}
