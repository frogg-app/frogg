// @vitest-environment jsdom
import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Href } from "expo-router";
import { usePushWhenReady } from "./use-push-when-ready";

const router = vi.hoisted(() => ({ push: vi.fn() }));
vi.mock("expo-router", () => ({ useRouter: () => router }));

const ROUTE = "/pair-offer" as Href;

describe("usePushWhenReady", () => {
  beforeEach(() => router.push.mockReset());

  it("pushes at once when ready", () => {
    const { result } = renderHook(() =>
      usePushWhenReady({ ready: true, route: ROUTE, hasPending: () => true }),
    );
    act(() => result.current());
    expect(router.push).toHaveBeenCalledWith(ROUTE);
  });

  it("holds a link that arrives during cold start until ready", () => {
    const { result, rerender } = renderHook(
      ({ ready }) => usePushWhenReady({ ready, route: ROUTE, hasPending: () => true }),
      { initialProps: { ready: false } },
    );
    act(() => result.current());
    expect(router.push).not.toHaveBeenCalled();
    rerender({ ready: true });
    expect(router.push).toHaveBeenCalledTimes(1);
    rerender({ ready: true });
    expect(router.push).toHaveBeenCalledTimes(1);
  });

  it("drops the held push when the link was consumed meanwhile", () => {
    let pending = true;
    const { result, rerender } = renderHook(
      ({ ready }) => usePushWhenReady({ ready, route: ROUTE, hasPending: () => pending }),
      { initialProps: { ready: false } },
    );
    act(() => result.current());
    pending = false;
    rerender({ ready: true });
    expect(router.push).not.toHaveBeenCalled();
  });
});
