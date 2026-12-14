import { describe, expect, it, vi } from "vitest";
import type { ExecuteScript, ExecutionInput } from "./execute.js";
import { CONNECT_RETRY_HINT, withConnectRetry } from "./connect-retry.js";

const TIMED_OUT = {
  stdout: "",
  stderr: "ssh: connect to host 10.0.0.5 port 22: Connection timed out\n",
  code: 255,
};
const OK = { stdout: "done\n", stderr: "", code: 0 };

function input(extra: Partial<ExecutionInput> = {}): ExecutionInput {
  return {
    target: { host: "box" },
    command: "bash -s",
    script: "true",
    signal: new AbortController().signal,
    timeoutMs: 1000,
    ...extra,
  };
}

function executor(...results: (typeof OK)[]): ExecuteScript {
  const fn = vi.fn();
  for (const result of results) fn.mockResolvedValueOnce(result);
  return fn as unknown as ExecuteScript;
}

describe("withConnectRetry", () => {
  const sleep = vi.fn(async () => undefined);

  it("re-runs a step ssh could not connect for, after a pause, and says so", async () => {
    const execute = executor(TIMED_OUT, OK);
    const lines: string[] = [];
    const result = await withConnectRetry(execute, { delaysMs: [5, 10], sleep })(
      input({ onLine: (_stream, text) => lines.push(text) }),
    );
    expect(result).toEqual(OK);
    expect(execute).toHaveBeenCalledTimes(2);
    expect(sleep).toHaveBeenCalledWith(5, expect.anything());
    expect(lines[0]).toMatch(/retrying/u);
  });

  it("gives up after the last pause and explains a likely rate limit", async () => {
    const execute = executor(TIMED_OUT, TIMED_OUT, TIMED_OUT);
    const result = await withConnectRetry(execute, { delaysMs: [1, 1], sleep })(input());
    expect(execute).toHaveBeenCalledTimes(3);
    expect(result.code).toBe(255);
    expect(result.stderr).toContain(CONNECT_RETRY_HINT);
  });

  it("does not retry once something ran on the host, or an upload", async () => {
    const ran = executor({ stdout: "", stderr: "Permission denied (publickey).", code: 255 });
    await withConnectRetry(ran, { delaysMs: [1], sleep })(input());
    expect(ran).toHaveBeenCalledTimes(1);

    const upload = executor(TIMED_OUT);
    async function* body() {
      yield new Uint8Array([1]);
    }
    await withConnectRetry(upload, { delaysMs: [1], sleep })(input({ body: body() }));
    expect(upload).toHaveBeenCalledTimes(1);
  });
});
