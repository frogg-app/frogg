import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { CiOffers, fresh, offerNotice, repoOf, takers } from "../src/ci-offer.ts";
import type { Computer } from "../src/view.ts";

test("only github.com remotes name a repository", () => {
  for (const url of [
    "https://github.com/a/b.git",
    "https://x:y@github.com/a/b",
    "git@github.com:a/b.git\n",
    "ssh://git@github.com/a/b",
  ])
    assert.equal(repoOf(url), "a/b", url);
  for (const url of ["https://gitlab.com/a/b", "https://evil.com/github.com/a/b", "/srv/a", ""])
    assert.equal(repoOf(url), null, url);
});

test("a repository is offered once, for workers that take CI jobs", () => {
  assert.deepEqual(fresh(["a/b", "A/B", "c/d"], ["C/D"]), ["a/b"]);
  const pc = { name: "DESK", state: "approved", connected: true, ci: true } as Computer;
  assert.deepEqual(
    takers([pc, { ...pc, ci: false }, { ...pc, connected: false }, { ...pc, state: "waiting" }]),
    [pc],
  );
  const notice = offerNotice("a/b", [pc]);
  assert.match(notice.title, /a\/b.*DESK/);
  assert.deepEqual(
    notice.actions?.map((a) => a.method),
    ["ci.repo-add", "ci.repo-decline"],
  );
});

test("finds projects with workflows whose runners the token may manage", async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "ci-offer-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const project = (name: string, workflows = true) => {
    const rootPath = path.join(dir, name);
    mkdirSync(path.join(rootPath, workflows ? ".github/workflows" : "src"), { recursive: true });
    execFileSync("git", ["init", "-q", rootPath]);
    execFileSync("git", ["-C", rootPath, "remote", "add", "origin", `git@github.com:me/${name}`]);
    return { rootPath };
  };
  const projects = [project("mine"), project("theirs"), project("plain", false)];
  const seen: string[] = [];
  const server = http.createServer((q, s) => {
    seen.push(q.url ?? "");
    s.end(JSON.stringify({ permissions: { admin: q.url === "/repos/me/mine" } }));
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  t.after(() => server.close());
  const options = {
    projects: async () => projects,
    token: async () => "t",
    file: path.join(dir, "declined.json"),
    api: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
  };
  const offers = new CiOffers(options);
  await offers.load();
  await offers.look();
  await offers.look();
  assert.deepEqual(offers.found, ["me/mine"]);
  assert.deepEqual(seen, ["/repos/me/mine", "/repos/me/theirs"], "asked once each");
  await offers.decline("me/mine");
  const later = new CiOffers(options);
  await later.load();
  assert.deepEqual(later.declined, ["me/mine"]);
});
