// The daemon's built-in skills over the wire: list, switch off and read. Node answers in-process;
// with native agents (`FROGG_RS_NATIVE_AGENTS=1`, parity mode `rust:agents`) the front does.
import { promises as fs } from "node:fs";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

describe("built-in skills over the wire", () => {
  let daemon: TestFroggDaemon;
  let client: DaemonClient;

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({ agentClients: createTestAgentClients() });
    client = new DaemonClient({ url: `ws://127.0.0.1:${daemon.port}/ws`, messageQueueLimit: null });
    await client.connect();
  }, 60_000);

  afterAll(async () => {
    await client?.close().catch(() => undefined);
    await daemon?.close();
  });

  test("list, switch off, read and unknown ids", async () => {
    const listed = await client.listSkills();
    expect(listed.error).toBeNull();
    expect(listed.skills.map((s) => s.id).sort()).toEqual([
      "delegate",
      "project-config",
      "watch-build",
    ]);
    expect(listed.skills.every((s) => s.enabled)).toBe(true);

    const off = await client.setSkillEnabled("delegate", false);
    expect(off.skill).toMatchObject({ id: "delegate", enabled: false });
    const state = JSON.parse(
      await fs.readFile(path.join(daemon.froggHome, "skills.json"), "utf8"),
    ) as unknown;
    expect(state).toEqual({ disabled: ["delegate"] });
    expect((await client.listSkills()).skills.find((s) => s.id === "delegate")?.enabled).toBe(
      false,
    );

    const content = await client.getSkillContent("delegate");
    expect(content.content).toMatch(/^---\nname: delegate\n/);

    expect((await client.setSkillEnabled("nope", true)).error).toBe("Unknown skill: nope");
    expect((await client.getSkillContent("nope")).error).toBe("Unknown skill: nope");
  });
});
