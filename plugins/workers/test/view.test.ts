import assert from "node:assert/strict";
import { test } from "node:test";
import {
  addGuide,
  browserHelp,
  buildHelp,
  ciForm,
  ciItems,
  downloadItems,
  notices,
  pairItems,
  panelItems,
  providerNotices,
  reach,
  sameButUsage,
  status,
  type Ci,
  type Computer,
} from "../src/view.ts";

const ci = (states: ("waiting" | "allowed" | "blocked")[], jobs: object[] = []): Ci => ({
  providers: states.map((state, i) => ({ id: `p${i}`, name: `CI ${i}`, state })),
  jobs: jobs as Ci["jobs"],
});

const pc = (over: Partial<Computer>): Computer => ({
  code: "aaaaa-bbbbb",
  name: "DESK",
  os: "windows",
  version: "0.1.0",
  state: "approved",
  connected: true,
  slots: 2,
  jobs: 0,
  why: "PC is in use",
  ...over,
});

test("a waiting computer comes first and can be approved or rejected", () => {
  const items = panelItems([pc({}), pc({ code: "ccccc-ddddd", name: "", state: "waiting" })]);
  assert.equal(items[0].id, "ccccc-ddddd");
  assert.equal(items[0].title, "Unnamed worker");
  assert.deepEqual(
    items[0].actions.map((a) => a.label),
    ["Approve", "Reject"],
  );
  assert.deepEqual(
    items[1].actions.map((a) => a.label),
    ["Remove"],
  );
});

test("status says what the computer is doing", () => {
  assert.equal(status(pc({})), "Ready");
  assert.equal(status(pc({ slots: 0 })), "Paused");
  assert.equal(status(pc({ connected: false, slots: 0 })), "Offline");
  assert.equal(status(pc({ jobs: 1 })), "1 browser");
});

test("shows CPU use against the limit while working, when it is known", () => {
  const line = (load: Computer["load"]) => panelItems([pc({ jobs: 1, load })])[0].subtitle;
  assert.match(line([60, 43, 50]), /CPU 43% of 50% allowed/);
  assert.doesNotMatch(line([60, 255, 50]), /CPU/);
  assert.doesNotMatch(line(null), /CPU/);
});

test("a bar for each part of the PC that is known", () => {
  const usage = { cpu: 82, gpu: 41, memory: [27_853, 32_768], disk: [1_000_000, 1_900_000] };
  const row = (over: object) => panelItems([pc({ jobs: 1, load: [82, 70, 95], ...over })])[0];
  const now = row({ usage });
  assert.deepEqual(
    now.meters?.map((m) => [m.label, m.percent, m.text, m.tone]),
    [
      ["CPU", 82, "82%", "info"],
      ["GPU", 41, "41%", "info"],
      ["RAM", 85, "27 GB of 32 GB", "warn"],
      ["Disk", 53, "977 GB of 1.8 TB", "info"],
    ],
  );
  assert.doesNotMatch(now.subtitle, /CPU/, "not said twice");
  const few = row({ usage: { cpu: 1, gpu: null, memory: null, disk: null } });
  assert.deepEqual(
    few.meters?.map((m) => m.label),
    ["CPU"],
  );
  assert.equal(row({ usage, connected: false }).meters, undefined);
  assert.equal(row({}).meters, undefined, "an older worker");
});

test("tells how busy a PC is from other changes", () => {
  const usage = { cpu: 1, gpu: null, memory: null, disk: null };
  assert.equal(sameButUsage([pc({})], [pc({ usage, load: [1, 2, 3] })]), true);
  assert.equal(sameButUsage([pc({})], [pc({ usage, jobs: 1 })]), false);
  assert.equal(sameButUsage([pc({ update: "a" })], [pc({ update: "b" })]), true);
});

test("asks only about waiting computers and never exceeds the host's limit", () => {
  assert.equal(notices([pc({}), pc({ state: "rejected" })]).size, 0);
  const many = Array.from({ length: 8 }, (_, i) => pc({ code: `c${i}`, state: "waiting" }));
  const all = notices(many);
  assert.equal(all.size, 5);
  assert.match(all.get("more")!.title, /^4 more/);
  assert.match(all.get("c0")!.detail!, /c0/);
});

