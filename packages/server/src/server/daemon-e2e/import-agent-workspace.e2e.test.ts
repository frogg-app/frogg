import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, test } from "vitest";

import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

// `import_agent_request` places the imported session in the folder's workspace
// (`runInImportWorkspace`), and a failed import leaves no workspace behind.

describe("daemon E2E - import agent workspace", () => {
  let ctx: DaemonTestContext;
  let cwd: string;

  beforeEach(async () => {
    ctx = await createDaemonTestContext();
    cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "import-workspace-")));
  });

  afterEach(async () => {
    await ctx.cleanup();
    rmSync(cwd, { recursive: true, force: true });
  }, 60_000);

  const workspacesAt = async (dir: string) =>
    (await ctx.client.fetchWorkspaces()).entries.filter(
      (w) => realpathSync(w.workspaceDirectory) === dir,
    );

  test("a failed import rolls back the workspace it created", async () => {
    await expect(
      ctx.client.importAgent({ provider: "not-a-provider", sessionId: "s-1", cwd }),
    ).rejects.toThrow();
    expect(await workspacesAt(cwd)).toEqual([]);
  });
});
