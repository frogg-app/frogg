// Runs inside the sandbox: starts GitHub's runner for one job. Args: the runner's folder.
// The one-time configuration comes in ACTIONS_RUNNER_INPUT_JITCONFIG, which the runner reads and removes.
const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const runner = process.argv[2];
const hook = path.join(__dirname, "hook.js");
const refused = path.join(__dirname, "refused");
const NO_JOB_MS = Number(process.env.FROGG_NO_JOB_MS || 5 * 60_000);
/** Time for the runner to tell GitHub that a refused job failed. */
const REPORT_MS = 10_000;

/** Ends the sandbox, and tells why. */
function stop(why) {
  console.log(`Frogg Worker: ${why}`);
  fs.writeFileSync(process.env.FROGG_JOB_STOP, why);
  setInterval(() => {}, 1000);
}

/** A hook that can't run would let every job through, so no runner starts before it has shown both. */
function hookWorks() {
  const event = path.join(__dirname, "event.json");
  fs.writeFileSync(event, "{}");
  const { ACTIONS_RUNNER_INPUT_JITCONFIG: _, ...rest } = process.env;
  const base = {
    ...rest,
    FROGG_REFUSED: refused,
    FROGG_HOOK_TEST: "1",
    GITHUB_REPOSITORY: process.env.FROGG_GITHUB_REPO,
    GITHUB_EVENT_PATH: event,
  };
  const ask = (name) =>
    spawnSync(process.execPath, [hook], { env: { ...base, GITHUB_EVENT_NAME: name } }).status;
  const works = ask("push") === 0 && !fs.existsSync(refused) && ask("pull_request") === 3;
  const wrote = fs.existsSync(refused);
  fs.rmSync(refused, { force: true });
  return works && wrote;
}

function main() {
  if (!hookWorks()) return stop("the check for pull requests does not work here");
  const program = process.platform === "win32" ? "Runner.Listener.exe" : "Runner.Listener";
  const child = spawn(path.join(runner, "bin", program), ["run"], {
    cwd: runner,
    env: {
      ...process.env,
      ACTIONS_RUNNER_HOOK_JOB_STARTED: hook,
      ACTIONS_RUNNER_RETURN_VERSION_DEPRECATED_EXIT_CODE: "1",
      FROGG_REFUSED: refused,
    },
    stdio: ["ignore", "pipe", "inherit"],
  });
  const began = Date.now();
  let got = false;
  let over = false;
  let refusedAt = 0;
  child.stdout.on("data", (d) => {
    process.stdout.write(d);
    got ||= String(d).includes("Running job");
  });
  const reason = () => `refused the job: ${fs.readFileSync(refused, "utf8")}`;
  const watch = setInterval(() => {
    if (fs.existsSync(refused)) {
      refusedAt ||= Date.now();
      if (Date.now() - refusedAt > REPORT_MS) end(reason());
    } else if (!got && Date.now() - began > NO_JOB_MS) {
      end("no job came");
    }
  }, 100);
  function end(why) {
    if (over) return;
    over = true;
    clearInterval(watch);
    if (why) stop(why);
  }
  child.on("error", (e) => end(`the runner did not start (${e.code})`));
  child.on("close", (code) => {
    if (fs.existsSync(refused)) end(reason());
    else if (code === 7)
      end("GitHub no longer accepts this runner version; make the github-runner pack again");
    else if (code === 3 || code === 4)
      end("the runner wants to update itself; make the github-runner pack again");
    if (over) return;
    end(null);
    process.exit(code ?? 1);
  });
}

main();
