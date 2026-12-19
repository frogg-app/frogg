import path from "node:path";

/**
 * Test-run guard for service management (#241). Mirrors the CLI's `unit-guard.ts`:
 * under a test run nothing here may drive the account's real service manager or
 * hand a service install to a real process. Fails loudly.
 */
export function isUnderTest(env: NodeJS.ProcessEnv = process.env): boolean {
  return Boolean(env.VITEST) || env.NODE_ENV === "test" || env.FROGG_TEST === "1";
}

const SERVICE_MANAGERS = new Set(["systemctl", "launchctl", "systemd-run", "loginctl"]);

export function assertServiceCommandAllowed(
  program: string,
  args: readonly string[] = [],
  env: NodeJS.ProcessEnv = process.env,
): void {
  if (!isUnderTest(env)) return;
  const name = path.basename(program).replace(/\.exe$/i, "");
  if (SERVICE_MANAGERS.has(name)) {
    throw new Error(
      `Refusing to run ${[name, ...args].join(" ")} under test: inject a fake runner instead`,
    );
  }
}

/** Under test, refuses to start a real service install hand-off of any kind. */
export function assertServiceHandoffAllowed(
  program: string,
  env: NodeJS.ProcessEnv = process.env,
): void {
  if (!isUnderTest(env)) return;
  throw new Error(
    `Refusing to spawn ${program} for a service install under test: inject spawnDetached`,
  );
}
