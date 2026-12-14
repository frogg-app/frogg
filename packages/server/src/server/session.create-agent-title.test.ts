import { describe, expect, test } from "vitest";

import { resolveCreateAgentTitles, stripTitleQuoteMarkers } from "./agent/create-agent-title.js";

describe("resolveCreateAgentTitles", () => {
  test("derives a provisional title from prompt when explicit title is absent", () => {
    const resolved = resolveCreateAgentTitles({
      configTitle: undefined,
      initialPrompt: "Implement auth retries with backoff\n\ninclude tests",
    });

    expect(resolved.explicitTitle).toBeNull();
    expect(resolved.provisionalTitle).toBe("Implement auth retries with backoff");
  });

  test("preserves explicit title and does not treat it as provisional", () => {
    const resolved = resolveCreateAgentTitles({
      configTitle: "  Keep This Title  ",
      initialPrompt: "Ignored prompt title",
    });

    expect(resolved.explicitTitle).toBe("Keep This Title");
    expect(resolved.provisionalTitle).toBe("Keep This Title");
  });

  test("returns null values when prompt and title are empty", () => {
    const resolved = resolveCreateAgentTitles({
      configTitle: "   ",
      initialPrompt: "   ",
    });

    expect(resolved.explicitTitle).toBeNull();
    expect(resolved.provisionalTitle).toBeNull();
  });
});

describe("quote markdown in titles", () => {
  test("prefers the user's own text over a quote they reply to", () => {
    const resolved = resolveCreateAgentTitles({
      initialPrompt: "> I'll take a look at the scroll anchor behaviour\n\nWhy does it jump?",
    });
    expect(resolved.provisionalTitle).toBe("Why does it jump?");
  });

  test("falls back to the quote without its markers", () => {
    expect(resolveCreateAgentTitles({ initialPrompt: ">testing\n>  more" }).provisionalTitle).toBe(
      "\u201ctesting\u201d",
    );
    expect(resolveCreateAgentTitles({ initialPrompt: "> > nested quote" }).provisionalTitle).toBe(
      "\u201cnested quote\u201d",
    );
  });

  test("strips leading quote markers from any title", () => {
    expect(stripTitleQuoteMarkers("> nchor behavior")).toBe("\u201cnchor behavior\u201d");
    expect(stripTitleQuoteMarkers(">> x")).toBe("\u201cx\u201d");
    expect(stripTitleQuoteMarkers(">")).toBe("");
    expect(resolveCreateAgentTitles({ configTitle: "> from client" }).explicitTitle).toBe(
      "\u201cfrom client\u201d",
    );
    expect(stripTitleQuoteMarkers("A > B")).toBe("A > B");
  });
});
