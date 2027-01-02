# Frogg Workers

Lend a networked computer's idle CPU and GPU to a Frogg daemon. Browser work first, then builds,
then CI. Windows, macOS and Linux workers. Status: a first Windows
browser worker is built in `apps/compute-worker`, run on one real PC.

"Worker" already means other things in this repo (Node workers, the pair and auth Cloudflare
Workers), so code uses `compute worker`; the UI says **Frogg Workers**.

## Measured (2026-12-24)

One Windows 11 Pro PC (Ryzen 7 9800X3D, RX 6900 XT) against the daemon VM (12 threads of a Ryzen 9
3900X, no GPU). The VM was busy, and network delay is not included.

| Test                      | VM (best) | PC    | PC, Windows Sandbox |
| ------------------------- | --------- | ----- | ------------------- |
| CPU, all threads (MB/s)   | 74        | 222   | 210                 |
| Screenshots, 1 page (/s)  | 7.4       | 14.7  | 12.1                |
| Screenshots, 8 pages (/s) | 17        | 105   | 49                  |
| WebGL, heavy shader (/s)  | 10        | 1,169 | failed on `d3d11`   |

- Without a GPU the PC takes screenshots no faster than the VM, so browser jobs need GPU access.
- The sandbox can use either GPU, with `d3d11` or `d3d11on12`. An earlier run had no working `d3d11`;
  the cause is unknown, so the worker must check WebGL at start and fall back.
- The RX 6900 XT is 3x faster in heavy WebGL (about 1,200 against 400 frames/s) but no faster for
  screenshots (46-49/s on either). Default to the integrated GPU, which leaves the main one free.
- 16 pages are slower than 8 (40-43 against 46-49 screenshots/s), so cap at about 8.

### Sandbox probe (2026-12-27)

