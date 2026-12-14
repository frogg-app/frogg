/** @vitest-environment jsdom */
import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { Text, type View } from "react-native";
import { MarkdownHeading } from "./heading";
import { compareDocumentOrder, HeadingRegistry } from "./heading-registry";

afterEach(() => {
  cleanup();
});

function headingElement(text: string): Element {
  // The View that MarkdownHeading renders around its text.
  const element = screen.getByText(text).parentElement;
  if (!element) throw new Error(`no heading view for ${text}`);
  return element;
}

function createRegistry() {
  return new HeadingRegistry<View>((left, right) =>
    compareDocumentOrder(left as unknown as Node, right as unknown as Node),
  );
}

function renderHeadings(
  registry: HeadingRegistry<View>,
  headings: { key: string; slug: string }[],
) {
  return (
    <>
      {headings.map(({ key, slug }) => (
        <MarkdownHeading key={key} slug={slug} headings={registry} style={undefined}>
          <Text>{`${key}:${slug}`}</Text>
        </MarkdownHeading>
      ))}
    </>
  );
}

describe("MarkdownHeading", () => {
  it("registers a real View and unregisters it when it remounts", () => {
    const registry = createRegistry();
    const view = render(renderHeadings(registry, [{ key: "a", slug: "setup" }]));
    expect(registry.find("setup")).toBe(headingElement("a:setup"));

    // An edit to the file re-keys the heading: the old view unmounts, a new one mounts.
    view.rerender(renderHeadings(registry, [{ key: "b", slug: "setup" }]));
    expect(registry.find("setup")).toBe(headingElement("b:setup"));
    expect(registry.find("setup-1")).toBeNull();
  });

  it("moves a renamed heading to its new slug", () => {
    const registry = createRegistry();
    const view = render(renderHeadings(registry, [{ key: "a", slug: "setup" }]));
    view.rerender(renderHeadings(registry, [{ key: "a", slug: "install" }]));
    expect(registry.find("setup")).toBeNull();
    expect(registry.find("install")).toBe(headingElement("a:install"));
  });

  it("numbers repeated headings by document position after a remount", () => {
    const registry = createRegistry();
    const view = render(
      renderHeadings(registry, [
        { key: "a", slug: "setup" },
        { key: "b", slug: "setup" },
      ]),
    );
    // Remounting only the first heading registers it after the second.
    view.rerender(
      renderHeadings(registry, [
        { key: "c", slug: "setup" },
        { key: "b", slug: "setup" },
      ]),
    );
    expect(registry.find("setup")).toBe(headingElement("c:setup"));
    expect(registry.find("setup-1")).toBe(headingElement("b:setup"));
  });

  it("ignores a null registration", () => {
    const registry = createRegistry();
    registry.register("setup", null)();
    expect(registry.find("setup")).toBeNull();
  });
});
