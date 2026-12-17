/**
 * Regenerates the release-streams goldens streams.rs is checked against, from the TS service
 * (packages/server/src/services/release-streams/):
 *
 *   npx tsx apps/daemon-rs/tests/fixtures/release-streams/generate.mts
 *
 * cases.json lists each repo shape as replayable steps (git commands with fixed identities and
 * dates, so both sides get the same shas, and file writes). <name>.json is the
 * `checkout.streams.get_graph.response` payload Node sends for it, with `cwd` as "<repo>".
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { getReleaseStreams } from "../../../../../packages/server/src/services/release-streams/release-streams-service.ts";

const here = path.dirname(fileURLToPath(import.meta.url));

type Step = { in: string; git: string[] } | { in: string; write: string; text: string };
interface Case {
  name: string;
  cwd: string;
  steps: Step[];
}

/** Each git step runs at BASE + its index minutes, as both replays do. */
const BASE = 1_767_225_600;

function gitEnv(index: number): NodeJS.ProcessEnv {
  const date = `${BASE + index * 60} +0000`;
  return {
    PATH: process.env.PATH,
    HOME: os.tmpdir(),
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_AUTHOR_NAME: "t",
    GIT_AUTHOR_EMAIL: "t@t",
    GIT_COMMITTER_NAME: "t",
    GIT_COMMITTER_EMAIL: "t@t",
    GIT_AUTHOR_DATE: date,
    GIT_COMMITTER_DATE: date,
  };
}

function replay(root: string, steps: Step[]): void {
  steps.forEach((step, index) => {
    const dir = path.join(root, step.in);
    mkdirSync(dir, { recursive: true });
    if ("write" in step) {
      writeFileSync(path.join(dir, step.write), step.text);
      return;
    }
    execFileSync("git", step.git, { cwd: dir, env: gitEnv(index), stdio: "pipe" });
  });
}

/** Builds a case's steps with the helpers graph.test.ts uses. */
function shape(build: (s: Steps) => void): Step[] {
  const steps = new Steps();
  build(steps);
  return steps.list;
}

class Steps {
  list: Step[] = [];
  git(dir: string, ...args: string[]): void {
    this.list.push({ in: dir, git: args });
  }
  write(dir: string, file: string, text: string): void {
    this.list.push({ in: dir, write: file, text });
  }
  commit(dir: string, file: string, message: string, version?: string): void {
    this.write(dir, file, `${message}\n`);
    if (version) this.write(dir, "package.json", JSON.stringify({ version }));
    this.git(dir, "add", "-A");
    this.git(dir, "commit", "-qm", message);
  }
  tag(dir: string, name: string): void {
    this.git(dir, "tag", "-a", name, "-m", name);
  }
  /** graph.test.ts `product()`: origin.git and a clone at `work` with v1.5.0 on main and stable. */
  product(): void {
    this.git(".", "init", "-q", "--bare", "-b", "main", "origin.git");
    this.git(".", "clone", "-q", "origin.git", "work");
    this.git("work", "checkout", "-q", "-b", "main");
    this.commit("work", "app.txt", "chore(release): cut 1.5.0", "1.5.0");
    this.tag("work", "v1.5.0");
    this.git("work", "branch", "stable");
  }
  fetchUpstream(dir: string): void {
    this.git(
      dir,
      "fetch",
      "-q",
      "--no-tags",
      "upstream",
      "+refs/heads/*:refs/remotes/upstream/*",
      "+refs/tags/*:refs/remotes/upstream/tags/*",
    );
  }
}

