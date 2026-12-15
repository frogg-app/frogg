/** FTM job selection. Pure. */

export interface TodoLike {
  id: string;
  projectId: string;
  title: string;
  category: string | null;
  priority: string;
  status: string;
  claimedBy: { stale: boolean }[];
}

export type FtmJob =
  | { kind: "todo"; key: string; projectId: string; todoId: string; title: string }
  | { kind: "review"; key: string; target: string; title: string };

const PRIORITY: Record<string, number> = { urgent: 0, high: 1, medium: 2, low: 3 };

/** To-dos in category `category` that are ready/backlog and not held by a live claim. */
export function pickJobs(
  todos: TodoLike[],
  reviews: string[],
  category: string,
  active: Set<string>,
  limit: number,
): FtmJob[] {
  const jobs: FtmJob[] = todos
    .filter(
      (t) =>
        t.category === category &&
        (t.status === "ready" || t.status === "backlog") &&
        !t.claimedBy.some((c) => !c.stale),
    )
    .sort((a, b) => (PRIORITY[a.priority] ?? 9) - (PRIORITY[b.priority] ?? 9))
    .map((t) => ({
      kind: "todo" as const,
      key: `todo:${t.id}`,
      projectId: t.projectId,
      todoId: t.id,
      title: t.title,
    }));
  for (const target of reviews) {
    jobs.push({
      kind: "review",
      key: `review:${target}`,
      target,
      title: `System review: ${target}`,
    });
  }
  return jobs.filter((j) => !active.has(j.key)).slice(0, Math.max(0, limit));
}

export function jobPrompt(job: FtmJob, branchPrefix: string): string {
  const slug = job.key
    .replace(/[^a-zA-Z0-9]+/g, "-")
    .replace(/^-|-$/g, "")
    .toLowerCase();
  const branch = `${branchPrefix}${slug}`;
  const isolation =
    `Work in isolation: run \`git worktree add ../ftm-${slug} -b ${branch}\` from the repo, do all work there, ` +
    `commit and push branch ${branch}, then open an MR/PR. Never merge, release, or touch stable. ` +
    `A hard stop arrives before the weekly usage reset: commit early and often.`;
  if (job.kind === "todo") {
    return `FTM job. Claim Frogg to-do ${job.todoId} (todo_claim), follow its plan and log progress there.\n${isolation}`;
  }
  return `FTM job: system review of ${job.target}. Write findings as a markdown doc under docs/reviews/.\n${isolation}`;
}
