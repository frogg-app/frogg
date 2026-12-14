/**
 * In-memory async value cache for provider probes whose result does not depend on
 * the caller (for example a global model catalog or binary availability).
 *
 * - Concurrent loads are deduplicated.
 * - Rejections are never cached, so the next call retries.
 * - Within `ttlMs` the cached value is returned without loading.
 * - Past `ttlMs`, if `staleWhileRevalidate` is set, the stale value is returned
 *   immediately and a background reload replaces it; otherwise the caller waits.
 * - `force` always loads (sharing an in-flight load) and bypasses the cache.
 */
export interface CachedAsyncValueOptions {
  ttlMs: number;
  staleWhileRevalidate?: boolean;
  now?: () => number;
  onBackgroundError?: (error: unknown) => void;
}

export class CachedAsyncValue<T> {
  private value: { data: T; loadedAt: number } | null = null;
  private inFlight: Promise<T> | null = null;
  private generation = 0;
  private readonly now: () => number;

  constructor(
    private readonly load: () => Promise<T>,
    private readonly options: CachedAsyncValueOptions,
  ) {
    this.now = options.now ?? Date.now;
  }

  async get(options: { force?: boolean } = {}): Promise<T> {
    const cached = this.value;
    if (!options.force && cached) {
      if (this.now() - cached.loadedAt < this.options.ttlMs) {
        return cached.data;
      }
      if (this.options.staleWhileRevalidate) {
        this.reload().catch((error: unknown) => this.options.onBackgroundError?.(error));
        return cached.data;
      }
    }
    return this.reload();
  }

  invalidate(): void {
    this.value = null;
    this.generation += 1;
  }

  private reload(): Promise<T> {
    if (this.inFlight) {
      return this.inFlight;
    }
    const generation = this.generation;
    const promise = this.load().then((data) => {
      if (generation === this.generation) {
        this.value = { data, loadedAt: this.now() };
      }
      return data;
    });
    this.inFlight = promise;
    const clear = () => {
      if (this.inFlight === promise) {
        this.inFlight = null;
      }
    };
    promise.then(clear, clear);
    return promise;
  }
}
