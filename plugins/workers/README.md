# Frogg Workers (`frogg.workers`)

Lets other computers lend their idle CPU and GPU to this Frogg host. Design and status:
[docs/plans/frogg-workers.md](../../docs/plans/frogg-workers.md).

- `src/daemon.ts`: panels, approval notices, settings and the agent tools.
- `src/github.ts`: GitHub Actions runners, built on the CI API below. `client/github` is what it runs in the sandbox.
- `client/`: for other programs on this host: `browser.mjs` and `runners.mjs`.
- `src/hub.ts`: runs `frogg-workers-hub` from [apps/compute-worker](../../apps/compute-worker).
- `src/worker-feed.ts`: which Frogg Worker is current, from the worker's own signed release feed.
- `src/worker-app.ts`: gets that version and offers it to other computers.
- `src/view.ts`: all wording and layout.

The host has to run Linux on x64. On others the plugin loads and says that it can't run there.

## Packaging

A folder linked in developer mode needs `bin/<platform>-<arch>/frogg-workers-hub`, the hub for this host. It isn't in
git. `downloads/` is optional: a `frogg-worker-<os>-<arch>.zip` there is offered to other computers as it is.

A published plugin has no `downloads/`, because hosts refuse plugins over 50 MB. Under **Install**, a person presses
**Download to this host** for a system. The plugin then gets that zip from the worker's release (about 580 MB), checks
its SHA-256 and keeps it in its data folder. Nothing is downloaded before that. When a newer version is out, the zip
that is here stays on offer until a person gets the new one, which replaces it.

`scripts/package.sh <new folder>` lays out what is published: the hub built in a pinned Docker image, with `bin` and
`client` under `assets/`. The frogg-plugins repository runs it from a pinned commit of this one.

