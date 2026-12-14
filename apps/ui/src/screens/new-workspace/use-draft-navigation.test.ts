// @vitest-environment jsdom

import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const focus = vi.hoisted(() => ({ value: true }));
vi.mock("@react-navigation/native", () => ({ useIsFocused: () => focus.value }));

import { buildNewWorkspaceDraftKey } from "@/stores/draft-keys";
import { useDraftStore } from "@/stores/draft-store";
import { useNewWorkspaceNavigationStore } from "@/stores/new-workspace-navigation-store";
import { useNewWorkspaceDraftNavigation } from "./use-draft-navigation";

describe("useNewWorkspaceDraftNavigation isStillActive", () => {
  beforeEach(() => {
    focus.value = true;
  });

  it("is active while the draft screen is focused", () => {
    const { result } = renderHook(() => useNewWorkspaceDraftNavigation("draft-1"));
    expect(result.current.isStillActive()).toBe(true);
  });

  it("goes inactive when the user moves to another screen", () => {
    const { result, rerender } = renderHook(() => useNewWorkspaceDraftNavigation("draft-1"));
    const isStillActive = result.current.isStillActive;
    focus.value = false;
    rerender();
    expect(isStillActive()).toBe(false);
  });

  it("goes inactive once the draft screen unmounts", () => {
    const { result, unmount } = renderHook(() => useNewWorkspaceDraftNavigation("draft-1"));
    const isStillActive = result.current.isStillActive;
    unmount();
    expect(isStillActive()).toBe(false);
  });
});

describe("useNewWorkspaceDraftNavigation leaving a draft", () => {
  const key = buildNewWorkspaceDraftKey("draft-leave");

  beforeEach(() => {
    focus.value = true;
    useNewWorkspaceNavigationStore.setState({ drafts: {}, submissions: {} });
    useDraftStore.setState({ drafts: {} });
  });

  function rememberDraft(terminalPromptText = "") {
    const { result, rerender, unmount } = renderHook(() =>
      useNewWorkspaceDraftNavigation("draft-leave"),
    );
    act(() =>
      result.current.remember({
        route: {},
        pickerSelection: { selectedItem: null, allowAutoPrSelection: false },
        launchTarget: null,
        terminalPromptText,
      }),
    );
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeDefined();
    return { result, rerender, unmount };
  }

  function leave(rerender: () => void) {
    focus.value = false;
    rerender();
  }

  it("dismisses an empty draft when the user moves to another tab", () => {
    const { rerender } = rememberDraft();
    leave(rerender);
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeUndefined();
  });

  it("dismisses an empty draft when its screen unmounts", () => {
    const { unmount } = rememberDraft();
    unmount();
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeUndefined();
  });

  it("keeps a draft with prompt text", () => {
    const { rerender } = rememberDraft();
    useDraftStore.getState().saveDraftInput({
      draftKey: key,
      draft: { text: "fix the build", attachments: [] },
    });
    leave(rerender);
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeDefined();
  });

  it("keeps a draft with a terminal command", () => {
    const { rerender } = rememberDraft("npm test");
    leave(rerender);
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeDefined();
  });

  it("keeps a draft that is being submitted", () => {
    const { result, rerender } = rememberDraft();
    act(() => {
      result.current.begin("chat");
    });
    leave(rerender);
    expect(useNewWorkspaceNavigationStore.getState().drafts[key]).toBeDefined();
  });
});
