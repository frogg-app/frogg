import assert from "node:assert/strict";
import { test } from "node:test";
import { splitValues } from "../src/own-settings.ts";
import { panelItems, type Computer } from "../src/view.ts";

const pc = (over: Partial<Computer>): Computer => ({
  code: "a",
  name: "DESK",
  os: "windows",
  version: "0.8.12",
  state: "approved",
  connected: true,
  slots: 2,
  jobs: 0,
  why: "",
  settings: { name: "", paused: false, browsers: true, builds: true, ci: true },
  ...over,
});
const values = { idleCpuPercent: 95, acceptCi: 1, idleBrowsers: 5, sandboxMemoryMb: 12288 };
const dialog = (over: Partial<Computer>) => panelItems([pc(over)])[0].dialog!;

test("a worker's own settings are in the form once it tells them", () => {
  const own = (d: ReturnType<typeof dialog>) => d.fields.filter((f) => f.key.startsWith("pc."));
  assert.deepEqual(own(dialog({})), []);
  assert.match(dialog({}).markdown, /newer than 0\.8\.11/);
  assert.deepEqual(own(dialog({ connected: false, own: { known: true, values } })), []);

  const shown = dialog({ own: { known: true, values } });
  assert.doesNotMatch(shown.markdown, /Limits and job types/);
  assert.deepEqual(
    own(shown).map((f) => [f.key, f.type]),
    [
      ["pc.idleCpuPercent", "number"],
      ["pc.acceptCi", "boolean"],
      ["pc.idleBrowsers", "select"],
      ["pc.sandboxMemoryMb", "select"],
    ],
  );
  const options = own(shown).map((f) => ("options" in f ? f.options : []));
  assert.ok(
    options[2]!.some((o) => o.value === "5"),
    "a value that is no choice is added",
  );
  assert.ok(options[3]!.some((o) => o.label === "12 GB"));
  const now = shown.values as Record<string, unknown>;
  assert.deepEqual(
    [now["pc.idleCpuPercent"], now["pc.acceptCi"], now["pc.idleBrowsers"]],
    [95, true, "5"],
  );
});

test("only what changed is asked of the PC, and nothing that isn't one of its settings", () => {
  const c = pc({ own: { known: true, values } });
  const sent = {
    ...(dialog(c).values as object),
    name: "Den",
    "pc.idleCpuPercent": 90,
    "pc.acceptCi": false,
  };
  const { host, pc: changed } = splitValues(c, sent);
  assert.deepEqual(changed, { idleCpuPercent: 90, acceptCi: 0 });
  assert.equal(host.name, "Den");
  assert.ok(!Object.keys(host).some((k) => k.startsWith("pc.")));
  for (const bad of [
    { "pc.noSandbox": true },
    { "pc.idleCpuPercent": "" },
    { "pc.idleCpuPercent": -1 },
  ])
    assert.throws(() => splitValues(c, bad));
});
