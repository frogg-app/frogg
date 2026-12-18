import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { execFileSync } from "child_process";
import { mkdtempSync, realpathSync } from "fs";
import { tmpdir } from "os";
import path from "path";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";
import type { SessionOutboundMessage } from "../messages.js";

// project.todo.* over the wire, with change pushes to a subscribed list. Judged in the parity run.

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60000);

function gitRepo(): string {
  const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-todos-")));
  execFileSync("git", ["init", "-q"], { cwd });
  return cwd;
}

function changedKinds(messages: SessionOutboundMessage[]): string[] {
  return messages.flatMap((m) => (m.type === "project.todo.changed" ? [m.payload.kind] : []));
}

describe("project to-dos", () => {
  test("creates, updates, lists and deletes, pushing changes", async () => {
    const added = await ctx.client.addProject(gitRepo());
    const projectId = added.project!.projectId;
    const messages: SessionOutboundMessage[] = [];
    const stop = ctx.client.subscribeRawMessages((m) => messages.push(m));

    const empty = await ctx.client.listProjectTodos({ projectId, subscribe: true });
    expect(empty).toMatchObject({ items: [], categories: [], error: null });

    const created = await ctx.client.createProjectTodo({
      projectId,
      title: "Ship it",
      category: "release",
      plan: "# plan",
    });
    expect(created.error).toBeNull();
    expect(created.item).toMatchObject({ title: "Ship it", status: "backlog", plan: "# plan" });
    const todoId = created.item!.id;

    const status = await ctx.client.setProjectTodoStatus({ projectId, todoId, status: "ready" });
    expect(status.item).toMatchObject({ status: "ready" });

    const listed = await ctx.client.listProjectTodos({ projectId, statuses: ["ready"] });
    expect(listed.items.map((i) => i.id)).toEqual([todoId]);
    expect(listed.categories).toEqual(["release"]);

    const deleted = await ctx.client.deleteProjectTodo({ projectId, todoId });
    expect(deleted).toMatchObject({ deleted: true, error: null });

    await expect.poll(() => changedKinds(messages)).toEqual(["upsert", "upsert", "remove"]);
    await ctx.client.unsubscribeProjectTodos({ projectId });
    stop();

    const missing = await ctx.client.getProjectTodo({ projectId, todoId });
    expect(missing.item).toBeNull();
    expect(missing.error).not.toBeNull();
  });
});
