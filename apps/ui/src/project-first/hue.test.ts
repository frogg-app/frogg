import { describe, expect, it } from "vitest";
import { projectHue, projectInitial } from "./hue";

describe("projectHue", () => {
  // The same cases Frogg Next's client pins, so both clients colour a project alike.
  const cases: Array<[string, string, string]> = [
    ["frogg", "#7cdec6", "#2e9e82"],
    ["website", "#c67cde", "#822e9e"],
    ["a-very-long-project-name-that-overflows", "#dec67c", "#9e822e"],
    ["Ünïcødé 🐸", "#dede7c", "#9e9e2e"],
    ["", "#de7c7c", "#9e2e2e"],
  ];
  it.each(cases)("%s", (name, dark, light) => {
    expect(projectHue(name, "dark")).toBe(dark);
    expect(projectHue(name, "light")).toBe(light);
  });
});

describe("projectInitial", () => {
  it("upper-cases the first character and falls back for blank names", () => {
    expect(projectInitial("frogg")).toBe("F");
    expect(projectInitial("  ")).toBe("?");
    expect(projectInitial("🐸 pond")).toBe("🐸");
  });
});
