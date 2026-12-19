/**
 * Test isolation for service state (#241). Loaded as a vitest setup file by the root
 * config (CLI and other workspaces) and by the server's own setup. Every worker gets a
 * temp HOME, XDG_CONFIG_HOME (so systemd user units and LaunchAgents resolve there) and
 * daemon home, and the FROGG_TEST marker that makes service code refuse to touch the
 * real units or run systemctl --user / launchctl. The real home is recorded so the guard
 * can still recognise the real unit dirs.
 */
import { mkdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";

const ENV_PREFIXES = ["FROGG", "FROGG_NEXT"];

export function isolateServiceEnv(env: NodeJS.ProcessEnv = process.env): string {
  if (env.FROGG_TEST_ISOLATED === "1" && env.FROGG_TEST_ROOT) return env.FROGG_TEST_ROOT;
  const root = path.join(
    os.tmpdir(),
    `frogg-test-${process.pid}-${env.VITEST_WORKER_ID ?? env.VITEST_POOL_ID ?? "0"}`,
  );
  const home = path.join(root, "home");
  const config = path.join(root, "config");
  const daemonHome = path.join(root, "frogg-home");
  for (const dir of [home, config, daemonHome]) mkdirSync(dir, { recursive: true, mode: 0o700 });

  env.FROGG_TEST_REAL_HOME ??= os.homedir();
  if (env.XDG_CONFIG_HOME) env.FROGG_TEST_REAL_XDG_CONFIG_HOME ??= env.XDG_CONFIG_HOME;
  // git keeps the developer's identity; nothing else in HOME is needed by the suites.
  env.GIT_CONFIG_GLOBAL ??= path.join(env.FROGG_TEST_REAL_HOME, ".gitconfig");
  env.HOME = home;
  env.XDG_CONFIG_HOME = config;
  // Unconditional: agents run tests from inside the daemon's own environment, whose
  // *_HOME points at the real daemon home.
  for (const prefix of ENV_PREFIXES) {
    env[`${prefix}_HOME`] = daemonHome;
    delete env[`${prefix}_LISTEN`];
    delete env[`${prefix}_PUBLIC_LISTEN`];
  }
  env.FROGG_TEST = "1";
  env.FROGG_TEST_ROOT = root;
  env.FROGG_TEST_ISOLATED = "1";
  return root;
}

isolateServiceEnv();
