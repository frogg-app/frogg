import { spawn, type ChildProcess } from "node:child_process";
import { hostname } from "node:os";
import { afterEach, describe, expect, test } from "vitest";
import {
  isLockOwnerAlive,
  lockOwnerFacts,
  systemProcessIdentity,
  type ProcessIdentityReader,
} from "./process-identity.js";

const children: ChildProcess[] = [];

afterEach(() => {
  for (const child of children.splice(0)) child.kill("SIGKILL");
});

/** A live process that is not this one: a PID a reboot could have handed out. */
function liveOtherPid(): number {
  const child = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" });
  children.push(child);
  return child.pid as number;
}

const linux: ProcessIdentityReader = { bootId: () => "boot-now", processStart: () => null };
const darwin: ProcessIdentityReader = {
  bootId: () => null,
  processStart: () => "Wed Nov 12 09:00:00 2026",
};
const neither: ProcessIdentityReader = { bootId: () => null, processStart: () => null };

describe("lockOwnerFacts", () => {
  test("records the boot id where there is one, else the process start time, else nothing", () => {
    expect(lockOwnerFacts(1, linux)).toEqual({ bootId: "boot-now" });
    expect(lockOwnerFacts(1, darwin)).toEqual({ processStart: "Wed Nov 12 09:00:00 2026" });
    expect(lockOwnerFacts(1, neither)).toEqual({});
  });
});

describe("isLockOwnerAlive", () => {
  test("a dead PID is gone", () => {
    expect(isLockOwnerAlive({ pid: 999_999 }, linux)).toBe(false);
  });

  test("Linux: a live PID from an earlier boot is gone; from this boot it is the owner", () => {
    const pid = liveOtherPid();
    expect(isLockOwnerAlive({ pid, bootId: "boot-before" }, linux)).toBe(false);
    expect(isLockOwnerAlive({ pid, bootId: "boot-now" }, linux)).toBe(true);
  });

  test("macOS: a live PID whose process started at another time is gone", () => {
    const pid = liveOtherPid();
    expect(isLockOwnerAlive({ pid, processStart: "Mon Nov 10 08:00:00 2026" }, darwin)).toBe(false);
    expect(isLockOwnerAlive({ pid, processStart: "Wed Nov 12 09:00:00 2026" }, darwin)).toBe(true);
  });

  test("where nothing can be checked, a live PID counts as the owner", () => {
    const pid = liveOtherPid();
    expect(isLockOwnerAlive({ pid, bootId: "boot-before" }, neither)).toBe(true);
    expect(isLockOwnerAlive({ pid, processStart: "Mon Nov 10 08:00:00 2026" }, neither)).toBe(true);
    // A lock written by a build that recorded nothing extra.
    expect(isLockOwnerAlive({ pid }, linux)).toBe(true);
  });

  test("a lock from another host counts as live, even if its PID is free here", () => {
    expect(isLockOwnerAlive({ pid: 999_999, hostname: `${hostname()}-other` }, linux)).toBe(true);
  });

  test.runIf(process.platform === "linux")("reads the kernel boot id on Linux", () => {
    expect(systemProcessIdentity.bootId()).toMatch(/^[0-9a-f-]{36}$/);
  });
});
