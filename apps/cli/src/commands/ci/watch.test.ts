import { describe, expect, it } from "vitest";
import { describeRun, parseRun, tellingLines, watchRun, type WatchDeps } from "./watch.js";

const OPTIONS = { interval: 30, timeout: 0 };

function run(id: number, over: object = {}) {
  return {
    databaseId: id,
    workflowName: "Build",
    displayTitle: "fix it",
    status: "completed",
    conclusion: "success",
    url: `https://github.com/o/r/actions/runs/${id}`,
    headBranch: "main",
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:12:00Z",
    ...over,
  };
}

/** Answers each `gh` call with the next reply; time moves only while it sleeps. */
function deps(replies: (object | string | Error)[]) {
  const calls: string[] = [];
  let clock = 0;
  const fake: WatchDeps = {
    gh: async (args) => {
      calls.push(args.join(" "));
      const reply = replies.shift();
      if (reply === undefined) throw new Error(`unexpected: gh ${args.join(" ")}`);
      if (reply instanceof Error) throw reply;
      return typeof reply === "string" ? reply : JSON.stringify(reply);
    },
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
  };
  return { fake, calls, left: replies, elapsed: () => clock };
}

describe("ci watch", () => {
  it("takes a run's number or address", () => {
    expect(parseRun("123")).toEqual({ id: "123" });
    expect(parseRun("https://github.com/o/r/actions/runs/9/job/1")).toEqual({
      id: "9",
      repo: "o/r",
    });
    expect(parseRun("https://git.example/o/r/actions/runs/9").repo).toBe("git.example/o/r");
    expect(() => parseRun("main")).toThrow("Not a run");
  });

  it("waits through a run and lost connections, then says it passed", async () => {
    const d = deps([run(7, { status: "queued" }), new Error("connection reset"), run(7)]);
    const [result] = await watchRun("7", { ...OPTIONS, repo: "o/r" }, d.fake);
    expect(d.elapsed()).toBe(60_000);
    expect(d.calls[0]).toContain("run view 7 --repo o/r");
    expect(describeRun(result)).toBe(
      "Build (fix it): passed after 12m\nhttps://github.com/o/r/actions/runs/7",
    );
  });

  it("names the failed job, its step and its errors", async () => {
    const jobs = [
      { databaseId: 1, name: "lint", conclusion: "success" },
      {
        databaseId: 2,
        name: "test",
        conclusion: "failure",
        steps: [
          { name: "Setup", conclusion: "success" },
          { name: "Unit tests", conclusion: "failure" },
        ],
      },
    ];
    const log = "2026-01-01T00:00:01.123Z ok 1\n2026-01-01T00:00:02.1Z not ok 2 - adds\n";
    const d = deps([run(7, { conclusion: "failure" }), { jobs }, log]);
    const [result] = await watchRun("7", OPTIONS, d.fake);
    expect(d.calls[2]).toBe("api repos/{owner}/{repo}/actions/jobs/2/logs");
    expect(result.failed).toEqual([{ job: "test", step: "Unit tests", log: ["not ok 2 - adds"] }]);
    expect(describeRun(result)).toContain("Failed: test / Unit tests\n  not ok 2 - adds");
  });

  it("goes on to the run it starts, and not to an earlier one", async () => {
    const later = { databaseId: 9, createdAt: "2026-01-01T00:12:05Z" };
    const earlier = { databaseId: 5, createdAt: "2025-12-31T00:00:00Z" };
    const d = deps([
      run(7),
      [earlier],
      [{ databaseId: 11, createdAt: "2026-01-02T00:00:00Z" }, later, earlier],
      run(9, { workflowName: "Release" }),
    ]);
    const results = await watchRun("7", { ...OPTIONS, next: "Release" }, d.fake);
    expect(results.map((r) => r.workflow)).toEqual(["Build", "Release"]);
    expect(d.calls[1]).toContain("--workflow Release --branch main");
  });

  it("gives up on a run that is not there, and after the time limit", async () => {
    await expect(watchRun("7", OPTIONS, deps([new Error("HTTP 404")]).fake)).rejects.toThrow("404");
    const slow = deps(Array.from({ length: 9 }, () => run(7, { status: "in_progress" })));
    await expect(watchRun("7", { ...OPTIONS, timeout: 1 }, slow.fake)).rejects.toThrow(
      "Still running after 1 minutes",
    );
  });

  it("keeps the end of a log without recognisable errors", () => {
    const log = ["a", "b", "##[error]Process completed with exit code 1.", "cleaning"].join("\n");
    expect(tellingLines(log, 1)).toEqual(["b"]);
  });
});
