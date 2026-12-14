import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  KeyboardActionDispatcherProvider,
  useKeyboardActionDispatcher,
} from "@/keyboard/keyboard-action-dispatcher-context";
import { createPaneFocusContextValue, PaneFocusProvider } from "@/panels/pane-context";
import { MarkdownPreviewFind } from "./find.web";

const MATCH = "frogg-transcript-find";
const CURRENT = "frogg-transcript-find-current";
const SEARCH_WAIT_MS = 300;

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const FOCUSED = createPaneFocusContextValue({ isWorkspaceFocused: true, isPaneFocused: true });
const UNFOCUSED = createPaneFocusContextValue({ isWorkspaceFocused: true, isPaneFocused: false });
const SCROLLER_STYLE = { height: "200px", overflowY: "auto" } as const;

let dispatchFind: () => boolean = () => false;

function CaptureDispatcher() {
  const dispatcher = useKeyboardActionDispatcher();
  dispatchFind = () => dispatcher.dispatch({ id: "agent.find", scope: "global" });
  return null;
}

function Harness({ focused, html }: { focused: boolean; html: string }) {
  return (
    <KeyboardActionDispatcherProvider>
      <CaptureDispatcher />
      <PaneFocusProvider value={focused ? FOCUSED : UNFOCUSED}>
        <MarkdownPreviewFind>
          <div
            data-testid="scroller"
            style={SCROLLER_STYLE}
            // oxlint-disable-next-line react-perf/jsx-no-new-object-as-prop -- test fixture
            dangerouslySetInnerHTML={{ __html: html }}
          />
        </MarkdownPreviewFind>
      </PaneFocusProvider>
    </KeyboardActionDispatcherProvider>
  );
}

function marked(name: string): string[] {
  const highlight = CSS.highlights.get(name);
  return highlight ? [...highlight].map((range) => range.toString()) : [];
}

