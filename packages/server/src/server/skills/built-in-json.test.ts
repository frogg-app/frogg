// The Rust daemon renders the same built-in skills from apps/daemon-rs/src/skills/built-in.json.
// Regenerate it with `FROGG_WRITE_SKILLS_JSON=1 npx vitest run src/server/skills/built-in-json.test.ts`.
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { BUILT_IN_SKILLS } from "./built-in.js";

const JSON_PATH = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/daemon-rs/src/skills/built-in.json",
);

test("the Rust daemon's built-in skills match built-in.ts", () => {
  const expected = `${JSON.stringify(BUILT_IN_SKILLS, null, 2)}\n`;
  if (process.env.FROGG_WRITE_SKILLS_JSON === "1") writeFileSync(JSON_PATH, expected);
  expect(readFileSync(JSON_PATH, "utf8")).toBe(expected);
});
