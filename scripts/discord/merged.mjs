// Whether a card's work has landed, asked of git rather than of the agent writing the card.
import { spawnSync } from "node:child_process";
import { nextBetaVersion, nextFroggNextVersion } from "../release/streams-core.mjs";

const LINES = ["frogg-next", "main", "stable"];

// fields: [[name, value]] from --field. Returns { lines, version? }: every line that holds all the
// commits (or, with no commit, the branch) and the release that carries them; { lines: [] } when
// none does, or null when unknown.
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
  if (!lines.length) return fresh ? { lines } : null;
  const version = releaseOf(refs, lines[0], git);
  return version ? { lines, version } : { lines };
}

// Files no release carries: a change to only these has no version to name.
const UNSHIPPED =
  /^(scripts|docs|contributing|website|design-exploration|\.claude|\.github)\/|^[^/]+\.md$/;

// The first release on `line` that holds every ref, or the one its next cut will make. The cut's
// own rules pick the number (scripts/release/streams-core.mjs). Null when there is none to name.
function releaseOf(refs, line, git) {
  const out = (...a) => {
    const r = git(...a);
    return r.status === 0 ? r.stdout.trim().split("\n").filter(Boolean) : [];
  };
  const files = refs.flatMap((r) => out("diff", "--name-only", `${r}^1`, r));
  if (files.length && files.every((f) => UNSHIPPED.test(f))) return null;
  const name = line === "frogg-next" ? "Frogg Next" : "Frogg";
  const tagsOf = (r) =>
    out("tag", "--contains", r, "--merged", `refs/remotes/origin/${line}`, "--sort=creatordate");
  const [first, ...others] = refs.map(tagsOf);
  const tag = first.find((t) => /^v\d/.test(t) && others.every((ts) => ts.includes(t)));
  if (tag) return { name: `${name} ${tag.slice(1)}`, released: true };
  const at = (l) => {
    try {
      return JSON.parse(git("show", `refs/remotes/origin/${l}:package.json`).stdout).version;
    } catch {
      return null;
    }
  };
  try {
    const developmentVersion = at("main");
    let next = null;
    if (line === "frogg-next")
      next = nextFroggNextVersion({ nextVersion: at("frogg-next"), developmentVersion });
    else if (line === "main")
      next = nextBetaVersion({ developmentVersion, stableVersion: at("stable") });
    return next ? { name: `${name} ${next}`, released: false } : null;
  } catch {
    return null;
  }
}

export function mergedLabel(state) {
  if (!state) return "";
  if (!state.lines.length) return "Not merged yet";
  return `Merged into ${state.lines.join(" and ")}`;
}

// The version as a footer field beside Commit and Branch, or null when there is none to name.
export function versionField(state) {
  const v = state?.version;
  return v ? [v.released ? "Landed in" : "Lands in", v.name] : null;
}