test("the guide carries the link and the download row its address; the tool says when nothing is free", () => {
  const files = [{ file: "frogg-worker-windows-x64.zip", bytes: 267_338_023 }];
  const [row] = downloadItems("http://h:1", {
    downloads: files,
    version: "0.2.0",
    missing: [],
    problem: null,
  });
  assert.equal(row.url, "http://h:1/download/frogg-worker-windows-x64.zip");
  assert.equal(row.title, "Download for Windows");
  assert.match(row.subtitle, /0\.2\.0 · 267 MB/);
  const old = (v: string) => panelItems([pc({ version: v })], "0.2.0")[0].subtitle;
  assert.match(old("0.1.0"), /update to 0\.2\.0/);
  assert.doesNotMatch(old("0.2.0"), /update/);
  assert.doesNotMatch(old("0.10.0"), /update/);
  const md = addGuide("frogg-worker://h:1/k");
  assert.match(md, /\nfrogg-worker:\/\/h:1\/k\n/);
  assert.equal(browserHelp([pc({ slots: 1, jobs: 1 })], "ws://x", ["1"], "a").available, false);
  assert.equal(browserHelp([pc({})], "ws://x", ["1"], "a").available, true);
});

test("the download rows name each system and say when the worker can't be reached", () => {
  const none = { downloads: [], version: null, missing: [], problem: null };
  assert.match(downloadItems("", none)[0].title, /^Looking/);
  const [row] = downloadItems("", { ...none, problem: "github.com answered 404" });
  assert.match(`${row.title} ${row.subtitle}`, /can't be reached yet .*answered 404/);
  const files = ["linux-x64", "macos-arm64", "macos-x64"];
  const downloads = files.map((p) => ({ file: `Frogg-Worker-1.0.0-${p}.zip`, bytes: 1 }));
  assert.deepEqual(
    downloadItems("", { ...none, version: "1.0.0", downloads }).map((r) => r.title),
    ["Download for Linux", "Download for macOS (arm64)", "Download for macOS (x64)"],
  );
});

test("a pairing code comes with the address to type, and a button for the next one", () => {
  assert.equal(reach("https://w.example.com/", 6970, "").typed, "w.example.com");
  assert.equal(reach("", 6970, "10.0.0.2").typed, "10.0.0.2");
  assert.equal(reach("", 7000, "10.0.0.2").typed, "10.0.0.2:7000");
  assert.equal(reach("desk.example", 6970, "").typed, "desk.example:6970");
  assert.equal(pairItems("h", null)[0].actions?.[0].method, "workers.pair-code");
  const rows = pairItems("w.example.com", { text: "K7QF-2M9P", until: new Date() });
  assert.deepEqual(
    rows.map((r) => r.title),
    ["w.example.com", "K7QF-2M9P"],
  );
});

test("only an older worker that can be asked has an Update button", () => {
  const row = (over: Partial<Computer>) => panelItems([pc(over)], "0.8.8")[0];
  const labels = (over: Partial<Computer>) => row(over).actions.map((a) => a.label);
  const old = { version: "0.8.7", canUpdate: true };
  assert.deepEqual(labels(old), ["Update to 0.8.8", "Remove"]);
  const at = (update: string, over: Partial<Computer> = {}) => {
    const r = row({ ...old, update, ...over });
    return { ...r, labels: r.actions.map((a) => a.label), bar: r.meters?.[0] };
  };
  const going = at("Downloading 0.8.8 (291 of 582 MB)");
  assert.deepEqual([going.badge, going.labels], ["Updating", ["Remove"]]);
  assert.deepEqual(going.bar, {
    label: "Updating to 0.8.8",
    tone: "info",
    wide: true,
    percent: 50,
    text: "291 of 582 MB · 50%",
  });
  assert.equal(going.subtitle, row(old).subtitle, "the line of text stays as it was");
  // Up to 0.8.12 they don't say how far they are.
  const size = () => 582_646_676;
  const mute = { ...old, update: "Getting the update" };
  const [silent] = panelItems([pc(mute)], "0.8.8", undefined, undefined, size);
  assert.equal(silent.meters?.[0].text, "Downloading 582 MB");
  assert.equal(at("Updates once its jobs end", { ciJob: true }).badge, "1 CI job");
  const failed = at("Could not get the update. Its job log says why");
  assert.deepEqual([failed.badge, failed.labels], ["Ready", ["Try again", "Remove"]]);
  assert.match(failed.subtitle, /Could not get the update/);
  assert.equal(failed.bar, undefined);
  assert.deepEqual(labels({ ...old, canUpdate: false }), ["Remove"]);
  assert.match(row({ ...old, canUpdate: false }).subtitle, /updates itself to 0\.8\.8/);
  assert.equal(row(old).title, "DESK · 0.8.7");
  assert.equal(row({ ...old, connected: false }).title, "DESK");
  assert.deepEqual(labels({ ...old, connected: false }), ["Remove"]);
  assert.deepEqual(labels({ version: "0.8.8", canUpdate: true }), ["Remove"]);
  assert.doesNotMatch(row({ version: "0.8.8", update: "Up to date" }).subtitle, /date/);
});

test("builds: shown per computer, one at a time, and the tool says when none are taken", () => {
  assert.equal(status(pc({ building: true })), "1 build");
  assert.equal(status(pc({ jobs: 2, building: true })), "2 browsers, 1 build");
  assert.match(panelItems([pc({ builds: true })])[0].subtitle, /takes builds/);
  assert.doesNotMatch(panelItems([pc({})])[0].subtitle, /builds/);
  assert.match(panelItems([pc({ unsandboxed: true })])[0].subtitle, /no sandbox/);
  assert.doesNotMatch(panelItems([pc({})])[0].subtitle, /no sandbox/);
  assert.equal(buildHelp([pc({})], "hub", 6971).available, false);
  assert.equal(buildHelp([pc({ builds: true, building: true })], "hub", 6971).available, false);
  const help = buildHelp([pc({ builds: true })], "hub", 7000);
  assert.equal(help.available, true);
  assert.match(help.run, /^FROGG_WORKERS_CLIENT_PORT=7000 hub run /);
});

test("a CI system can be allowed by a notice, a button and a form", () => {
  const all = ci(["allowed", "waiting", "blocked"]);
  assert.deepEqual([...providerNotices(all, 0).keys()], ["ci:p1"]);
  assert.equal(providerNotices(ci(Array(9).fill("waiting")), 3).size, 2, "the host shows five");
  assert.equal(providerNotices(all, 5).size, 0);
  const labels = ciItems(all).map((i) => i.actions.map((a) => a.label).join());
  assert.deepEqual(labels, ["Block,Remove", "Allow,Block", "Allow,Remove"]);
  const form = ciForm(all) as { kind: string; fields: { default: string; options: unknown[] }[] };
  assert.equal(form.kind, "form");
  assert.equal(form.fields[0].default, "p1", "the one waiting comes first");
  assert.equal(form.fields[0].options.length, 3);
  assert.equal(ciForm(ci([])).kind, "markdown");
});

test("CI jobs show what they are and why they ended", () => {
  const job = {
    id: "j",
    provider: "p0",
    label: "a/b: CI, build",
    state: "running",
    detail: "",
    worker: "DESK",
  };
  const row = (over: object) => ciItems(ci(["allowed"], [{ ...job, ...over }]))[1];
  assert.equal(row({}).badge, "Running");
  assert.equal(row({}).actions[0].label, "Cancel");
  assert.match(row({}).subtitle, /^CI 0 · DESK/);
  const ended = { state: "ended", started: 0, ended: 1 };
  assert.equal(row({ ...ended, reason: "exited", exitCode: 0 }).badge, "Done");
  assert.equal(row({ ...ended, reason: "exited", exitCode: 3 }).badge, "Ended with 3");
  assert.equal(row({ ...ended, reason: "time-limit" }).badge, "Over its time limit");
  assert.deepEqual(row({ ...ended, reason: "exited" }).actions, []);
  assert.equal(status(pc({ ciJob: true })), "1 CI job");
  assert.match(panelItems([pc({ ci: true })])[0].subtitle, /takes CI jobs/);
  assert.equal(buildHelp([pc({ builds: true, ciJob: true })], "hub", 6971).available, false);
});

test("a tunnel's address becomes a link on port 443, others keep the port for workers", () => {
  const web = {
    link: "w.example.com:443",
    url: "https://w.example.com",
    typed: "w.example.com",
    web: true,
  };
  assert.deepEqual(reach("https://w.example.com/", 6970, "10.0.0.1"), web);
  assert.equal(reach("", 6970, "10.0.0.1").link, "10.0.0.1:6970");
  assert.equal(reach(" 100.64.1.2 ", 7000, "10.0.0.1").url, "http://100.64.1.2:7000");
  assert.throws(() => reach("https://w.example.com/x", 6970, "10.0.0.1"));
  assert.throws(() => reach("http://w.example.com", 6970, "10.0.0.1"));
});
