import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (file: string) => readFileSync(new URL(`../${file}`, import.meta.url), "utf8");
const { contributes: c } = JSON.parse(read("frogg-plugin.json"));

// One bad id and the host refuses the whole plugin.
test("the host accepts every id, and each panel has a handler and a tab", () => {
  const all = [...c.panels, ...c.commands, ...c.agentTools, ...c.tabs];
  for (const { id } of all.filter((x) => typeof x === "object"))
    assert.match(id, /^[a-z0-9][a-z0-9_.-]{0,63}$/);
  const placed = c.tabs.flatMap((t: { panels?: string[] }) => t.panels ?? []);
  assert.deepEqual(placed.toSorted(), c.panels.map((p: { id: string }) => p.id).toSorted());
  const source = read("src/daemon.ts");
  for (const { id } of c.panels) assert.ok(source.includes(`"panel.${id}.render"`), id);
});
