import { describe, expect, it } from "vitest";
import {
  computeWorkspaceTabLayout,
  computeWorkspaceTabRevealOffset,
  decideWorkspaceTabReveal,
  retainWorkspaceTabMeasuredWidth,
} from "@/screens/workspace/workspace-tab-layout";

const metrics = {
  rowHorizontalInset: 0,
  actionsReservedWidth: 120,
  rowPaddingHorizontal: 8,
  tabGap: 4,
  minTabWidth: 96,
  maxTabWidth: 160,
  tabIconWidth: 14,
  tabContentGap: 4,
  tabHorizontalPadding: 8,
  closeButtonWidth: 0,
};

describe("computeWorkspaceTabLayout", () => {
  it("keeps each tab at its natural content width when space is available", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 1200,
      tabLabelWidths: [56, 70, 49],
      metrics,
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items).toHaveLength(3);
    expect(result.items.every((item) => item.showLabel)).toBe(true);
    expect(result.items.map((item) => item.width)).toEqual([96, 104, 96]);
  });

  it("sizes a single tab between the minimum and maximum from its content", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 1200,
      tabLabelWidths: [105],
      metrics,
    });

    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items.map((item) => item.width)).toEqual([139]);
  });

  it("shrinks natural widths proportionally without crossing the clickable minimum", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 460,
      tabLabelWidths: [168, 84, 56],
      metrics,
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items.map((item) => item.width)).toEqual([117, 103, 96]);
    expect(result.items.every((item) => item.showLabel)).toBe(true);
  });

  it("caps long tabs at the maximum width", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 1004,
      tabLabelWidths: [280, 280, 280, 280],
      metrics: {
        ...metrics,
        actionsReservedWidth: 44,
        rowPaddingHorizontal: 0,
        tabGap: 0,
      },
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items.map((item) => item.width)).toEqual([160, 160, 160, 160]);
  });

  it("keeps every tab at the clickable minimum at the exact fit boundary", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 532,
      tabLabelWidths: [98, 98, 98, 98],
      metrics,
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items.map((item) => item.width)).toEqual([96, 96, 96, 96]);
    expect(result.items.every((item) => item.showLabel)).toBe(true);
  });

  it("uses horizontal scroll rather than shrinking below the clickable minimum", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 531,
      tabLabelWidths: [98, 98, 98, 98],
      metrics,
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(true);
    expect(result.items.map((item) => item.width)).toEqual([96, 96, 96, 96]);
    expect(result.items.every((item) => item.showLabel)).toBe(true);
  });

  it("returns empty layout details when there are no tabs", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 1200,
      tabLabelWidths: [],
      metrics,
    });

    expect(result.closeButtonPolicy).toBe("all");
    expect(result.requiresHorizontalScrollFallback).toBe(false);
    expect(result.items).toEqual([]);
  });

  it("uses rendered label width rather than character count", () => {
    const result = computeWorkspaceTabLayout({
      viewportWidth: 1200,
      tabLabelWidths: [68, 104],
      metrics,
    });

    expect(result.items.map((item) => item.width)).toEqual([102, 138]);
  });
});

describe("retainWorkspaceTabMeasuredWidth", () => {
  it("retains the last usable width while a retained panel is hidden", () => {
    expect(retainWorkspaceTabMeasuredWidth(720, 0)).toBe(720);
  });

  it("accepts the next usable layout width", () => {
    expect(retainWorkspaceTabMeasuredWidth(720, 640)).toBe(640);
  });
});

