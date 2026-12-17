import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

const ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@t",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@t",
};
const cleanupPaths: string[] = [];
const cleanups: Array<() => Promise<unknown>> = [];

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).toReversed()) await cleanup().catch(() => undefined);
  for (const target of cleanupPaths.splice(0)) rmSync(target, { recursive: true, force: true });
});

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, env: ENV, encoding: "utf8", stdio: "pipe" }).trim();
}

function commit(cwd: string, file: string, message: string, version?: string): string {
  writeFileSync(path.join(cwd, file), `${message}\n`);
  if (version) writeFileSync(path.join(cwd, "package.json"), JSON.stringify({ version }));
  git(cwd, "add", "-A");
  git(cwd, "commit", "-qm", message);
  return git(cwd, "rev-parse", "HEAD");
}

/** A checkout with a stable release, a beta on main and an unreleased change. */
function productCheckout(root: string): string {
  const work = path.join(root, "work");
  git(root, "init", "-q", "--bare", "-b", "main", "origin.git");
  git(root, "clone", "-q", "origin.git", work);
  git(work, "checkout", "-q", "-b", "main");
  commit(work, "app.txt", "chore(release): cut 1.5.0", "1.5.0");
  git(work, "tag", "-a", "v1.5.0", "-m", "v1.5.0");
  git(work, "branch", "stable");
  commit(work, "a.txt", "feat(ui): first feature");
  commit(work, "p.txt", "chore(release): cut 1.6.0-beta.1", "1.6.0-beta.1");
  git(work, "tag", "-a", "v1.6.0-beta.1", "-m", "v1.6.0-beta.1");
  commit(work, "b.txt", "fix: second change");
  git(work, "push", "-q", "origin", "main", "stable", "--tags");
  return work;
}

test("checkout.streams.get_graph answers the release-streams graph", async () => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "frogg-streams-graph-")));
  const froggHomeRoot = realpathSync(mkdtempSync(path.join(os.tmpdir(), "frogg-streams-home-")));
  cleanupPaths.push(root, froggHomeRoot);
  const work = productCheckout(root);
  const outside = path.join(root, "plain");
  execFileSync("mkdir", [outside]);

  const daemon: TestFroggDaemon = await createTestFroggDaemon({ froggHomeRoot, cleanup: false });
  cleanups.push(() => daemon.close());
  const client = new DaemonClient({ url: `ws://127.0.0.1:${daemon.port}/ws` });
  cleanups.push(() => client.close());
  await client.connect();

  const graph = await client.checkoutStreamsGetGraph(work);
  expect(graph.error).toBeNull();
  expect(graph.cwd).toBe(work);
  expect(graph.config).toEqual({
    development: "main",
    stable: "stable",
    next: "frogg-next",
    upstream: null,
    declared: false,
  });
  expect(graph.fetchedAt).toBeNull();
  expect(graph.truncated).toBe(false);
  const streams = Object.fromEntries(graph.streams.map((s) => [s.id, s]));
  expect(streams.stable).toMatchObject({
    ref: "refs/remotes/origin/stable",
    exists: true,
    version: "1.5.0",
    unreleased: 0,
  });
  expect(streams.development).toMatchObject({ version: "1.6.0-beta.1", unreleased: 1 });
  expect(streams.development!.releases.map((r) => r.tag)).toEqual(["v1.6.0-beta.1"]);
  expect(graph.changes.map((c) => [c.subject, c.type, c.scope, c.presence])).toEqual([
    [
      "fix: second change",
      "fix",
      null,
      [
        { stream: "stable", state: "pending", via: null, release: null },
        { stream: "development", state: "landed", via: "commit", release: null },
      ],
    ],
    [
      "feat(ui): first feature",
      "feat",
      "ui",
      [
        { stream: "stable", state: "pending", via: null, release: null },
        { stream: "development", state: "shipped", via: "commit", release: "1.6.0-beta.1" },
      ],
    ],
  ]);
  expect(graph.flows).toEqual([
    {
      from: "development",
      to: "stable",
      kind: "promote",
      pending: 2,
      command: "npm run release:promote",
    },
  ]);

  const plain = await client.checkoutStreamsGetGraph(outside);
  expect(plain).toMatchObject({
    cwd: outside,
    config: null,
    streams: [],
    error: { code: "NOT_GIT_REPO", message: "Not a git repository" },
  });
});
