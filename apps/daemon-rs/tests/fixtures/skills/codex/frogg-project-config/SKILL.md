---
name: frogg-project-config
description: "Write or fix a repository's frogg.json so frogg worktrees set themselves up and dev servers run as workspace scripts with their own ports. Use when asked to set up a project for frogg, when new worktrees lack dependencies or env files, when adding a run/dev/test script or service, when services collide on ports, or when editing frogg.json."
---

# Configure a project with frogg.json

`frogg.json` sits in the repository root (same file name in every brand). frogg reads it
when it creates a worktree and when workspace scripts run. Invalid entries are skipped rather
than failing, so always verify after editing (last section).

Full reference: https://frogg.app/docs/reference/project-config/

## 1. Read the repository first

Find how the project installs, builds and runs: package manager lockfile, `Makefile`,
`docker-compose.yml`, `README`, existing dev scripts, `.env.example`. Note which files a
fresh checkout is missing (`.env`, local config, generated code) and which commands start
long-running servers.

## 2. Worktree setup and teardown

`worktree.setup` runs in order, in the background, in every new worktree. Make it produce a
worktree that is ready to work in:

```json
{
  "worktree": {
    "setup": ["npm ci", "cp \"$FROGG_SOURCE_CHECKOUT_PATH/.env\" .env"],
    "teardown": "docker compose down"
  }
}
```

Available to setup and teardown: `FROGG_SOURCE_CHECKOUT_PATH` (the checkout the worktree came
from), `FROGG_WORKTREE_PATH`, `FROGG_BRANCH_NAME`, `FROGG_WORKTREE_PORT`.

- Copy untracked essentials (env files, local certs) from the source checkout; never commit
  secrets into `frogg.json`.
- Use the lockfile-exact install (`npm ci`, `pnpm install --frozen-lockfile`, `uv sync`).
- Keep setup idempotent; it may run in a worktree that already has some state.

## 3. Scripts and services

Each entry under `scripts` is a command run in the workspace. Add `"type": "service"` for
anything long-running that listens on a port:

```json
{
  "scripts": {
    "api": { "type": "service", "command": "npm run dev -- --port $FROGG_PORT" },
    "web": { "type": "service", "command": "API_URL=$FROGG_SERVICE_API_URL npm run web" },
    "test": { "command": "npm test" }
  }
}
```

- A service gets `FROGG_PORT` and `FROGG_URL`, plus `FROGG_SERVICE_<NAME>_PORT` / `_URL`
  for every service in the workspace. Bind to `$FROGG_PORT`, never a hard-coded port, so
  several worktrees can run side by side.
- Wire services to each other through `FROGG_SERVICE_<NAME>_URL` (`api` →
  `FROGG_SERVICE_API_URL`).
- Only use a fixed `port` when something outside frogg requires it; two services with the
  same fixed port are an error.
- For a port range per project: `"worktree": { "servicePorts": { "range": "4100-4199" } }`.

## 4. Verify

```sh
frogg script ls              # every script you added is listed
frogg script start <name>    # a service comes up on its assigned port
frogg script stop <name>
```

A missing script means its entry was invalid. To check setup, create a throwaway worktree
workspace and confirm it comes up ready, then archive it.