function wait(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

const FILLER = "<p>filler</p>".repeat(40);

// The browser test runner cannot load the real MarkdownRenderer (its Expo imports fail
// dependency optimisation), so this mirrors what it renders on web, read from the
// running preview: text in block divs, bold and code as inline spans, and a link as a
// block span inside an inline-flex Pressable.
const RENDERED_MARKDOWN = `
  <div style="display:block"><span>Intro</span></div>
  <div style="display:block"><span>duction see </span><div style="display:inline-flex"><span style="display:block"><span>the docs</span></span></div><span> and </span><span><span>bold</span></span><span> </span><span>code</span><span> end</span></div>
  <div style="display:flex"><div style="display:block"><span>one</span></div></div>
  <div style="display:flex"><div style="display:block"><span>two</span></div></div>
`;

describe("MarkdownPreviewFind", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    document.body.replaceChildren();
  });

  function renderHarness(focused: boolean, html: string): void {
    act(() => root.render(<Harness focused={focused} html={html} />));
  }

  function bar(): HTMLElement | null {
    return container.querySelector('[data-testid="transcript-find-bar"]');
  }

  async function search(query: string): Promise<void> {
    const input = container.querySelector(
      '[data-testid="transcript-find-input"]',
    ) as HTMLInputElement;
    act(() => {
      const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setValue?.call(input, query);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(() => wait(SEARCH_WAIT_MS));
  }

  it("opens on the shortcut only while its pane is focused", () => {
    renderHarness(false, "<p>alpha</p>");
    let handled = true;
    act(() => {
      handled = dispatchFind();
    });
    expect(handled).toBe(false);
    expect(bar()).toBeNull();

    renderHarness(true, "<p>alpha</p>");
    act(() => {
      dispatchFind();
    });
    expect(bar()).not.toBeNull();
  });

  it("joins inline content (links, bold, code) but not blocks, as the renderer lays them out", async () => {
    renderHarness(true, RENDERED_MARKDOWN);
    act(() => {
      dispatchFind();
    });
    await search("introduction");
    expect(marked(CURRENT)).toEqual([]);

    await search("see the docs and bold code");
    expect(marked(CURRENT)).toEqual(["see the docs and bold code"]);

    await search("onetwo");
    expect(marked(CURRENT)).toEqual([]);
  });

  it("clears its marks when closed and when unmounted", async () => {
    renderHarness(true, "<p>alpha alpha</p>");
    act(() => {
      dispatchFind();
    });
    await search("alpha");
    expect(marked(MATCH).length + marked(CURRENT).length).toBe(2);

    act(() => {
      (container.querySelector('[data-testid="transcript-find-close"]') as HTMLElement).click();
    });
    await act(() => wait(SEARCH_WAIT_MS));
    expect(marked(MATCH)).toEqual([]);
    expect(marked(CURRENT)).toEqual([]);

    act(() => {
      dispatchFind();
    });
    await act(() => wait(SEARCH_WAIT_MS));
    expect(marked(CURRENT)).toEqual(["alpha"]);
    act(() => root.unmount());
    expect(marked(MATCH)).toEqual([]);
    expect(marked(CURRENT)).toEqual([]);
    root = createRoot(container);
  });

  it("scrolls the match into view on search, then refreshes on new content without scrolling", async () => {
    renderHarness(true, `${FILLER}<p>needle</p>${FILLER}`);
    const scroller = container.querySelector('[data-testid="scroller"]') as HTMLElement;
    act(() => {
      dispatchFind();
    });
    await search("needle");
    expect(scroller.scrollTop).toBeGreaterThan(0);

    act(() => {
      scroller.scrollTop = 0;
    });
    renderHarness(true, `${FILLER}<p>needle</p><p>needle</p>${FILLER}`);
    await act(() => wait(SEARCH_WAIT_MS));

    expect(marked(MATCH).length + marked(CURRENT).length).toBe(2);
    expect(scroller.scrollTop).toBe(0);
  });

  function step(testId: "transcript-find-next" | "transcript-find-previous"): void {
    act(() => {
      (container.querySelector(`[data-testid="${testId}"]`) as HTMLElement).click();
    });
  }

  it("scrolls on next and previous, but not to a match already fully in view", async () => {
    renderHarness(true, `<p>needle top</p>${FILLER}<p>needle bottom</p>`);
    const scroller = container.querySelector('[data-testid="scroller"]') as HTMLElement;
    act(() => {
      dispatchFind();
    });
    await search("needle");
    expect(scroller.scrollTop).toBe(0);

    step("transcript-find-next");
    await act(() => wait(50));
    expect(scroller.scrollTop).toBeGreaterThan(0);
    expect(marked(CURRENT)).toEqual(["needle"]);

    step("transcript-find-previous");
    await act(() => wait(50));
    expect(scroller.scrollTop).toBeLessThan(50);
  });

  it("stays on the same occurrence when a match appears above it", async () => {
    const before = `<p id="a">x</p><p id="b">needle one</p><p id="c">needle two</p>`;
    renderHarness(true, before);
    act(() => {
      dispatchFind();
    });
    await search("needle");
    step("transcript-find-next");
    const current = CSS.highlights.get(CURRENT);
    const second = current ? [...current][0] : undefined;
    expect(second?.startContainer.parentElement?.id).toBe("c");

    act(() => {
      (container.querySelector("#a") as HTMLElement).textContent = "needle new";
    });
    await act(() => wait(50));
    const after = CSS.highlights.get(CURRENT);
    expect(after ? [...after][0]?.startContainer.parentElement?.id : undefined).toBe("c");
  });

  it("scrolls a match in a wide code block into view horizontally", async () => {
    renderHarness(
      true,
      `<pre data-testid="wide" style="overflow-x:auto;width:200px;white-space:pre">${"x ".repeat(200)}needle</pre>`,
    );
    const wide = container.querySelector('[data-testid="wide"]') as HTMLElement;
    act(() => {
      dispatchFind();
    });
    await search("needle");
    expect(wide.scrollLeft).toBeGreaterThan(0);
  });
});
