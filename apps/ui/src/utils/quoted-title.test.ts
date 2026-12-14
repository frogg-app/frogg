import { describe, expect, it } from "vitest";
import { displayQuotedTitle } from "./quoted-title";

describe("displayQuotedTitle", () => {
  it("shows quote-marker titles in typographic quotes", () => {
    expect(displayQuotedTitle("> nchor behavior you described")).toBe(
      "“nchor behavior you described”",
    );
    expect(displayQuotedTitle(">>x")).toBe("“x”");
  });

  it("leaves other titles alone", () => {
    expect(displayQuotedTitle("Fix the build")).toBe("Fix the build");
    expect(displayQuotedTitle("A > B")).toBe("A > B");
    expect(displayQuotedTitle(null)).toBeNull();
  });
});
