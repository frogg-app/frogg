import { spawn } from "node:child_process";
import { PassThrough } from "node:stream";
import { describe, expect, it } from "vitest";
import { exitCodeFor, runLocalCiRun, type LocalRunClient } from "./run.js";

interface Call {
  kind: "start" | "update";
  input: Record<string, unknown>;
}

function fakeClient(options: { features?: boolean } = {}) {
  const calls: Call[] = [];
  let closed = false;
  const client: LocalRunClient = {
    getLastServerInfoMessage: () => ({ features: { ciLocalRuns: options.features ?? true } }),
    async checkoutCiStartLocalRun(input) {
      calls.push({ kind: "start", input });
      return { runId: "run-1", error: null };
    },
    async checkoutCiUpdateLocalRun(input) {
      calls.push({ kind: "update", input });
      return { error: null };
    },
    async close() {
      closed = true;
    },
  };
  return { client, calls, isClosed: () => closed };
}

function sink() {
  const stream = new PassThrough();
  let text = "";
  stream.on("data", (chunk: Buffer) => (text += chunk.toString()));
  return { stream, text: () => text };
}

const node = process.execPath;
const nodeSpawn = (command: string, args: string[], cwd: string) =>
  spawn(command, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });

describe("ci run", () => {
  it("registers the run, streams its output to the log and mirrors a failing exit code", async () => {
    const { client, calls, isClosed } = fakeClient();
    const out = sink();
    const code = await runLocalCiRun(
      {
        command: [node, "-e", "process.stdout.write('hello\\n'); process.exit(3)"],
        name: "build",
      },
      {
        connect: async () => client,
        spawn: nodeSpawn,
        stdout: out.stream,
        stderr: sink().stream,
        forwardSignals: [],
      },
    );
    expect(code).toBe(3);
    expect(out.text()).toBe("hello\n");
    expect(calls[0]).toMatchObject({ kind: "start", input: { name: "build", pid: process.pid } });
    const log = calls
      .filter((call) => call.kind === "update" && call.input.log)
      .map((call) => call.input.log)
      .join("");
    expect(log).toBe("hello\n");
    expect(calls.at(-1)).toMatchObject({
      kind: "update",
      input: { runId: "run-1", status: "failure", exitCode: 3 },
    });
    expect(isClosed()).toBe(true);
  });

  it("records success", async () => {
    const { client, calls } = fakeClient();
    const code = await runLocalCiRun(
      { command: [node, "-e", "0"] },
      {
        connect: async () => client,
        spawn: nodeSpawn,
        stdout: sink().stream,
        stderr: sink().stream,
        forwardSignals: [],
      },
    );
    expect(code).toBe(0);
    expect(calls.at(-1)?.input).toMatchObject({ status: "success", exitCode: 0 });
  });

  it("still runs the command when the daemon is unreachable", async () => {
    const err = sink();
    const code = await runLocalCiRun(
      { command: [node, "-e", "process.exit(5)"] },
      {
        connect: async () => {
          throw new Error("ECONNREFUSED");
        },
        spawn: nodeSpawn,
        stdout: sink().stream,
        stderr: err.stream,
        forwardSignals: [],
      },
    );
    expect(code).toBe(5);
    expect(err.text()).toContain("Running unrecorded");
  });

  it("does not register with a daemon that lacks local runs", async () => {
    const { client, calls } = fakeClient({ features: false });
    const code = await runLocalCiRun(
      { command: [node, "-e", "0"] },
      {
        connect: async () => client,
        spawn: nodeSpawn,
        stdout: sink().stream,
        stderr: sink().stream,
        forwardSignals: [],
      },
    );
    expect(code).toBe(0);
    expect(calls).toEqual([]);
  });

  it("reports a command that cannot start as 127 and records it as failed", async () => {
    const { client, calls } = fakeClient();
    const code = await runLocalCiRun(
      { command: ["definitely-not-a-command-xyz"] },
      {
        connect: async () => client,
        spawn: nodeSpawn,
        stdout: sink().stream,
        stderr: sink().stream,
        forwardSignals: [],
      },
    );
    expect(code).toBe(127);
    expect(calls.at(-1)?.input).toMatchObject({ status: "failure", exitCode: 127 });
  });

  it("maps signals to 128 + n", () => {
    expect(exitCodeFor(null, "SIGINT")).toBe(130);
    expect(exitCodeFor(0, null)).toBe(0);
  });
});
