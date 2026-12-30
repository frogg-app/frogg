// Finds the GitHub repositories of this host's projects that a worker could run jobs for, so that
// Frogg can offer it. Nothing is set up before a person says yes.
import { execFile } from "node:child_process";
import { access, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { PluginNotice } from "@frogg/plugin-api";
import { label, type Computer } from "./view.ts";

/** `owner/name` of a github.com remote, over HTTPS or SSH. */
export function repoOf(remote: string): string | null {
  const m =
    /^(?:https?:\/\/(?:[^@/]+@)?|ssh:\/\/git@|git@)(?:www\.)?github\.com[/:]([\w-]+\/[\w.-]+?)(?:\.git)?\/?$/i.exec(
      remote.trim(),
    );
  return m && !/\/\.{0,2}$/.test(m[1]) ? m[1] : null;
}

/** Those not in `taken`, once each, whatever their case. */
export function fresh(repos: string[], taken: string[]): string[] {
  const seen = new Set(taken.map((r) => r.toLowerCase()));
  return repos.filter((r) => !seen.has(r.toLowerCase()) && seen.add(r.toLowerCase()));
}

/** Workers whose owner lets them run CI jobs. */
export const takers = (all: Computer[]): Computer[] =>
  all.filter((c) => c.state === "approved" && c.connected && c.ci);

export function offerNotice(repo: string, workers: Computer[]): PluginNotice {
  const names = workers.map(label).join(", ");
  return {
    title: `Run ${repo}'s GitHub jobs on ${names}?`,
    detail:
      "Registers a one-time runner for each job that asks for the label frogg-worker, in a fresh sandbox. Pull requests never run there.",
    actions: [
      { label: "Use for CI", method: "ci.repo-add", params: { repo } },
      { label: "Not now", method: "ci.repo-decline", params: { repo } },
    ],
  };
}

/** Rows for the CI page; a repository declined before can still be added here. */
export const offerItems = (repos: string[]) =>
  repos.map((repo) => ({
    id: `repo:${repo}`,
    title: repo,
    subtitle: "Its GitHub jobs with the label frogg-worker could run on your workers",
    actions: [{ label: "Use for CI", method: "ci.repo-add", params: { repo } }],
  }));

interface Options {
  projects(): Promise<{ rootPath: string }[]>;
  token(): Promise<string>;
  /** Remembers what a person declined. */
  file: string;
  api?: string;
}

export class CiOffers {
  /** Repositories of this host's projects whose runners the token may manage. */
  found: string[] = [];
  declined: string[] = [];
  private readonly o: Options;
  private readonly asked = new Map<string, boolean>();

  constructor(options: Options) {
    this.o = options;
  }

  async load(): Promise<void> {
    this.declined = await readFile(this.o.file, "utf8")
      .then((t) => JSON.parse(t) as string[])
      .catch(() => []);
  }

  async decline(repo: string): Promise<void> {
    this.declined = [...this.declined, ...fresh([repo], this.declined)];
    await writeFile(this.o.file, JSON.stringify(this.declined));
  }

  async look(): Promise<void> {
    const repos: string[] = [];
    for (const { rootPath } of await this.o.projects()) {
      const uses = await access(path.join(rootPath, ".github", "workflows")).then(
        () => true,
        () => false,
      );
      if (!uses) continue;
      const args = ["-C", rootPath, "remote", "get-url", "origin"];
      const repo = await promisify(execFile)("git", args, { timeout: 5000 }).then(
        (r) => repoOf(r.stdout),
        () => null,
      );
      if (repo) repos.push(repo);
    }
    const mine: string[] = [];
    for (const repo of fresh(repos, [])) if (await this.manages(repo)) mine.push(repo);
    this.found = mine;
  }

  /** Whether the token may add runners. Someone else's project, cloned here, isn't offered. */
  private async manages(repo: string): Promise<boolean> {
    const known = this.asked.get(repo);
    if (known !== undefined) return known;
    const r = await fetch(`${this.o.api ?? "https://api.github.com"}/repos/${repo}`, {
      headers: {
        accept: "application/vnd.github+json",
        authorization: `Bearer ${await this.o.token()}`,
        "user-agent": "frogg-workers",
      },
      redirect: "manual",
      signal: AbortSignal.timeout(20_000),
    });
    // A limit or an outage says nothing about the repository: ask again next time.
    if (!r.ok && r.status !== 404 && r.status !== 301) return false;
    const reply = r.ok ? ((await r.json()) as { permissions?: { admin?: boolean } }) : null;
    const may = reply?.permissions?.admin === true;
    this.asked.set(repo, may);
    return may;
  }
}
