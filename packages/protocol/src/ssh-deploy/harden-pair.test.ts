import { spawnSync } from "node:child_process";
import { describe, expect, it, vi } from "vitest";
import type { ExecuteScript } from "./execute.js";
import { DeployManager } from "./manager.js";

const HARDEN_OK = `echo FROGG_HARDEN_BEGIN
echo '{"trustLan":false,"applied":"config"}'
echo FROGG_HARDEN_END`;
const HARDEN_FAIL = `echo "lock-down broke" >&2
exit 3`;
const PAIR = `echo FROGG_PAIR_BEGIN
echo '{"code":"ABCD-1234"}'
echo FROGG_PAIR_END`;

/** Runs the script through a real `sh`, as the host would. */
const runSh: ExecuteScript = vi.fn(async (input) => {
  const result = spawnSync("sh", ["-s"], { input: input.script, encoding: "utf8" });
  return { stdout: result.stdout, stderr: result.stderr, code: result.status };
});

function manager(hardenScript: string) {
  const pairParse = vi.fn((stdout: string) => {
    const line = stdout.split("\n").find((entry) => entry.startsWith('{"code"'));
    if (!line) throw new Error("no code");
    return JSON.parse(line) as never;
  });
  const hardenParse = vi.fn((stdout: string) => {
    const lines = stdout.split("\n");
    const json = lines[lines.indexOf("FROGG_HARDEN_BEGIN") + 1];
    return { ...(JSON.parse(json) as object), unsupported: false } as never;
  });
  const m = new DeployManager({
    brand: { envPrefix: "X", daemonPort: 1, releaseBase: "https://example.test/releases" },
    defaultVersion: "1",
    probeScript: "true",
    script: () => "true",
    execute: runSh,
    harden: { script: hardenScript, parse: hardenParse },
    pairCode: { script: PAIR, parse: pairParse },
    createJobId: () => "job",
    emit: () => undefined,
    connectRetryDelaysMs: [],
  });
  return { m, pairParse, hardenParse };
}

describe("lock-down and pairing code in one session", () => {
  it("fetches the pairing code with the lock-down, so the pairing step needs no connection", async () => {
    vi.mocked(runSh).mockClear();
    const { m } = manager(HARDEN_OK);
    await expect(m.harden({ host: "box" })).resolves.toMatchObject({ trustLan: false });
    await expect(m.pairCode({ host: "box" })).resolves.toEqual({ code: "ABCD-1234" });
    expect(runSh).toHaveBeenCalledTimes(1);
  });

  it("never mints a code when the lock-down failed", async () => {
    vi.mocked(runSh).mockClear();
    const { m, pairParse } = manager(HARDEN_FAIL);
    await expect(m.harden({ host: "box" })).rejects.toThrow("lock-down broke");
    expect(pairParse).not.toHaveBeenCalled();
    // The pairing step then runs on its own.
    await m.pairCode({ host: "box" });
    expect(runSh).toHaveBeenCalledTimes(2);
  });

  it("does not hand one host's code to another", async () => {
    vi.mocked(runSh).mockClear();
    const { m } = manager(HARDEN_OK);
    await m.harden({ host: "box" });
    await m.pairCode({ host: "other" });
    expect(runSh).toHaveBeenCalledTimes(2);
  });
});
