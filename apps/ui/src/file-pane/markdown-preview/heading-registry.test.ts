/** @vitest-environment jsdom */
import { describe, expect, it } from "vitest";
import { compareDocumentOrder, HeadingRegistry } from "./heading-registry";

describe("HeadingRegistry", () => {
  it("numbers repeated headings in registration order", () => {
    const registry = new HeadingRegistry<string>();
    registry.register("setup", "first");
    registry.register("setup", "second");
    registry.register("notes", "notes");
    expect(registry.find("Setup")).toBe("first");
    expect(registry.find("setup-1")).toBe("second");
    expect(registry.find("setup-2")).toBeNull();
    expect(registry.find("notes")).toBe("notes");
  });

  it("forgets an unmounted heading and renumbers the rest", () => {
    const registry = new HeadingRegistry<string>();
    const unregisterFirst = registry.register("setup", "first");
    registry.register("setup", "second");
    unregisterFirst();
    expect(registry.find("setup")).toBe("second");
    expect(registry.find("setup-1")).toBeNull();
  });

  it("counts by document position when one is given", () => {
    const container = document.createElement("div");
    container.innerHTML = "<h2>a</h2><h2>b</h2>";
    const [first, second] = Array.from(container.children);
    const registry = new HeadingRegistry<Element>(compareDocumentOrder);
    // An edit can mount the later heading first.
    registry.register("setup", second!);
    registry.register("setup", first!);
    expect(registry.find("setup")).toBe(first);
    expect(registry.find("setup-1")).toBe(second);
  });
});
