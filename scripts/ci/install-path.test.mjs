import { createServer } from "node:http";
import { promisify } from "node:util";
import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import {
  mkdtempSync,
  mkdirSync,
  writeFileSync,
  readFileSync,
  existsSync,
  rmSync,
  symlinkSync,
} from "node:fs";
import { networkInterfaces, tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";

const installer = path.resolve("deploy/install.sh");

function fixture(t, shell = "bash", overrides = {}) {
  const home = mkdtempSync(path.join(tmpdir(), "frogg-path-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const bundle = path.join(home, "bundle");
  mkdirSync(path.join(bundle, "bin"), { recursive: true });
  for (const name of ["frogg", "frogg"]) {
    writeFileSync(path.join(bundle, "bin", name), "#!/bin/sh\necho installed-cli\n", {
      mode: 0o755,
    });
  }
  writeFileSync(
    path.join(bundle, "manifest.json"),
    JSON.stringify({
      version: "0.0.1",
      platform: process.platform === "darwin" ? "darwin" : "linux",
      arch: process.arch,
    }),
  );
  mkdirSync(path.join(bundle, "node/bin"), { recursive: true });
  symlinkSync(process.execPath, path.join(bundle, "node/bin/node"));
  const archive = path.join(home, "bundle.tar.gz");
  execFileSync("tar", ["-czf", archive, "-C", home, "bundle"]);
  const env = {
    ...process.env,
    HOME: home,
    SHELL: `/bin/${shell}`,
    PATH: "/usr/bin:/bin",
    ZDOTDIR: "",
    XDG_CONFIG_HOME: "",
    FROGG_INSTALL_DIR: path.join(home, "install"),
    FROGG_BIN_DIR: path.join(home, "bin space's $literal `text` \\dir"),
    FROGG_BUNDLE_FILE: archive,
    FROGG_NO_SERVICE: "1",
    FROGG_NO_MODIFY_PATH: "0",
    ...overrides,
  };
  return { home, env, run: () => execFileSync("bash", [installer], { env, encoding: "utf8" }) };
}

test("Bash install exposes CLI in new shells and preserves profiles on rerun", (t) => {
  const f = fixture(t);
  writeFileSync(path.join(f.home, ".bash_profile"), "# existing settings\n");
  f.run();
  const profile = readFileSync(path.join(f.home, ".bash_profile"), "utf8");
  assert.ok(profile.startsWith("# existing settings\n"));
  assert.equal(existsSync(path.join(f.home, ".profile")), false);
  f.run();
  assert.equal(readFileSync(path.join(f.home, ".bash_profile"), "utf8"), profile);
  for (const file of [".bashrc", ".bash_profile"]) {
    const output = execFileSync(
      "bash",
      [
        "--noprofile",
        "--norc",
        "-c",
        '. "$HOME/$1"; frogg; . "$HOME/$1"; printf "%s" "$PATH"',
        "bash",
        file,
      ],
      { env: f.env, encoding: "utf8" },
    );
    assert.equal(output, `installed-cli\n${f.env.FROGG_BIN_DIR}:/usr/bin:/bin`);
  }
});

test("Bash creates a login profile and prints a usable current-shell command", (t) => {
  const f = fixture(t);
  const output = f.run();
  assert.ok(existsSync(path.join(f.home, ".profile")));
  const command = output.split("\n").find((line) => line.startsWith("[frogg]   export PATH="));
  assert.ok(command);
  assert.equal(
    execFileSync("bash", ["-c", `${command.slice(8)}; frogg`], { env: f.env, encoding: "utf8" }),
    "installed-cli\n",
  );
});

test("Zsh honors ZDOTDIR", (t) => {
  const f = fixture(t, "zsh");
  f.env.ZDOTDIR = path.join(f.home, "zsh");
  f.run();
  for (const file of [".zshrc", ".zprofile"]) assert.ok(existsSync(path.join(f.env.ZDOTDIR, file)));
});

test("Fish honors XDG_CONFIG_HOME and does not duplicate configuration", (t) => {
  const f = fixture(t, "fish");
  f.env.XDG_CONFIG_HOME = path.join(f.home, "config");
  f.run();
  const file = path.join(f.env.XDG_CONFIG_HOME, "fish/config.fish");
  const config = readFileSync(file, "utf8");
  assert.match(config, /contains -- .*; or set -gx PATH/);
  f.run();
  assert.equal(readFileSync(file, "utf8"), config);
});

test("the native installer listens on every network interface and starts without systemd", async (t) => {
  const f = fixture(t, "bash", { FROGG_NO_SERVICE: "0" });
  const shimDir = path.join(f.home, "shim");
  mkdirSync(shimDir);
  writeFileSync(path.join(shimDir, "systemctl"), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  f.env.PATH = `${shimDir}:/usr/bin:/bin`;
  const service = await daemonFixture(t);
  f.env.FROGG_LISTEN = `0.0.0.0:${service.port}`;
  const { stdout: output } = await promisify(execFile)("bash", [installer], { env: f.env });
  const unit = readFileSync(path.join(f.home, ".config/systemd/user/frogg-daemon.service"), "utf8");
  assert.ok(unit.includes(`Environment=FROGG_LISTEN=0.0.0.0:${service.port}`));
  assert.ok(!unit.includes("WEB_UI_ENABLED"));
  assert.match(output, /web client: +off/);
  const addresses = Object.values(networkInterfaces())
    .flat()
    .filter((entry) => !entry.internal && entry.family === "IPv4");
  for (const { address } of addresses) {
    assert.ok(output.includes(`daemon address: ${address}:${service.port}`));
  }
  assert.ok(!output.includes("<this-hosts-network-address>"));
  assert.match(output, /verified running daemon 0.0.1/);
  assert.match(output, /started the daemon for this login/);
});

for (const shell of ["bash", "fish", "unknown"]) {
  test(`${shell}: opt-out leaves startup files untouched`, (t) => {
    const f = fixture(t, shell, { FROGG_NO_MODIFY_PATH: "1" });
    assert.match(f.run(), /to use frogg in this terminal, run:/);
    for (const file of [".bashrc", ".profile", ".config"])
      assert.equal(existsSync(path.join(f.home, file)), false);
  });
}

async function daemonFixture(t, version = "0.0.1", health = "ok") {
  const server = createServer((request, response) => {
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify(
        request.url === "/api/identity" ? { version, product: "frogg" } : { status: health },
      ),
    );
  });
  await new Promise((resolve) => server.listen(0, "0.0.0.0", resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  return { port: server.address().port };
}

for (const [version, health, expected] of [
  ["0.3.1", "ok", /daemon reports version 0.3.1, expected 0.0.1/],
  ["0.0.1", "failed", /daemon health check did not report ok/],
]) {
  test(`installer refuses success for daemon ${version} with health ${health}`, async (t) => {
    const service = await daemonFixture(t, version, health);
    const f = fixture(t, "bash", {
      FROGG_NO_SERVICE: "0",
      // Long enough for a busy runner to answer once.
      FROGG_HEALTH_TIMEOUT: "2",
      FROGG_LISTEN: `0.0.0.0:${service.port}`,
    });
    const shimDir = path.join(f.home, "shim");
    mkdirSync(shimDir);
    writeFileSync(path.join(shimDir, "systemctl"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    f.env.PATH = `${shimDir}:/usr/bin:/bin`;
    await assert.rejects(promisify(execFile)("bash", [installer], { env: f.env }), (error) => {
      assert.match(error.stderr, expected);
      assert.doesNotMatch(error.stdout, /verified running daemon|Frogg daemon 0.0.1 installed/);
      return true;
    });
  });
}

test("repeat service installation stops the service and detached owner before activation", async (t) => {
  const service = await daemonFixture(t);
  const f = fixture(t, "bash", { FROGG_NO_SERVICE: "0", FROGG_LISTEN: `0.0.0.0:${service.port}` });
  const shimDir = path.join(f.home, "shim");
  mkdirSync(shimDir);
  f.env.FROGG_TEST_COMMAND_LOG = path.join(f.home, "commands");
  writeFileSync(
    path.join(shimDir, "systemctl"),
    '#!/bin/sh\nprintf "systemctl %s\\n" "$*" >> "$FROGG_TEST_COMMAND_LOG"\n',
    { mode: 0o755 },
  );
  f.env.PATH = `${shimDir}:/usr/bin:/bin`;
  // Stage the bundle without starting a real host service.
  execFileSync("bash", [installer], { env: { ...f.env, FROGG_NO_SERVICE: "1" } });
  writeFileSync(
    path.join(f.env.FROGG_INSTALL_DIR, "current/bin/frogg"),
    '#!/bin/sh\nprintf "frogg %s\\n" "$*" >> "$FROGG_TEST_COMMAND_LOG"\n',
    { mode: 0o755 },
  );
  await promisify(execFile)("bash", [installer], { env: f.env });
  assert.equal(
    readFileSync(f.env.FROGG_TEST_COMMAND_LOG, "utf8"),
    [
      "systemctl --user daemon-reload",
      "systemctl --user enable frogg-daemon",
      "systemctl --user is-active --quiet frogg-daemon",
      // Asks a daemon from before 1.8.0-next.40 to stop by itself first (graceful_stop_script).
      "systemctl --user show frogg-daemon.service --property=MainPID --value",
      "systemctl --user stop frogg-daemon",
      `frogg daemon stop --home ${f.home}/.frogg`,
      "systemctl --user start frogg-daemon",
      "",
    ].join("\n"),
  );
});

test("an installer running inside the daemon cgroup hands the restart to a transient unit", async (t) => {
  // Reproduces the upgrade that left a host with no daemon: the installer ran
  // in a terminal the daemon hosts, so `systemctl stop` killed the installer
  // and the `systemctl start` that should have followed never ran.
  const service = await daemonFixture(t);
  const f = fixture(t, "bash", { FROGG_NO_SERVICE: "0", FROGG_LISTEN: `0.0.0.0:${service.port}` });
  const shimDir = path.join(f.home, "shim");
  mkdirSync(shimDir);
  f.env.FROGG_TEST_COMMAND_LOG = path.join(f.home, "commands");
  f.env.FROGG_CGROUP_FILE = path.join(f.home, "cgroup");
  writeFileSync(
    f.env.FROGG_CGROUP_FILE,
    "0::/user.slice/user-1000.slice/user@1000.service/app.slice/frogg-daemon.service\n",
  );
  for (const name of ["systemctl", "systemd-run"]) {
    writeFileSync(
      path.join(shimDir, name),
      `#!/bin/sh\nprintf "${name} %s\\n" "$*" >> "$FROGG_TEST_COMMAND_LOG"\n`,
      { mode: 0o755 },
    );
  }
  f.env.PATH = `${shimDir}:/usr/bin:/bin`;
  const { stdout } = await promisify(execFile)("bash", [installer], { env: f.env });
  const log = readFileSync(f.env.FROGG_TEST_COMMAND_LOG, "utf8");
  const commands = log.split("\n");
  // The script it hands over runs over several lines.
  const handoff = log.slice(log.indexOf("systemd-run"));
  assert.match(handoff, /^systemd-run/, `expected a systemd-run hand-off, got:\n${log}`);
  assert.match(handoff, /--unit=frogg-daemon-install-\d+/);
  assert.match(handoff, /systemctl --user stop 'frogg-daemon'/);
  assert.match(handoff, /systemctl --user start 'frogg-daemon'/);
  // The stop happens in the transient unit, never in this process.
  assert.ok(!commands.some((line) => line === "systemctl --user stop frogg-daemon"));
  assert.match(stdout, /handing the restart to a transient unit/);
  // Nothing to verify from a shell that is about to be killed.
  assert.doesNotMatch(stdout, /verified running daemon/);
});

test("a refused systemd-run falls back to an inline restart", async (t) => {
  const service = await daemonFixture(t);
  const f = fixture(t, "bash", { FROGG_NO_SERVICE: "0", FROGG_LISTEN: `0.0.0.0:${service.port}` });
  const shimDir = path.join(f.home, "shim");
  mkdirSync(shimDir);
  f.env.FROGG_TEST_COMMAND_LOG = path.join(f.home, "commands");
  f.env.FROGG_CGROUP_FILE = path.join(f.home, "cgroup");
  writeFileSync(f.env.FROGG_CGROUP_FILE, "0::/app.slice/frogg-daemon.service\n");
  writeFileSync(
    path.join(shimDir, "systemctl"),
    '#!/bin/sh\nprintf "systemctl %s\\n" "$*" >> "$FROGG_TEST_COMMAND_LOG"\n',
    { mode: 0o755 },
  );
  // Refused, as it is for a user session with no systemd (or no permission).
  writeFileSync(path.join(shimDir, "systemd-run"), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  f.env.PATH = `${shimDir}:/usr/bin:/bin`;
  const { stdout } = await promisify(execFile)("bash", [installer], { env: f.env });
  assert.match(stdout, /systemd-run was refused; restarting inline/);
  assert.match(stdout, /started frogg-daemon/);
  const commands = readFileSync(f.env.FROGG_TEST_COMMAND_LOG, "utf8");
  assert.match(commands, /systemctl --user start frogg-daemon/);
});

// Prereleases install the same daemon into the same home: by exact version or the beta channel.
test("the installer resolves a prerelease daemon by channel or exact version", async (t) => {
  let releases = JSON.stringify([
    { tag_name: "v1.6.14-beta.2", prerelease: true },
    { tag_name: "v1.6.14-beta.10", prerelease: true },
    { tag_name: "v1.6.13", prerelease: false },
  ]);
  const run = async (overrides) => {
    const f = fixture(t, "bash", { FROGG_BUNDLE_FILE: "", ...overrides });
    const shimDir = path.join(f.home, "shim");
    mkdirSync(shimDir);
    writeFileSync(path.join(f.home, "releases.json"), releases);
    // The releases API answers; every download fails, so the error names the resolved URL.
    writeFileSync(
      path.join(shimDir, "curl"),
      `#!/bin/sh\ncase "$*" in *api.github.com*) cat "${path.join(f.home, "releases.json")}" ;; *) exit 22 ;; esac\n`,
      { mode: 0o755 },
    );
    f.env.PATH = `${shimDir}:/usr/bin:/bin`;
    return promisify(execFile)("bash", [installer], { env: f.env }).then(
      () => assert.fail("expected the download to fail"),
      (error) => error.stderr,
    );
  };
  assert.match(
    await run({ FROGG_CHANNEL: "beta" }),
    /download failed: .*\/download\/v1\.6\.14-beta\.10\/frogg-1\.6\.14-beta\.10-/i,
  );
  assert.match(
    await run({ FROGG_VERSION: "v1.6.14-beta.2" }),
    /download failed: .*\/download\/v1\.6\.14-beta\.2\/frogg-1\.6\.14-beta\.2-/i,
  );
  assert.match(await run({ FROGG_CHANNEL: "nightly" }), /CHANNEL must be stable, beta or next/);
  // A stable release newer than every prerelease is the beta channel's newest too.
  releases = JSON.stringify([
    { tag_name: "v1.6.14-beta.10", prerelease: true },
    { tag_name: "v1.6.14", prerelease: false },
  ]);
  assert.match(
    await run({ FROGG_CHANNEL: "beta" }),
    /download failed: .*\/download\/v1\.6\.14\/frogg-1\.6\.14-/i,
  );
});
