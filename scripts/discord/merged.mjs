// Whether a card's work has landed, asked of git rather than of the agent writing the card.
import { spawnSync } from "node:child_process";

const LINES = ["frogg-next", "main", "stable"];

// fields: [[name, value]] from --field. Returns { lines } with every line that holds all the
// commits (or, with no commit, the branch), { lines: [] } when none does, or null when unknown.
export function mergedInto(fields, cwd) {
  const git = (...a) => spawnSync("git", a, { cwd, encoding: "utf8", timeout: 20_000 });
  const values = (re) => fields.filter(([k]) => re.test(k)).map(([, v]) => v);
  const commits = values(/commit/i).flatMap((v) => v.match(/\b[0-9a-f]{7,40}\b/g) ?? []);
  const branches = values(/branch/i);
  if (!commits.length && !branches.length) return null;
  // A stale or failed fetch must not turn into a wrong "Not merged".
  const fresh = git("fetch", "-q", "origin").status === 0;
  const refs = commits.length ? commits : branches.map((b) => `refs/remotes/origin/${b}`);
  if (refs.some((r) => git("rev-parse", "-q", "--verify", `${r}^{commit}`).status !== 0))
    return null;
  const lines = LINES.filter((l) =>
    refs.every(
      (r) => git("merge-base", "--is-ancestor", r, `refs/remotes/origin/${l}`).status === 0,
    ),
  );
  return lines.length || fresh ? { lines } : null;
}

export function mergedLabel(state) {
  if (!state) return "";
  return state.lines.length ? `Merged into ${state.lines.join(" and ")}` : "Not merged yet";
}