const cases: Case[] = [
  {
    // Betas, a backport, a stable-only hotfix, a promotion and a fix after it.
    name: "product",
    cwd: "work",
    steps: shape((s) => {
      s.product();
      s.commit("work", "a.txt", "feat(ui): first feature");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-beta.1", "1.6.0-beta.1");
      s.tag("work", "v1.6.0-beta.1");
      s.commit("work", "fix.txt", "fix(server)!: crash on start");
      s.git("work", "tag", "fixsha");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-beta.2", "1.6.0-beta.2");
      s.tag("work", "v1.6.0-beta.2");
      s.commit("work", "b.txt", "feat: second feature\n\nBREAKING CHANGE: none");
      s.git("work", "switch", "-q", "stable");
      s.git("work", "cherry-pick", "-x", "fixsha");
      s.git("work", "tag", "-d", "fixsha");
      s.commit("work", "p.txt", "chore(release): cut 1.5.1", "1.5.1");
      s.tag("work", "v1.5.1");
      s.commit("work", "hot.txt", "fix: stable-only hotfix");
      s.git("work", "push", "-q", "origin", "main", "stable", "--tags");
      s.git("work", "switch", "-q", "main");
      s.git("work", "cherry-pick", "-x", "stable");
      s.git("work", "switch", "-q", "stable");
      s.git("work", "merge", "-q", "--no-ff", "--no-commit", "-s", "ours", "main");
      s.git("work", "read-tree", "-u", "--reset", "main");
      s.git("work", "commit", "-qm", "chore(release): promote main 1.6.0-beta.2 to stable");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0", "1.6.0");
      s.tag("work", "v1.6.0");
      s.commit("work", "late.txt", "fix: after the promotion");
      s.git("work", "switch", "-q", "main");
      s.commit("work", "c.txt", "docs(readme): mention streams");
      s.git("work", "push", "-q", "origin", "main", "stable", "--tags");
    }),
  },
  {
    // A fork following upstream's development branch, with a sync merge and a contribution.
    name: "fork",
    cwd: "fork",
    steps: shape((s) => {
      s.product();
      s.git("work", "push", "-q", "origin", "main", "stable", "--tags");
      s.git(".", "clone", "-q", "--bare", "origin.git", "fork.git");
      s.git(".", "clone", "-q", "fork.git", "fork");
      s.git("fork", "remote", "add", "upstream", "../origin.git");
      s.fetchUpstream("fork");
      s.commit("fork", "fork.txt", "feat: fork-only feature");
      s.commit("fork", "give.txt", "fix(core): contributed fix");
      s.git("fork", "push", "-q", "origin", "main");
      s.commit("work", "u.txt", "feat: upstream feature");
      s.git("work", "fetch", "-q", "../fork.git", "main");
      s.git("work", "cherry-pick", "FETCH_HEAD");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-beta.1", "1.6.0-beta.1");
      s.tag("work", "v1.6.0-beta.1");
      s.commit("work", "v.txt", "perf: upstream speedup");
      s.git("work", "push", "-q", "origin", "main", "--tags");
      s.fetchUpstream("fork");
      s.git(
        "fork",
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Merge upstream v1.6.0-beta.1",
        "upstream/tags/v1.6.0-beta.1",
      );
      s.commit("fork", "own.txt", "chore(release): cut 1.6.0-beta.1.acme.1", "1.6.0-beta.1.acme.1");
      s.tag("fork", "v1.6.0-beta.1.acme.1");
      s.commit("fork", "w.txt", "feat(fork): after the sync");
      s.git("fork", "push", "-q", "origin", "main", "--tags");
      s.write(
        "fork",
        "frogg.json",
        JSON.stringify({
          streams: { upstream: { follow: "development", repository: "acme/frogg" } },
        }),
      );
    }),
  },
  {
    // The next line, fork rebuild tags and a declared config that collides with itself.
    name: "next-line",
    cwd: "work",
    steps: shape((s) => {
      s.product();
      s.commit("work", "s.txt", "chore(release): cut 1.5.0-acme.1", "1.5.0-acme.1");
      s.tag("work", "v1.5.0-acme.1");
      s.git("work", "branch", "-f", "stable");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-rc.1.acme.1", "1.6.0-rc.1.acme.1");
      s.tag("work", "v1.6.0-rc.1.acme.1");
      s.commit("work", "q.txt", "chore(release): cut 1.6.0-beta.2.acme.1", "1.6.0-beta.2.acme.1");
      s.tag("work", "v1.6.0-beta.2.acme.1");
      s.git("work", "switch", "-q", "-c", "frogg-next");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-next.1", "1.6.0-next.1");
      s.tag("work", "v1.6.0-next.1");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-next.10", "1.6.0-next.10");
      s.tag("work", "v1.6.0-next.10");
      s.commit("work", "p.txt", "chore(release): cut 1.6.0-next.2", "1.6.0-next.2");
      s.tag("work", "v1.6.0-next.2");
      s.commit("work", "n.txt", "feat(next): next-only work");
      s.git("work", "switch", "-q", "main");
      s.git("work", "push", "-q", "origin", "main", "frogg-next", "--tags");
      s.write(
        "work",
        "frogg.json",
        JSON.stringify({ streams: { development: "main", stable: "main", next: "-bad" } }),
      );
    }),
  },
  {
    // No development branch: streams only, nothing to relate.
    name: "no-development",
    cwd: "work",
    steps: shape((s) => {
      s.git(".", "init", "-q", "-b", "trunk", "work");
      s.commit("work", "a.txt", "init", "0.1.0");
      s.tag("work", "v0.1.0");
      s.write("work", "frogg.json", "{ not json");
    }),
  },
];

const root = mkdtempSync(path.join(os.tmpdir(), "release-streams-golden-"));
try {
  for (const testCase of cases) {
    const caseRoot = path.join(root, testCase.name);
    replay(caseRoot, testCase.steps);
    const repoRoot = realpathSync(path.join(caseRoot, testCase.cwd));
    const result = await getReleaseStreams({ repoRoot });
    // The session handler's payload (handleCheckoutStreamsGetGraphRequest).
    const payload = { cwd: "<repo>", ...result, error: null, requestId: "r" };
    writeFileSync(
      path.join(here, `${testCase.name}.json`),
      `${JSON.stringify(payload, null, 2)}\n`,
    );
  }
  writeFileSync(path.join(here, "cases.json"), `${JSON.stringify(cases, null, 2)}\n`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
