import { expect, test } from "vitest";
import { summarizeSetupStderr } from "./worktree.js";

test("drops package manager warnings ahead of the failure", () => {
  const warnings = "npm warn deprecated glob@7.2.3: Old versions\n".repeat(200);
  expect(summarizeSetupStderr(`${warnings}npm error code 1\nnpm error command failed\n`)).toBe(
    "npm error code 1\nnpm error command failed",
  );
});

test("keeps warnings when there is nothing else, and only the end of long output", () => {
  expect(summarizeSetupStderr("npm warn odd\n")).toBe("npm warn odd");
  const long = Array.from({ length: 100 }, (_, i) => `line ${i}`).join("\n");
  const summary = summarizeSetupStderr(long).split("\n");
  expect(summary).toHaveLength(41);
  expect(summary.at(-1)).toBe("line 99");
});