- **Hidden:** works. No window or close prompt, first command after 2.9 s, stopped in 0.7 s.
- **Memory:** about 2.2 GB in use.
- **Results out of the sandbox:** work, through a writable folder.
- **Data in, networking off:** files the PC adds after start stay invisible inside. In-place writes
  to a file the sandbox created arrive reliably (150 of 150, median 15 ms, probably the test's own timer).
  `wsb exec` (0.7 s) and `wsb share` (0.9 s) also work, but are too slow for browser control.
  `wsb exec` gives the real exit code only with `--raw`.
- **CPU:** halving it works only from inside, where a job could undo it. Windows refused to lower the
  sandbox's priority without admin, and the sandbox has no documented CPU setting. The worker has
  to watch CPU from outside and stop the sandbox when it goes over.

## Decisions

- **Offload whole jobs**, not single compiler calls.
- **No remote access to worker machines**: no SSH, no remote shell, no listening port. The worker
  dials out to the daemon.
- **The sandbox is the security boundary.** Agents run arbitrary code, so the daemon is treated as
  possibly compromised. A job may own its sandbox, never the PC.
- **The PC's owner has the last word.** Limits, hours, job types and pause are set on the PC. The
  daemon can see them but not change them.
- **Windows jobs run in Windows Sandbox.** Windows Home has no sandbox, so it is unsupported at first.

## Product shape (decided 2026-12-29)

- **Host plugin plus worker app.** The plugin runs on the Frogg host and offers the right worker download
  for the user's device. The worker is a small Rust app with its status in the Windows tray or the
  macOS/Linux status bar.
- **Approval in Frogg:** a new PC raises a notification with its code, Approve and Reject. The plugin
  refuses approvals that come from an agent's tools. That is not a hard barrier: an agent runs as the same
  user as the daemon, so it could edit the approval file. What protects the PC is its sandbox and
  its own limits, which nothing on the host can change.
- **Set on the PC, shown in Frogg:** which hosts may use it, CPU, GPU or both for each host, and
  whether it takes CI jobs (off by default, chosen repos only).
- **Open: running outside the sandbox.** See "Outside the sandbox" below.

## Outside the sandbox

The first benchmark took 105 screenshots/s on the PC and 49 in the sandbox, but CPU work only lost about 6%
(222 against 210 MB/s). Playwright's server can start any program, so an unsandboxed worker would
give anything on the host the PC user's access. Before offering it: measure the gain with a fixed
test the owner runs, and look at a locked-down account as a middle option.

## Parts

- **`frogg.workers` plugin (daemon):** pairing, queue, settings, status panel and agent tools.
- **Worker (Rust, one binary per OS):** tray icon, idle detection, limits, sandbox control. It runs
  in the signed-in user's session, because idle detection and the sandbox need one.
- **Job protocol:** versioned, typed job kinds. There is no "run this on the host" message.

Workers advertise tags such as `windows-x64`, `gpu`, `browser` or `xcode`; jobs ask for tags. With
no match, or when the worker pauses for too long, the job runs on the daemon as it does today.

## Sandboxes

| Worker  | Native jobs                                 | Linux jobs                                 |
| ------- | ------------------------------------------- | ------------------------------------------ |
| Windows | Windows Sandbox, GPU shared                 | Later: private WSL distro, optional        |
| Linux   | Container (namespaces, cgroups), GPU passed | Same                                       |
| macOS   | Restricted account and sandbox              | Later: Apple virtualisation, no useful GPU |

- No host folders except a per-job input (read-only) and output folder. The worker never runs or
  opens anything from the output folder.
- No LAN access. Pages on the daemon's dev servers are reached through the job connection only.
- No tokens or credentials are sent with a job.
- Windows Sandbox runs one instance at a time, so jobs from different projects never share it at
  once, and it is reset between projects.

## Staying out of the way

| PC state                                 | Limit                          |
| ---------------------------------------- | ------------------------------ |
| No input for 10 minutes, low load        | 80% (owner can allow 100%)     |
| In use, low CPU and GPU load             | 50%                            |
| Fullscreen app, game, high load, battery | Pause; free memory if it lasts |

"High load" is more than 50% CPU by other programs, 80% of memory or 50% of the graphics card, for 10 s. The owner can
change each. CPU also stops running work. Memory and graphics card only keep new work from starting, since the
sandbox's own part can't be told apart. A paused PC counts as not free, so CI jobs that choose their runner go to GitHub's.

Memory limits are enforced. CPU limits are set inside the sandbox and checked from outside; a job
that goes over is stopped. Windows has no dependable GPU percentage limit, so GPU use is
limited by the number of parallel pages and by pausing. Work drops to low priority as soon as the
user returns.

## Security

- **Pairing:** a code shown on the PC and approved by a daemon owner; keys on both sides; encrypted
  connection. Either side can revoke it.
- **Browser control counts as code execution.** It can open local files and write downloads, so
  browsers only ever run inside the sandbox.
- **No sandbox, by the owner's choice (0.8.3).** **Run jobs without the sandbox** in the worker's settings
  (`noSandbox` in `settings.json`) runs the same helper on the PC itself, as its owner. Only the PC can turn
  it on, unless its owner also turns on **Let Frogg turn the sandbox off** (`remoteSandbox`, off by default). Then a
  person can do it in Frogg, from the worker's dialog. The worker checks that itself. Turning the sandbox on again
  from Frogg needs no permission. It is off by default, the worker's status says "no sandbox", and Frogg shows it
  on the computer's row. See [Without the sandbox](#without-the-sandbox).
- **Limits and job types (after 0.8.11).** People in Frogg can change a worker's limits, and whether it takes builds
  and CI jobs, from the worker's dialog. Pairing is all it takes. The worker keeps each value within its range and logs
  each change. The sandbox switches and updates only change on the PC, but for what **Let Frogg turn the sandbox off**
  allows.
- **Log:** the PC keeps a local record of every job, and the tray has **Pause** and **Disconnect**.
- **Updates:** signed, and never pushed by the daemon: the worker gets them itself, see [Releases](#releases).
- **CI:** no pull request jobs. One-job runner registrations. CI caches and sandboxes are separate
  from agent jobs, so an agent can't tamper with a release build.

### Without the sandbox

Jobs in Windows Sandbox ran several times slower than on the PC itself, so its owner can turn the sandbox off.
Then:

- Browsers, builds and CI jobs run as the owner. They can read and change all the owner can, and use the PC's
  network directly. The proxy variables are still set for CI jobs, but nothing makes a job use them, and the
  PC's own proxy settings are left alone.
- CI jobs are no longer apart from agent jobs: an agent's job can change the tools kept between jobs, or leave
  something running. Don't build releases on such a PC unless every agent on the host is trusted.
- A job object takes the sandbox's place for ending things: all the helper starts is in it, and Windows ends
  it when the worker stops the helper, quits or crashes. The jobs' folder (`work` in the settings folder) is
  emptied then, and before each CI job.
- CPU use is counted in cycles per process, since 0.8.10. On the first real PC (2026-12-31, a trimmed Windows 11) the
  usual times, and Task Manager's counters, saw one core of eight under load. The PC then looked idle when it was
  busy, and a build looked like someone else's work.
- Jobs keep a home and temp folder of their own in `work`, so they don't write to the owner's profile unless
  they mean to.
- Changing the setting ends running jobs and reconnects, so that Frogg hears which way it is.

On Linux (after 0.8.11) jobs keep the systemd scope of the sandbox, without Bubblewrap: the limits for CPU, memory and
processes hold, and all a job started ends with it. `frogg-worker --sandbox off` does it on a PC without a screen, and
`--remote-sandbox on` lets Frogg do it.

Code: `host` in `src/bin/frogg-worker/sandbox.rs`, and `guest` in `linux.rs`. Tested on Linux through the development build, which runs
the same way. On a real PC a CI job started and ran, but none has finished yet.

## Phases

1. **Prove the Windows sandbox.** Answer the open questions below with a throwaway build.
2. **Browser jobs on Windows.** Tests stay on the daemon and the browser runs on the PC, matched to
   the project's Playwright version. Tests comparing Linux screenshots stay on Linux.
3. **Linux worker**, with the same browser jobs.
4. **Build jobs.** Send the commit plus uncommitted changes, build, return artifacts. Caches are
   kept per project.
5. **CI runner.** Registers only while idle; hosted runners otherwise. `rust-client.yml` can already
   select a self-hosted Windows runner by name.
6. **macOS worker**, mainly for Mac and iOS builds.

## What is built

`plugins/workers` (`frogg.workers`): approval popups, the Workers panel (with bars for CPU, graphics card, memory and disk, and a line of the jobs sent in the last 24 hours that tells the time and count where you point, `src/history.ts`; a click opens a worker with its running and past jobs (`src/jobs.ts`), their source, and what this host gives it), the download and pairing
link, settings, and a `browser_worker` agent tool. It runs the hub below. The popups use `ctx.ui.setNotice`, added
to the plugin API for this.

`apps/compute-worker`, one crate with three programs:

- `frogg-worker`: runs on the PC. A tray icon that opens a status window (live CPU, limits, activity, pause,
  pairing, settings, job log, start with Windows) on left or right click. A plain menu stands in if the window can't open. Limits, idle and fullscreen detection, sandbox control.
- `frogg-worker-guest`: runs in the sandbox, starts Playwright's server.
- `frogg-workers-hub`: runs beside the daemon. Workers dial in on port 6970; Playwright connects to
  `ws://127.0.0.1:6971/`. It also serves the worker download, over plain
  HTTP with the checksum shown in Frogg.

How it fits together:

- **Encrypted link:** Noise XK. The pairing link carries the hub's key, and the hub's owner approves
  the code the PC shows.
- **Over the internet:** an address with port 443 means HTTPS. The worker then opens a WebSocket at `/worker` and the same
  Noise link runs inside, so tunnels and reverse proxies can carry it (`src/ws.rs`). TLS isn't trusted with anything.
- **Sandbox channel:** two ring files created by the sandbox, one writer each, with sequence numbers and
  checksums. The PC refuses links in their place.
- **Dev servers:** Playwright's `exposeNetwork: "<loopback>"` carries the page's requests over the
  same connection, so the sandbox needs no network.
- **Usage bars:** the worker sends the PC's CPU, GPU, memory and disk use every 5 s, if both ends know `usage`. The plugin refreshes the
  panel for them only while someone has it open.
- **CPU:** a job object caps it inside the sandbox. The PC measures the sandbox from outside and stops
  it after 10 s over the limit.

- **Playwright versions:** client and server have to match, so the worker brings 1.63 and 1.66, each with its server and
  Chromium. The hub reads the client's version from its request and answers 428 when no worker has it, before a
  sandbox starts. The guest reads it again to pick the server.
- **Agents' browsers:** the plugin sets `NODE_OPTIONS` and `FROGG_BROWSER_URL` for agents through `ctx.providers.setEnvironment`.
  An agent gets it when its process starts, never while it works, because Claude would restart and lose its background work.
  Agents a plugin created are left out: Protofrogg's guard is a Node hook, and must not depend on this file.

Test with `node apps/compute-worker/scripts/browser-test.mjs`, and `addon-test.mjs` there for unchanged scripts.

## Publishing the plugin

- **Source:** `plugins/workers` here. frogg-plugins holds a pinned commit and a copy of the manifest, which its build
  compares, and runs `plugins/workers/scripts/package.sh`.
- **The worker isn't in the package**, since hosts refuse plugins over 50 MB. The plugin reads Frogg Worker's
  signed feed (see [Releases](#releases)) and gets the current package when a person asks. A new worker needs no
  new plugin.
- **Only Linux x64 hosts** can run it. The plugin index can't say so, so the description does, and the plugin's pages do.

## Pairing with a code

Since worker 0.8.8 and plugin 0.9.0. **Get a pairing code** under Install shows this host's address and eight letters and
digits, such as `K7QF-2M9P`. They are typed in Frogg Worker's window, or `frogg-worker --pair <address> <code>`. The
code stands for the long link and the approval, since a person made it. The link still works.

- **SPAKE2** (`src/pairing.rs`): the code itself is never sent, and someone listening or in the middle can't find it out
  afterwards. Each try is one guess in 2^40; a code allows 20, works once and ends after 10 minutes.
- Both ends then swap their long-term keys, each proved with the code. The worker keeps the same link it would have been given.
- **Only a person** can make or see one: the plugin refuses agents' tools. As with approvals, that is no hard barrier.
- **Address without a port:** a name with dots is tried on 443 (a tunnel) and then 6970, others on 6970.

## Installing from Frogg

The desktop app on Windows, and on Linux x64, has an **Install on this PC** button in the plugin's **Add a computer** panel.
It asks once, then downloads, checks, installs, starts and pairs the worker. The PC still has to be
approved in Frogg. Browsers and other systems show the download text as before.

The host and its agents are treated as hostile here. What keeps them from running code on the PC:

- **They choose nothing but the pairing link.** The app's command takes only that, checks its exact
  form and passes it to the worker as one argument, without a shell.
- **A native dialog asks first.** It names the host's address, and Cancel is the default. Web content
  can't press it. The button is the app's own; it shows only for the plugin id `frogg.workers`, but
  a host can claim that id, so nothing relies on it.
- **The package is the one Frogg Worker's feed names**, at addresses built into the app. The feed and the
  package must each carry a signature by the key that signs app updates, covering their file names, and the
  package must have the size and SHA-256 the feed gives. A worker older than one this PC has or runs is
  refused. A PC that never had a worker would take an old feed if GitHub served one, since the app pins no
  version.
- **Checked before use:** the package stays in memory until its signature passes. Only
  `frogg-worker.exe` (on Linux `frogg-worker` and `install.sh`) and `runtime/` are unpacked, and any other path, link or repeated name stops it.
- **A newer worker is never replaced** by an older one. It is only paired.
- **No admin on Windows.** It goes to `%LOCALAPPDATA%\Programs\Frogg Worker`, a folder only the user, the system and
  administrators can reach. Settings in `%LOCALAPPDATA%\FroggWorker` stay.

On Linux the package goes to a private folder, and the app runs the `install.sh` in it as the person would, so
both ways end the same: `~/.local/lib/frogg-worker` and a systemd user service. Its `sudo` steps ask through the
desktop (`pkexec`), one password each, and the app's question names them first. The app shows the code to compare
in Frogg.

A worker installed this way is asked to quit before it is replaced, and ended if it doesn't. One
running from another folder is left alone and takes over the new pairing.

`frogg-worker.exe` takes `--pair <link>` and `--quit`. If a worker is already running, it hands the request
over through a file in the settings folder, which the sandbox can't reach.

Since 0.8.1 a newer copy takes over from an older one: it asks it to quit, waits until it is gone, and starts with
Windows in its place if the old one did. Before, it only said "already running", and the old version carried on.

The app installs the worker the feed names, see [Releases](#releases), not one tied to the app's own version.

## Releases

Frogg Worker is released apart from Frogg, since 0.8.3. Neither needs a release of the other.

- **Version:** the one in `apps/compute-worker/Cargo.toml`. A release is the tag `worker-v<version>`.
- **Pipeline:** `worker-release.yml`. It runs when that version changes on `frogg-next`, or by hand with
  `gh workflow run worker-release.yml --ref frogg-next` (a push marked `[skip ci]` needs that). It tests, builds
  and signs a package per system (`worker-package.yml`), publishes them on the release `worker-v<version>`, then
  writes the feed. A version that is already released releases nothing; one older than the feed's is refused.
- **Feed:** `frogg-worker.json` and `frogg-worker.json.sig` on the release `worker-feed`, at a fixed address. It
  names the current version and, per system (`windows-x64`, ...), the package's file, address, SHA-256, size and
  signature. `scripts/ci/worker-feed.mjs` writes it. Both it and each package are signed with the key that signs
  Frogg's updates, under their own file names.
- **Who reads it, each checking the signature and refusing an older version than it has:**
  - the worker itself (`src/bin/frogg-worker/update.rs`): every 6 hours it gets a newer version into
    `versions/<version>` beside its settings and starts it once no job runs; that copy takes over. **Update
    automatically** in its settings turns this off. **Update** beside a worker in Frogg has it look at once (since 0.8.8).
    Frogg only says when: what is taken is still only what the feed's key signed, and nothing if its owner turned it off. It uses the system's `curl` and `tar` or `unzip`, and trusts
    them with nothing.
  - the desktop app's **Install on this PC** (`worker_install.rs`);
  - the plugin's Install page (`plugins/workers/src/worker-feed.ts`).
- **The one tie:** `MIN_WORKER` in the hub. An older worker stays listed with "needs Frogg Worker x or newer" and
  gets no work. Raise it when the hub drops something older workers need.
- Neither release is marked "latest", and Frogg's updaters skip tags that aren't `v<version>`.
- Pushes that only touch the worker no longer cut a Frogg release (`paths-ignore` in `frogg-next.yml`).

Node, playwright-core, Chromium and ffmpeg are pinned by checksum in
`.github/actions/package-worker/package.sh`. A new Playwright version means new pins there.

Not yet run: the pipeline itself, and a worker updating itself on a real PC. Workers before 0.8.3 don't update
themselves: install 0.8.3 or newer once, from the app or the plugin's Install page.

Code: `apps/client/src-tauri/src/worker_install.rs` and
`apps/client/ui/src/views/panels/worker_install.rs`. Missing: a Start menu entry and an uninstaller,
and macOS.

## Linux

x64, with systemd and control groups v2: Ubuntu 24.04, Debian 12, Fedora and the like. `install.sh` in the package
installs it for one user, as a systemd user service. `frogg-worker --help` lists its commands.

**Status bar:** an icon (`indicator.rs`, since 0.8.6). It uses StatusNotifierItem over D-Bus, which KDE, Xfce and
Ubuntu's GNOME show; GNOME elsewhere needs the AppIndicator extension. It appears when a status bar does, and a PC
without a desktop has none. A click opens the window the Windows worker has, since 0.8.7. GNOME only opens the menu
at a click, so **Open Frogg Worker** is its first line.

**The window** is a program of its own, `frogg-worker-window` in `runtime` (`apps/compute-worker/window`), so that the
worker itself needs no GTK or WebKit. It shows the same `window.html`. The worker (`panel.rs`) writes its state to
it, a line of JSON a second, and reads what was pressed. It needs WebKitGTK 4.1, which the installer offers to add.

- **What a job sees:** Bubblewrap gives it its own processes, users and a network with only loopback. `/usr` and a few
  named parts of `/etc` are there read-only. The owner's files, `/run`, D-Bus and the screen aren't there at all.
- **What it can use:** a systemd scope limits CPU, memory and processes from outside, where a job can't undo it. The worker
  refuses to run jobs when the system doesn't apply those limits. Running out of memory ends the program that did.
- **The kernel is shared**, which makes this a weaker boundary than Windows Sandbox, a virtual machine. A filter takes away
  the calls most often used to break out (`bpf`, `io_uring`, `userfaultfd`, new namespaces, mounts) and odd sockets.
- **Graphics card:** only its render nodes, not those that control the screen.
- **Disk:** jobs write to `work` in the settings folder, emptied when the sandbox ends. There is no quota: a job can't start
  with under 10 GB free, and is stopped at 4 GB.
- **Ubuntu 23.10 and newer** let only listed programs make sandboxes. The installer asks before it adds an AppArmor rule
  for Bubblewrap, which any other program on the PC can then use too.
- **Someone at the PC:** GNOME says how long there was no input, elsewhere logind says when the desktop calls itself idle. A
  PC with nobody signed in to a desktop is idle. Only games that use GameMode count as fullscreen.
- **Tools:** GitHub's runner, Node and a Rust pack exist for Linux; builds also find what is installed in `/usr`.
- **Updates:** the worker becomes the new version in the same process, since systemd would end one started beside it. At the
  next start, the installed one goes on to the newest in `versions`.
- **No** arm64 package yet.

Code: `linux.rs` and `linux_pc.rs` in `src/bin/frogg-worker`, `linux/install.sh`. Tried on 2026-12-31 in a fresh Ubuntu 24.04
VM: install, pairing, browsers, builds, the limits, and a worker that was killed. **Not yet tried:** a real desktop, a
graphics card, CI jobs, other distributions.

## Build jobs

`frogg-workers-hub run [--in <dir>] [--out <path>] [--toolchain <name>] -- <command>` runs a command in a
PC's sandbox as if it ran here: live output, the command's exit code, only the outputs asked for. Exit
code 75 means no PC ran it, so the caller builds locally. First target: `cargo build`, `clippy` and
`test --no-run` for wasm32.

- **Off until the PC's owner turns it on**, in the status window or with `acceptBuilds` in `settings.json`.
  The worker reads that file for every request and refuses while it is off, whatever the hub says. The hub
  learns only whether builds are accepted now.
- **One build per PC.** CPU, memory and pause rules are the ones for browsers.
- **What is sent:** files git tracks plus new ones. Never ignored files, links, `.git`, or names that look
  like secrets (`.env`, keys, credentials), even if tracked. `run` names what it held back.
- **What the PC sees:** a project ID, the packs' hashes and sizes, and opaque bytes. All unpacking happens in
  the sandbox. The PC passes on the rest.
- **What comes back** is unpacked on the VM only below the requested paths. The archive format can't
  express links, and paths with `..`, absolute paths, `.git` and anything over the size limit are refused.
- **Sandbox per project.** `target` and unpacked crates stay while the sandbox lives (5 minutes without work).
  Another project gets a new sandbox, or is refused while a browser runs. Browsers have no project, so
  one can run beside a build and could touch its cache.
- **Flow control:** each direction has at most 768 KB on the way, about a third of the ring, so transfers
  don't hold up browsers.
- **Cancelling:** `run` closing its connection ends the build, so Ctrl+C and `kill -9` both work.

### Toolchains and crates

The sandbox has no network, so both come from the VM as packs named by their SHA-256.

- **Toolchain:** `scripts/make-toolchain.mjs` packs Rust for `windows-gnu`, which links without Visual Studio,
  plus wasm32. Its `dlltool` is replaced by LLVM's, because the bundled one needs an assembler it lacks.
  Crates that compile C don't build.
- **Crates:** `run` packs the `.crate` files for the toolchain's targets, once per `Cargo.lock`. Only crates.io
  works, not git sources.
- **On the PC** packs are kept unopened in `packs`, checked by hash before each use, 6 GB at most
  (`packCacheMb`), longest unused deleted first. The sandbox gets that folder read-only. A sandbox that is
  already running can't see new files there, so it asks for the pack over the channel.

### Measured on the VM (2026-12-29, no sandbox, busy VM)

- **Packs:** Windows toolchain 239 MB (unpacks to about 1 GB), Linux toolchain 182 MB, the UI's crates 41 to 48 MB. Making the
  Windows one took 2.2 minutes.
- **Transfer:** packs 65 to 240 MB/s, 400 MB of source 1.3 to 4.7 s. During a 400 MB transfer each way, one browser round
  trip took 9.8 ms (median; 40 ms at the 99th percentile), against 3.5 ms (12 ms) alone.
- **UI, release build, Linux toolchain:** 14 minutes, then 2.5 s with nothing changed.
- **UI, release build, Windows guest and toolchain under Wine:** 27.7 minutes, including packs. It needed a copy of
  web-sys with fewer features, because Wine cuts command lines at 32 KB. Real Windows reports an error
  instead, and cargo then uses a file.

### Not tested on real Windows

- The whole chain in Windows Sandbox, its speed there, and whether a CPU limit holds for builds.
- Memory: `rustc` for the UI's last step used over 6 GB under Wine. The sandbox has 6 GB in all by default, so set
  `sandboxMemoryMb` to about 12288 for it.
- The switch in the status window.

Code: `src/session.rs`, `src/pack.rs` and `src/builds/` (shared and guest), `src/bin/frogg-worker/builds.rs`,
`src/bin/frogg-workers-hub/{build,run,sources,crates,toolchain}.rs`. Test with
`node apps/compute-worker/scripts/build-test.mjs <runtime folder>`.

- **Setup on the PC:** the worker turns on Windows Sandbox itself by running Windows' `dism` through the
  administrator prompt, then asks for a restart. All settings are in its window; `settings.json` is only where they
  are kept. With builds or CI jobs on, the sandbox gets 12 GB, or a third of the PC's memory if that is less.
- **Icon:** drawn by `apps/compute-worker/scripts/make-icon.mjs` from the app's gem and the frog.

## CI jobs

Built in 0.4.0. How to use it, and the API's reference: [plugins/workers/README.md](../../plugins/workers/README.md).

- **The core knows no CI system.** A job is one program with a label, variables, tool packs, small files and a time
  limit. Providers send jobs over a local HTTP API; GitHub is the first, and uses nothing else.
- **Off until the PC's owner turns it on** (`acceptCi`), apart from compiling. The worker reads it for every job, whatever the
  hub says, and ends a running job when it goes off.
- **Alone in a new sandbox.** The worker takes down any sandbox before and after a CI job, and refuses browsers and
  builds beside one. A CI job waits until the PC has no other job.
- **Each provider is allowed once by a person.** It has a key of its own and sees only its own jobs. As with computers, an
  agent runs as the same user as the daemon, so this isn't a hard barrier on the host. The PC doesn't rely on it.

### Network

`Networking` stays disabled in the sandbox. A proxy in the guest sends each connection as `Net` frames through the ring
and the link, and the hub makes it. Three things keep it to CI jobs: the guest starts the proxy only for one, the worker drops `Net`
frames unless one runs, and so does the hub.

The hub looks up a name once, checks every address and connects to the one it checked. Exceptions are exact and come only
from the plugin's settings. Each connection has at most 256 KB on the way per direction, and a job 128 connections. Both
ends take frames off the channel at once, so a slow connection delays nothing else.

### GitHub's runner and pull requests

GitHub can hand a one-job runner a different queued job than the one it was made for. So the event is checked before making a
runner, in the sandbox, and through GitHub's API once the job runs. In the sandbox:

- **A failing hook isn't enough.** Steps with `if: always()` run after it. On a refusal the hook ends the runner's
  worker process, never returns, and the sandbox is ended.
- **A hook that can't start lets everything through**, such as a PowerShell script where scripts are blocked. So it is
  JavaScript, run with the runner's own Node, and the runner starts only after the hook has let a push through and
  refused a pull request in a trial.
- **Actions are downloaded before the hook runs**, but none of their code is run.

The runner's own updates are off, so it stays the version whose checksum was checked.

### Build tools

`plugins/workers/src/catalogue.ts` lists the tools: official downloads that unpack without an installer, pinned by
SHA-256. The **Build tools** page adds them, and `scripts/make-tools.mjs` does the same by hand.

- **Terms first.** Google's for `android`, Microsoft's for `dotnet`. Only a person's answer counts, not an agent's.
- **A job names its tools** as labels in `runs-on`. The runner is registered with them.
- **Left out for now:** the Visual Studio compiler and Windows SDK (Microsoft's terms need a Visual Studio licence for many
  users, and the files come as installers), Flutter (1.9 GB, and its Git folder doesn't survive packing), PHP (needs the
  Visual C++ runtime), Ruby (installer only), CUDA, Unity and Unreal Engine (installers or accounts).
- **Can't work:** Xcode (Mac only), Docker and the Android emulator (no virtualisation in the sandbox).

### Decisions

- **No suspending on a short pause.** Windows Sandbox can't be suspended with `wsb`. Freezing only the job from inside would keep its
  memory in use, could be undone by the job, and long enough would lose the connections it needs. A pause ends the job.
- **The PC keeps 6 GB of packs**, not 3, on new installations. A PC set up before 0.4 keeps 3 GB, which still holds
  one of each pack. It is in the window's settings.
- **A job turned down before its program started** goes to another PC, three times at most.

### Checked

`scripts/ci-test.mjs`, `github-test.mjs` and `plugin-test.mjs` in `apps/compute-worker`, on Linux without a sandbox:

- Every refusal above, wiping, cancelling, both limits, and secrets missing from logs and files. Old hubs and old workers with new
  ones: they stay connected and compile, without CI.
- GitHub's real runner (Linux build) against a mock of GitHub: it ran a push job through the proxy, and no step of a pull request
  handed out in its place, not even one with `always()`.
- The Windows guest under Wine: Git with Bash, Node, Java, the runner's binary, and the Android pack, whose NDK built an ARM64
  program. Unpacking `android` and starting took 67 s there.
- 129 MB through the proxy in 1.2 s, all on the VM.

**First real GitHub job (2026-12-30, Windows Sandbox, 8 CPUs, 12 GB):** Frogg Next's Android APK, all four ABIs, debug-signed, with
nothing cached. 15 min 50 s for the job, 15 min 13 s of it the build; `ubuntu-latest` with its caches took 15 min 17 s that day. Workflow:
branch `ci/android-worker-trial`. What it took:

- Windows looks up certificate revocation without the proxy, so Git and Cargo fail by default: `http.sslBackend openssl` with Git's
  own CA bundle, and `CARGO_HTTP_CHECK_REVOKE=false`. The worker should set these itself.
- Git has no `unzip`; Windows' `tar.exe` unpacks zips.
- The Rust pack linked programs that crashed at start. Fixed in `make-toolchain.mjs`; packs made before need making again.

**Not checked:** the example for Jenkins, and the offer below with a real worker.

### GitHub's machines when no worker is free

A job's `runs-on` can't change once it is queued, so a small job chooses first: `.github/actions/frogg-worker-or`. It can't ask this
host, and its token can't list runners. The plugin writes the repository variable `FROGG_WORKERS` instead: the build tools
there are, and when that runs out, 10 minutes ahead. It is written at once when a worker comes or goes, else every 5
minutes, so a host that is gone counts as no worker. Anything unreadable does too.

`vars` in a run keeps its value from the start of the run (seen 2026-12-30: a choice made 8 minutes in found it expired). So the
choosing job comes first, without `needs`.

`rust-client.yml` builds Frogg Next's APK this way, signing included, through `android-apk.yml`: `android-worker` on the PC, and
`android` on GitHub's machine when none was free or the first didn't deliver. The repository
variable `FROGG_NEXT_ANDROID_RUNNER=hosted` turns the PC off for it.

It has to be able to fail. On 2026-12-30 the sandbox on the one PC ended by itself ("ExitCode 1") in three of five such builds,
after 6 to 8 minutes, and with browsers alone. See "Why sandboxes ended" below. GitHub notices about 5 minutes later, and the release takes the APK
whenever it comes, for up to 3 hours.

Left open: a computer that goes away between the choice and the start leaves the job waiting, and two jobs can choose the same one.

### Why sandboxes ended (2026-12-30, fixed in worker and hub 0.8.0)

Windows Sandbox never failed. Our helper inside it quit with code 1, and `wsb exec` passes on only the code, not what a program prints.

- **Reproduced:** a browser client that stopped reading held up the hub's thread for that PC, and so every job there. After 30 s the
  helper took the channel for dead. The PC could also wait for the sandbox while holding the lock its own reader needed.
- **Also fixed, not seen happen:** the PC stopped reading for good, without a word, at the first file error; a Playwright
  server that ended took the sandbox with it; after 60 s of silence nobody looked for a stale copy of the file any more.
- **The rule now:** a thread that empties a channel waits for nothing else. Queues are in `outbox.rs`, and one that
  overflows cuts off only its own job. The helper leaves its reason in the file `why`.
- **Ruled out by measuring on that PC:** memory, file errors (280,000 reads) and stale copies while busy (370,000 comparisons).
- **Open:** which of these ended the Android builds. 0.8.0 will say.

`apps/compute-worker/scripts/stress-test.mjs` fails on 0.7.0.

### Why connections ended (2026-12-30, fixed in worker and hub 0.8.2)

Through a web tunnel, a Windows worker's connection ended after 10 s in which Frogg sent nothing, with every job on it. The
read limit for the first messages was cleared on one copy of the socket and stayed on the copy it reads from: on
Windows each copy has its own. The tests in `ws.rs` keep a connection quiet for longer than the limit, but only fail on
Windows, where CI doesn't run them. The hub pings every 4 s, so older workers stay connected too.

### Why the sandbox channel got stuck (2026-12-31, changed in worker 0.8.5)

From TUNA's `worker.log`: 27 sandboxes ended with "the other side of the sandbox channel stopped reading", up to several an
hour under load. Both sides were alive: about 10 of the sandbox's 12 GB were free, and in some cases its jobs kept using 80% CPU
throughout. Only the channel stood still, for the 120 s after which a side gives up.

- **What the code allowed:** each message and each confirmation was written to the shared folder once. One write that never
  shows up on the other side stopped the channel for good; opening the file again doesn't help then.
- **Now:** a side confirms again every second, and writes messages again that weren't confirmed for 3 s. `worker.log` counts them
  ("messages written again"). Tests in `ring.rs` lose a message and a confirmation; both got stuck before.
- **Not proven:** that lost writes are what happened on that PC. Windows Sandbox can't run in CI. The count will tell.
- **Open:** that PC locked up on 2026-12-30 after 17:26 UTC. Its log just stops, and Windows recorded no crash or cause.

### Offering a worker for CI

`plugins/workers/src/ci-offer.ts`: when a worker that takes CI jobs is connected, Frogg asks whether to use it for the GitHub
repositories of the host's projects. Only those with workflows whose runners the token may manage. One press adds the
repository and allows GitHub.

## Not done yet

- An installer, signing and updates; status bar items for macOS and Linux.
- Several hosts per PC, and CPU, GPU or both for each.
- Approval popups show only for the host selected in the app.
- Resetting the sandbox between projects. For now it is reset when idle, paused or over the limit.
- Playwright versions other than 1.63 and 1.66.
- Choosing the GPU per job, and falling back when WebGL fails.
- Checking on a real PC that the outside check stops a job that lifts its own CPU cap.

First real run (2026-12-29, Windows Sandbox, 50% CPU limit, over the LAN, VM busy): 10.9 screenshots/s with
1 page and 22.7 with 8, against 5.4 and 8.2 on the VM. Round trip 4.6 ms. Cold start 9.1 s.

CPU cap (same PC, 8 busy pages for 40 s): at 20% the sandbox measured 18 to 28% and gave 15 screenshots/s;
at 70% it needed only about 40% and gave 28.
