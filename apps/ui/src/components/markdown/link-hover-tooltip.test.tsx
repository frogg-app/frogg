/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Text } from "react-native";
import { LinkHoverTooltip } from "./link-hover-tooltip";

vi.hoisted(() => {
  Object.defineProperty(Element.prototype, "animate", {
    configurable: true,
    value: () => ({ startTime: 0, cancel() {} }),
  });
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: () => ({
      addEventListener: () => {},
      addListener: () => {},
      dispatchEvent: () => false,
      matches: false,
      media: "",
      onchange: null,
      removeEventListener: () => {},
      removeListener: () => {},
    }),
  });
});

afterEach(async () => {
  cleanup();
  vi.useRealTimers();
  // The tooltip portal outlives cleanup(); remove it while the DOM globals still exist, so
  // reanimated's exit-animation observer does not run during environment teardown.
  document.body.replaceChildren();
  await new Promise((resolve) => setTimeout(resolve, 0));
});

function hover(element: HTMLElement) {
  fireEvent.pointerOver(element, { pointerType: "mouse" });
  fireEvent.pointerEnter(element, { pointerType: "mouse" });
  fireEvent.mouseOver(element);
  fireEvent.mouseEnter(element);
}

describe("LinkHoverTooltip", () => {
  it("shows the link destination after the hover delay", () => {
    vi.useFakeTimers();
    render(
      <LinkHoverTooltip destination="https://example.com/docs">
        <Text>docs</Text>
      </LinkHoverTooltip>,
    );
    expect(screen.queryByText("https://example.com/docs")).toBeNull();

    hover(screen.getByText("docs"));
    act(() => {
      vi.advanceTimersByTime(500);
    });

    expect(screen.getByText("https://example.com/docs")).toBeTruthy();
  });

  it("shows nothing for a link without a destination", () => {
    vi.useFakeTimers();
    const { container } = render(
      <LinkHoverTooltip destination={null}>
        <Text>plain</Text>
      </LinkHoverTooltip>,
    );

    hover(screen.getByText("plain"));
    act(() => {
      vi.advanceTimersByTime(500);
    });

    expect(container.ownerDocument.body.textContent).toBe("plain");
  });
});
