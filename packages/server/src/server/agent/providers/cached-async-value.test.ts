import { describe, expect, it, vi } from "vitest";
import { CachedAsyncValue } from "./cached-async-value.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("CachedAsyncValue", () => {
  it("dedupes concurrent loads and reuses the value within the ttl", async () => {
    const load = vi.fn(async () => "a");
    const cache = new CachedAsyncValue(load, { ttlMs: 1000, now: () => 0 });
    expect(await Promise.all([cache.get(), cache.get()])).toEqual(["a", "a"]);
    expect(await cache.get()).toBe("a");
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("does not cache failures", async () => {
    const load = vi.fn().mockRejectedValueOnce(new Error("boom")).mockResolvedValueOnce("ok");
    const cache = new CachedAsyncValue<string>(load, { ttlMs: 1000 });
    await expect(cache.get()).rejects.toThrow("boom");
    expect(await cache.get()).toBe("ok");
  });

  it("reloads after the ttl when not stale-while-revalidate", async () => {
    let now = 0;
    let n = 0;
    const cache = new CachedAsyncValue(async () => ++n, {
      ttlMs: 60,
      now: () => now,
    });
    expect(await cache.get()).toBe(1);
    now = 59;
    expect(await cache.get()).toBe(1);
    now = 60;
    expect(await cache.get()).toBe(2);
  });

  it("force bypasses a fresh value", async () => {
    let n = 0;
    const cache = new CachedAsyncValue(async () => ++n, {
      ttlMs: 1000,
      now: () => 0,
    });
    expect(await cache.get()).toBe(1);
    expect(await cache.get({ force: true })).toBe(2);
    expect(await cache.get()).toBe(2);
  });

  it("serves stale values immediately and refreshes in the background", async () => {
    let now = 0;
    const second = deferred<string>();
    const load = vi.fn().mockResolvedValueOnce("old").mockReturnValueOnce(second.promise);
    const cache = new CachedAsyncValue<string>(load, {
      ttlMs: 10,
      staleWhileRevalidate: true,
      now: () => now,
    });
    expect(await cache.get()).toBe("old");
    now = 20;
    expect(await cache.get()).toBe("old");
    expect(await cache.get()).toBe("old");
    expect(load).toHaveBeenCalledTimes(2);
    second.resolve("new");
    await second.promise;
    await Promise.resolve();
    expect(await cache.get()).toBe("new");
  });

  it("keeps the stale value when a background refresh fails", async () => {
    let now = 0;
    const onBackgroundError = vi.fn();
    const load = vi.fn().mockResolvedValueOnce("old").mockRejectedValueOnce(new Error("x"));
    const cache = new CachedAsyncValue<string>(load, {
      ttlMs: 10,
      staleWhileRevalidate: true,
      now: () => now,
      onBackgroundError,
    });
    await cache.get();
    now = 20;
    expect(await cache.get()).toBe("old");
    await vi.waitFor(() => expect(onBackgroundError).toHaveBeenCalled());
    load.mockResolvedValueOnce("new");
    expect(await cache.get()).toBe("old");
    await vi.waitFor(async () => expect(await cache.get()).toBe("new"));
  });
});