describe("computeWorkspaceTabRevealOffset", () => {
  // Five 96px chips with the row's 4px gap (2px slot margin each side) and 4px padding: chip i spans
  // 6 + 100i .. 102 + 100i and the content is 508px wide. Edge fades are 24px.
  const reveal = { itemWidths: [96, 96, 96, 96, 96], edgeMargin: 24 };

  it("leaves the strip alone when the tab is clear of both edge fades", () => {
    expect(
      computeWorkspaceTabRevealOffset({ ...reveal, index: 1, scrollOffset: 0, viewportWidth: 300 }),
    ).toBeNull();
  });

  it("scrolls a tab past the right edge clear of the right fade", () => {
    // Chip 2 ends at 302; 302 + 24 - 300.
    expect(
      computeWorkspaceTabRevealOffset({ ...reveal, index: 2, scrollOffset: 0, viewportWidth: 300 }),
    ).toBe(26);
  });

  it("scrolls a tab past the left edge clear of the left fade", () => {
    // Chip 2 starts at 206; 206 - 24.
    expect(
      computeWorkspaceTabRevealOffset({
        ...reveal,
        index: 2,
        scrollOffset: 208,
        viewportWidth: 300,
      }),
    ).toBe(182);
  });

  it("scrolls the last tab to the very end so the right fade turns off", () => {
    // Content 508 - viewport 300, not 502 + 24 - 300 = 226.
    expect(
      computeWorkspaceTabRevealOffset({ ...reveal, index: 4, scrollOffset: 0, viewportWidth: 300 }),
    ).toBe(208);
  });

  it("scrolls the first tab to the very start so the left fade turns off", () => {
    expect(
      computeWorkspaceTabRevealOffset({
        ...reveal,
        index: 0,
        scrollOffset: 208,
        viewportWidth: 300,
      }),
    ).toBe(0);
  });

  it("treats a tab under the edge fade as out of view", () => {
    // Chip 2 ends at 302, inside the right fade of a 320px viewport (296..320).
    expect(
      computeWorkspaceTabRevealOffset({ ...reveal, index: 2, scrollOffset: 0, viewportWidth: 320 }),
    ).toBe(6);
  });

  it("reveals again after the viewport narrows", () => {
    // The last tab was at the end of a 340px viewport; the strip then lost 40px.
    expect(
      computeWorkspaceTabRevealOffset({
        ...reveal,
        index: 4,
        scrollOffset: 168,
        viewportWidth: 340,
      }),
    ).toBeNull();
    expect(
      computeWorkspaceTabRevealOffset({
        ...reveal,
        index: 4,
        scrollOffset: 168,
        viewportWidth: 300,
      }),
    ).toBe(208);
  });

  it("does nothing for an unknown tab or an unmeasured viewport", () => {
    expect(
      computeWorkspaceTabRevealOffset({
        ...reveal,
        index: -1,
        scrollOffset: 0,
        viewportWidth: 300,
      }),
    ).toBeNull();
    expect(
      computeWorkspaceTabRevealOffset({ ...reveal, index: 4, scrollOffset: 0, viewportWidth: 0 }),
    ).toBeNull();
  });
});

describe("decideWorkspaceTabReveal", () => {
  const state = { activeTabKey: "a", overflowing: true, tabCount: 5, viewportWidth: 300 };
  const none = { reveal: false, animated: false };

  it("jumps on the first reveal and animates later selections", () => {
    expect(decideWorkspaceTabReveal(null, state, false)).toEqual({ reveal: true, animated: false });
    expect(decideWorkspaceTabReveal(state, { ...state, activeTabKey: "b" }, true)).toEqual({
      reveal: true,
      animated: true,
    });
  });

  it("reveals a newly opened tab and the strip starting to overflow", () => {
    expect(
      decideWorkspaceTabReveal(state, { ...state, activeTabKey: "f", tabCount: 6 }, true),
    ).toEqual({ reveal: true, animated: true });
    expect(decideWorkspaceTabReveal({ ...state, overflowing: false }, state, true)).toEqual({
      reveal: true,
      animated: true,
    });
  });

  it("corrects without animation when the strip narrows", () => {
    // On mount the first reveal can use the width from before the new-tab button left the strip.
    const mounted = { ...state, viewportWidth: 321 };
    expect(decideWorkspaceTabReveal(null, mounted, false)).toEqual({
      reveal: true,
      animated: false,
    });
    expect(decideWorkspaceTabReveal(mounted, state, true)).toEqual({
      reveal: true,
      animated: false,
    });
  });

  it("leaves a scrolled strip alone when it widens or nothing relevant changes", () => {
    expect(decideWorkspaceTabReveal(state, { ...state, viewportWidth: 400 }, true)).toEqual(none);
    expect(decideWorkspaceTabReveal(state, { ...state }, true)).toEqual(none);
  });

  it("does nothing when the strip fits or no tab is active", () => {
    expect(decideWorkspaceTabReveal(null, { ...state, overflowing: false }, false)).toEqual(none);
    expect(decideWorkspaceTabReveal(null, { ...state, activeTabKey: null }, false)).toEqual(none);
    expect(decideWorkspaceTabReveal(null, { ...state, viewportWidth: 0 }, false)).toEqual(none);
  });
});