**A new worker version** needs no release of this plugin or of Frogg. The plugin reads
[frogg-worker.json](https://github.com/frogg-app/frogg/releases/download/worker-feed/frogg-worker.json) when it starts,
every 4 hours and when someone opens **Install** (at most every 5 minutes). It has to be signed, under that name, by
the key that signs Frogg's app updates; `KEY` in `src/worker-feed.ts` is a copy of the one in `tauri.conf.json`. The
last one accepted is kept in `worker-feed.json` in the plugin's data folder. It is used without a network, and a feed
with a lower version is refused.

## Computers outside your network

The computer only dials out, so nothing is opened or forwarded on its side. Set one of these up on this host, put it under
**Address of this host**, and pair with the new link:

- **A web tunnel or reverse proxy** that passes WebSockets on, such as a Cloudflare Tunnel: point a name at
  `http://localhost:6970` and enter `https://workers.example.com`. Needs Frogg Worker 0.7 on the computer. Don't put
  a sign-in page in front of it: a worker can't pass one.
- **A VPN** such as Tailscale: enter this host's address in it.
- **A forwarded port** on your router, to 6970: enter your public address.

The pairing link only lets a computer offer itself as a worker. It gives no access to Frogg, and a person still approves
each computer. The connection is encrypted between the two ends, so a tunnel's operator can't read it. Anyone
who finds the address can download the Frogg Worker app from it, and nothing else.

A computer has one link, so pairing it again moves it to the new address. A tunnel that restarts ends the jobs
running through it.

## Browsers of agents and scripts

**Use for all agents' browsers** in the settings makes Playwright scripts of agents started from then on open Chromium on a
worker. It needs a Frogg host with `agents.environment`. Agents that another plugin created are left out. For one script:

```sh
NODE_OPTIONS="--require=$PWD/plugins/workers/client/browser.cjs" node your-playwright-script.mjs
```

The script stays as it is, and so does everything on this host: with no free worker, or a Playwright other than 1.63 and
1.66, its browser opens here.

- **Stays here too:** `launchPersistentContext`, a visible browser, Firefox and WebKit, and options that name something on
  this host, such as a proxy or an extension. `executablePath` counts only when it isn't Playwright's or the system's Chromium.
- **`FROGG_BROWSER=local`** keeps a script's browsers here.
- **Pages from this host** work: `localhost`, the network, and `file://`, which is served over HTTP from the page's project,
  without hidden files.
- **Graphics card:** add `--frogg-worker-gpu` to the launch `args`. On a worker it replaces flags for software drawing; Chromium
  on this host ignores it. Pictures then differ a little from those made here.
- **Files the browser saves** are on the worker: use `saveAs()`, not `path()`, for downloads and videos.

## Build on another computer

```sh
frogg-workers-hub run --in apps/client --only apps/client --only crates --only brands \
  --out target/wasm32-unknown-unknown/release/frogg-ui.wasm \
  -- cargo build --release --target wasm32-unknown-unknown -p frogg-ui
```

`run --help` lists the options. Exit code 75 means no computer ran the command, so run it here. The owner has
to turn builds on in Frogg Worker's window first.

Make a toolchain pack once, on this host:
`node apps/compute-worker/scripts/make-toolchain.mjs --os windows`. It goes to `~/.frogg-workers`, or
`FROGG_WORKERS_DIR`.

## CI jobs

A CI job is one program in a fresh Windows Sandbox: it has a network, can take hours, and leaves nothing
behind. Three things have to be switched on first:

1. The computer's owner turns on **Run CI jobs** in Frogg Worker's settings. It is off by default.
2. Someone allows the CI system once, under **CI jobs** in this plugin.
3. That CI system is set up: GitHub in this plugin's settings, others by their own plugin.

A computer runs one CI job at a time, and no browsers or builds beside it. It ends the job when it pauses,
such as for a game, on battery or when other apps need the CPU. The CI system then sees a failed job.

### Tool packs

A job starts with a bare Windows, so it asks for tools by name. A person adds them once, under **Build tools** in
this plugin. This host downloads them from their makers, checks each against the SHA-256 in
[src/catalogue.ts](src/catalogue.ts) and packs them. Agents can't add tools or accept terms.

| Pack            | Download | What                                                                     |
| --------------- | -------- | ------------------------------------------------------------------------ |
| `github-runner` | 104 MB   | GitHub's runner. Needed for GitHub                                       |
| `git`           | 100 MB   | Git for Windows, with Bash                                               |
| `powershell`    | 115 MB   | PowerShell 7, for `shell: pwsh`                                          |
| `node`          | 36 MB    | Node 22                                                                  |
| `bun`, `deno`   | 126 MB   | Other JavaScript runtimes                                                |
| `python`        | 64 MB    | Python 3.13 with pip, and uv                                             |
| `go`            | 79 MB    | Go                                                                       |
| `jdk`, `jdk21`  | 396 MB   | Temurin JDK 17 and 21                                                    |
| `gradle`        | 135 MB   | For projects without a wrapper. Needs a JDK                              |
| `android`       | 1.3 GB   | JDK 17, SDK 36, build-tools 35.0.0, NDK 27.2 and adb. **Google's terms** |
| `dotnet`        | 303 MB   | .NET 10 SDK. **Microsoft's terms**                                       |
| `cpp`           | 248 MB   | Clang (llvm-mingw), CMake and Ninja                                      |
| `zig`           | 100 MB   | Zig                                                                      |
| `rust`          |          | Rust for `windows-gnu` and WebAssembly; made by hand, see below          |

**Terms:** nothing of `android` or `dotnet` is downloaded before a person has accepted its maker's terms on
the tool itself, which is marked until then. The answer and its date are kept in `licences.json` in the plugin's data folder. When a new version
comes with other terms, the catalogue gives them a new ID, and the question comes back. The packs are for your own use:
don't publish them.

By hand, with `FROGG_WORKERS_DIR` set to the plugin's data folder (or they go to `~/.frogg-workers`):

```sh
node apps/compute-worker/scripts/make-tools.mjs git node
node apps/compute-worker/scripts/make-tools.mjs android --accept-android-licence
node apps/compute-worker/scripts/make-toolchain.mjs --os windows --name rust --target aarch64-linux-android
```

The computer keeps packs unopened, up to **Disk space for tools** in its settings, and the sandbox
unpacks them for every job.

There is no Visual Studio compiler or Windows SDK, and no Docker or Android emulator.

### GitHub

When a worker that takes CI jobs is connected, Frogg offers to use it for the GitHub repositories of this host's
projects that have workflows and whose runners the token may manage. **Use for CI** adds the repository and allows GitHub.
**Not now** ends the question; the repository stays under **CI jobs**.

Or list repositories in the settings, such as `owner/app owner/site+node`. Jobs that should run on a lent computer say so,
and name the tool packs they need:

```yaml
runs-on: [self-hosted, windows, x64, frogg-worker, node, android]
```

`git` is added when there is a pack. Names after `+` in the settings are added to every job of that repository.

When such a job is queued and a computer is free, the plugin makes a runner for one job and runs it. The
token stays on this host. It needs write access to **Administration** and **Variables** and read access to **Actions**, for only these
repositories. Without one, `gh auth token` is used.

Only `push`, `workflow_dispatch`, `schedule`, `repository_dispatch` and `release` jobs run. Pull requests and
forks never do. That is checked before a runner is made, again in the sandbox before the first step, and once more
from here. A public repository still isn't a good fit: a stranger's pull request can ask for these labels,
and each one it sends uses up a sandbox start before it is refused.

**GitHub's machines when no worker is free.** A job with these labels otherwise waits in GitHub's queue, up to 24 hours. The
plugin keeps the repository variable `FROGG_WORKERS` up to date; it runs out after 10 minutes when this host is gone. Let a
small job choose:

```yaml
jobs:
  where:
    runs-on: ubuntu-latest
    outputs:
      runner: ${{ steps.pick.outputs.runner }}
    steps:
      - id: pick
        uses: frogg-app/frogg/.github/actions/frogg-worker-or@frogg-next
        with:
          state: ${{ vars.FROGG_WORKERS }}
          tools: node android
          otherwise: ubuntu-latest
  build:
    needs: where
    runs-on: ${{ fromJSON(needs.where.outputs.runner) }}
```

Give the choosing job no `needs`: a run sees the variable as it was when the run started. The steps have to work on both. A computer that goes away between the choice and the start still leaves the job waiting, and
one that goes away during the job fails it. Two jobs that choose at once may both choose the same free computer; the second then
waits for the first.

GitHub stops giving jobs to old runners. Update `github-runner` under **Build tools** when the page says so.

### The network

The sandbox's own network stays off. A proxy in it passes HTTP and HTTPS connections to this host, which makes
them. Most tools find it by themselves: `HTTP_PROXY`, `HTTPS_PROXY`, npm's and Cargo's variables,
`JAVA_TOOL_OPTIONS` for Java and Gradle, and Windows' own setting. SSH and UDP don't work, unless a tool can go
through an HTTP proxy.

This host refuses connections to itself, its network, link-local and other special addresses, cloud metadata and
port 25. **Private addresses CI jobs may reach** in the settings makes exceptions: exact `host:port` entries, such as
`jenkins.lan:8080`. Your router's public address isn't recognised as yours.

## API for other CI systems

Version 1. Another Frogg plugin, or any program of the same user, can run CI jobs without a change here.
`client/runners.mjs` does all of this and has no dependencies, so you can copy it.
`client/examples/jenkins.mjs` is a worked example.

```js
import { Runners } from "./runners.mjs";
const runners = new Runners({ id: "my-ci", name: "My CI", dataDir: ctx.plugin.dataDir });
if ((await runners.register()) === "allowed") {
  const job = await runners.submit({
    label: "app: test",
    command: ["node", "-v"],
    tools: ["node"],
  });
  for await (const e of runners.follow(job.id))
    if (e.event === "output") process.stdout.write(e.data);
}
```

### Finding it

`api.json` in the `frogg.workers` data folder, beside your own plugin's, holds `{ version, url, token }`. Only the
same user can read it. The token is new at every start. Requests go to `url`, on loopback, with
`Authorization: Bearer <key>`. A request with an `Origin`, or a `Host` other than loopback, is refused, so web pages
can't use the API.

Bodies are JSON with `Content-Type: application/json`. Errors are `{ "error": "..." }` with a status of 400 or more.
A field the hub doesn't know is an error. New fields in answers can come without a new version, so ignore those you
don't know.

### Requests

| Request                        | Key   | What                                                                 |
| ------------------------------ | ----- | -------------------------------------------------------------------- |
| `POST /providers`              | token | Introduce yourself: `{ id, name, key }`. Answers `{ id, state }`     |
| `GET /provider`                | yours | Your `state`: `waiting`, `allowed` or `blocked`                      |
| `GET /workers`                 | yours | `{ workers }`                                                        |
| `GET /events`                  | yours | A line per change: `workers`, `job`, `ping`, or `blocked` at the end |
| `POST /jobs`                   | yours | Start a job. Answers it, with status 201                             |
| `GET /jobs`, `GET /jobs/<id>`  | yours | Your own jobs                                                        |
| `GET /jobs/<id>/output?from=0` | yours | A line per piece of output until the end                             |
| `DELETE /jobs/<id>`            | yours | Cancel it                                                            |

You make up `key`: 32 to 128 random characters, kept secret. It is how the hub knows you again. Until a
person allows you, all but the first two answer 403. After a restart of the hub, register again; the answer
is remembered.

**A worker** is `{ id, name, os, arch, version, labels, tools, state, why }`. `tools` are the packs this host has
for it, as `{ name, version }`. `state` is `free`, `busy`, `paused`, or `off` when it takes no CI jobs.

**A job** you send:

| Field               | Default | What                                                                                  |
| ------------------- | ------- | ------------------------------------------------------------------------------------- |
| `label`             | needed  | For people, such as repository and job. Shown here and on the computer, so no secrets |
| `command`           | needed  | Program and arguments, without a shell                                                |
| `env`               |         | Variables                                                                             |
| `secretEnv`         |         | The same, for secrets. Neither is ever logged or stored                               |
| `files`             |         | `{ path, data }` with base64, in the job's folder; 4 MB in all                        |
| `tools`             |         | Up to 8 tool packs. Their programs are on `PATH`                                      |
| `os`, `arch`        | any     | `windows`, `x64`                                                                      |
| `labels`            |         | All must be among the worker's: its `os`, its `arch` and `frogg-worker`               |
| `timeLimitMinutes`  | 60      | 1 to 360                                                                              |
| `network`           | true    | `false`: every connection the job tries is refused                                    |
| `queueLimitMinutes` | 10      | How long to wait for a computer                                                       |

`${work}` and `${tool:<name>}` in the command and variables stand for the job's folder and a pack's. Don't put secrets
in `command`: programs in the sandbox can see it. For quotes and pipes, send a script as a file, since `cmd /c`
reads quotes in its own way.

A program that writes a reason into the file named by `FROGG_JOB_STOP` ends its job at once, with everything it
started.

**A job** you get back: `{ id, label, state, reason, detail, exitCode, worker, created, started, ended, timeLimitMinutes }`.
`state` is `queued`, `starting`, `running` or `ended`. Then `reason` is:

| Reason           | What happened                                                           |
| ---------------- | ----------------------------------------------------------------------- |
| `exited`         | The program ended by itself; see `exitCode`                             |
| `cancelled`      | By you, or by a person                                                  |
| `time-limit`     | It took too long                                                        |
| `stopped-by-job` | Through `FROGG_JOB_STOP`; `detail` has its reason                       |
| `worker-stopped` | By the computer: paused, turned off or over its CPU limit; see `detail` |
| `worker-lost`    | The computer disconnected                                               |
| `no-worker`      | None was free within `queueLimitMinutes`                                |
| `refused`        | Computers turned it down three times                                    |
| `failed`         | It could not start; see `detail`                                        |

**Output** lines are `{ event: "output", stream, at, next, data }`, with base64 data. After a lost connection, go on
with `from=<next>`. The last line is `{ event: "ended", job }`. The hub keeps the last 2 MB of output, in memory
only. Jobs end when the hub stops.
