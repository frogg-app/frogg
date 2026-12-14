/**
 * @vitest-environment jsdom
 */
import { act, render, renderHook } from "@testing-library/react";
import { ComposerKeyboardScopeProvider, useComposerKeyboardScope } from "@/composer/keyboard-scope";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { selectActiveHighlight, useSessionLinkHighlightStore } from "./highlight-store";
import { useComposerSessionLinkHighlight } from "./use-composer-session-link-highlight";

vi.mock("./use-session-link-index", () => ({ useSessionLinkIndex: () => ({}) }));
vi.mock("./index", () => ({
  hasSessionLinkCandidate: (text: string) => text.length > 0,
  findComposerSessionLink: (text: string) =>
    text ? { serverId: "srv", workspaceId: `w_${text}`, nodeKey: `node:${text}` } : null,
}));

function activeNodeKey(): string | null | undefined {
  return selectActiveHighlight(useSessionLinkHighlightStore.getState())?.nodeKey;
}

function renderComposer(text: string, isActive: boolean) {
  return renderHook(
    (props: { text: string; isActive: boolean }) =>
      useComposerSessionLinkHighlight(props.text, props.isActive),
    { initialProps: { text, isActive } },
  );
}

describe("useComposerSessionLinkHighlight", () => {
  beforeEach(() => {
    useSessionLinkHighlightStore.setState({ hover: null, composer: null, composerOwner: null });
  });

  it("clears when the user switches away and restores on switching back", () => {
    const composer = renderComposer("a", true);
    expect(activeNodeKey()).toBe("node:a");

    composer.rerender({ text: "a", isActive: false });
    expect(activeNodeKey()).toBeUndefined();

    composer.rerender({ text: "a", isActive: true });
    expect(activeNodeKey()).toBe("node:a");
  });

  it("follows the focused composer when two drafts name different IDs", () => {
    const first = renderComposer("a", true);
    const second = renderComposer("b", false);
    expect(activeNodeKey()).toBe("node:a");

    act(() => {
      first.rerender({ text: "a", isActive: false });
      second.rerender({ text: "b", isActive: true });
    });
    expect(activeNodeKey()).toBe("node:b");

    // An out-of-focus draft changing does not take the highlight.
    first.rerender({ text: "c", isActive: false });
    expect(activeNodeKey()).toBe("node:b");

    act(() => {
      second.rerender({ text: "b", isActive: false });
      first.rerender({ text: "c", isActive: true });
    });
    expect(activeNodeKey()).toBe("node:c");
  });

  it("keeps the focused composer's highlight when another composer unmounts", () => {
    const background = renderComposer("a", false);
    renderComposer("b", true);
    expect(activeNodeKey()).toBe("node:b");

    background.unmount();
    expect(activeNodeKey()).toBe("node:b");
  });

  it("clears when the focused composer unmounts", () => {
    const composer = renderComposer("a", true);
    composer.unmount();
    expect(activeNodeKey()).toBeUndefined();
  });

  it("lets a hovered transcript link win", () => {
    renderComposer("a", true);
    act(() => {
      useSessionLinkHighlightStore
        .getState()
        .setHover({ serverId: "srv", workspaceId: "w_h", nodeKey: "node:hover" });
    });
    expect(activeNodeKey()).toBe("node:hover");
  });

  it("takes the active state from the composer keyboard scope, as MessageInput does", () => {
    // Same two calls as MessageInput in composer/input/input.tsx.
    function Input({ text }: { text: string }) {
      const { isActiveComposer } = useComposerKeyboardScope();
      useComposerSessionLinkHighlight(text, isActiveComposer);
      return null;
    }
    const view = render(
      <ComposerKeyboardScopeProvider isActiveComposer={true}>
        <Input text="a" />
      </ComposerKeyboardScopeProvider>,
    );
    expect(activeNodeKey()).toBe("node:a");

    view.rerender(
      <ComposerKeyboardScopeProvider isActiveComposer={false}>
        <Input text="a" />
      </ComposerKeyboardScopeProvider>,
    );
    expect(activeNodeKey()).toBeUndefined();
  });
});
