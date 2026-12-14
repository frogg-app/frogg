import path from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { resolveProjectPath, runCreateCommand } from "./create.js";
import { runDeleteCommand } from "./delete.js";
import { createProjectCommand } from "./index.js";
import { runLsCommand } from "./ls.js";
import { resolveProjectName, runRenameCommand } from "./rename.js";

const project = {
  projectId: "project-1",
  projectDisplayName: "Frogg",
  projectCustomName: null,
  projectRootPath: "/tmp/frogg",
  projectKind: "git" as const,
};
const addProject = vi.fn(async () => ({ project, error: null }));
const listProjects = vi.fn(async () => ({ projects: [project] }));
const renameProject = vi.fn(async (_projectId: string, name: string | null) => ({
  customName: name,
}));
const deleteProject = vi.fn(async () => ({
  requestId: "r-1",
  projectId: "project-1",
  deletedWorkspaceIds: ["workspace-1"],
  failedWorkspaceId: null,
  projectDeleted: true,
  error: null,
}));
const getLastServerInfoMessage = vi.fn(() => ({
  features: { projectDelete: true },
}));
const close = vi.fn(async () => undefined);

vi.mock("../../utils/client.js", () => ({
  buildDaemonConnectionCommandError: vi.fn(({ error }: { error: unknown }) => error),
  connectToDaemon: vi.fn(async () => ({
    addProject,
    listProjects,
    renameProject,
    deleteProject,
    getLastServerInfoMessage,
    close,
  })),
}));

beforeEach(() => {
  vi.clearAllMocks();
});

describe("project commands", () => {
  it("exposes the complete project lifecycle", () => {
    expect(createProjectCommand().commands.map((command) => command.name())).toEqual([
      "create",
      "ls",
      "rename",
      "delete",
    ]);
  });

  it("creates a project from an absolute directory path", async () => {
    const result = await runCreateCommand("relative/project", {}, {} as never);

    expect(addProject).toHaveBeenCalledWith(path.resolve("relative/project"));
    expect(result.data).toEqual({
      projectId: "project-1",
      name: "Frogg",
      kind: "git",
      path: "/tmp/frogg",
    });
    expect(close).toHaveBeenCalled();
  });

  it("resolves paths locally and leaves daemon-owned paths unchanged", () => {
    expect(resolveProjectPath({ cwd: "/home/user", pathArg: "repo" })).toBe(
      path.resolve("/home/user/repo"),
    );
    expect(resolveProjectPath({ cwd: "/home/user" })).toBe(path.resolve("/home/user"));
    expect(
      resolveProjectPath({
        cwd: "/home/user",
        pathArg: "/srv/repo",
        daemonTarget: "host:9999",
      }),
    ).toBe("/srv/repo");
    expect(
      resolveProjectPath({
        cwd: "/home/user",
        pathArg: "~/repo",
        daemonTarget: "host:9999",
      }),
    ).toBe("~/repo");
  });

  it("requires a daemon-owned path for an explicit target", () => {
    expect(() => resolveProjectPath({ cwd: "/home/user", daemonTarget: "host:9999" })).toThrow();
  });

  it("lists projects", async () => {
    const result = await runLsCommand({}, {} as never);

    expect(listProjects).toHaveBeenCalled();
    expect(result.data).toHaveLength(1);
    expect(result.data[0]?.projectId).toBe("project-1");
  });

  it("renames and resets a project", async () => {
    expect(resolveProjectName({ name: "  New name  " })).toBe("New name");
    expect(resolveProjectName({ reset: true })).toBeNull();

    const result = await runRenameCommand("project-1", "  New name  ", {}, {} as never);
    expect(renameProject).toHaveBeenCalledWith("project-1", "New name");
    expect(result.data).toEqual({ projectId: "project-1", name: "New name" });
  });

  it("rejects an empty project name", () => {
    expect(() => resolveProjectName({ name: "  " })).toThrow();
  });

  it("deletes a project", async () => {
    const result = await runDeleteCommand("project-1", {}, {} as never);

    expect(deleteProject).toHaveBeenCalledWith({
      projectId: "project-1",
      forceWorktrees: false,
    });
    expect(result.data).toEqual({
      projectId: "project-1",
      deletedWorkspaceIds: ["workspace-1"],
      gaps: [],
    });
  });

  it("passes --force-worktrees through to the delete", async () => {
    await runDeleteCommand("project-1", { forceWorktrees: true }, {} as never);
    expect(deleteProject).toHaveBeenCalledWith({
      projectId: "project-1",
      forceWorktrees: true,
    });
  });

  it("refuses a host whose remove keeps the conversations", async () => {
    getLastServerInfoMessage.mockReturnValueOnce({
      features: { projectDelete: false },
    });
    await expect(runDeleteCommand("project-1", {}, {} as never)).rejects.toMatchObject({
      code: "DAEMON_UPDATE_REQUIRED",
    });
    expect(deleteProject).not.toHaveBeenCalled();
  });

  it("asks for --force-worktrees when worktrees hold work", async () => {
    deleteProject.mockResolvedValueOnce({
      requestId: "r-1",
      projectId: "project-1",
      deletedWorkspaceIds: [],
      failedWorkspaceId: null,
      projectDeleted: false,
      error: "worktrees hold work",
      worktreesAtRisk: [
        {
          agentId: "agent-1",
          agentTitle: null,
          path: "/wt",
          branch: null,
          reasons: ["uncommitted_changes"],
        },
      ],
    } as never);
    await expect(runDeleteCommand("project-1", {}, {} as never)).rejects.toMatchObject({
      code: "WORKTREES_AT_RISK",
      message: "worktrees hold work",
    });
  });

  it("asks for --force-worktrees when only a session folder holds work", async () => {
    deleteProject.mockResolvedValueOnce({
      requestId: "r-1",
      projectId: "project-1",
      deletedWorkspaceIds: [],
      failedWorkspaceId: null,
      projectDeleted: false,
      error: "the session folder /wt holds work",
      refusedForWorktrees: true,
    } as never);
    await expect(runDeleteCommand("project-1", {}, {} as never)).rejects.toMatchObject({
      code: "WORKTREES_AT_RISK",
      message: "the session folder /wt holds work",
      details: expect.stringContaining("--force-worktrees"),
    });
  });

  it("fails a partial delete with the project kept and what went", async () => {
    deleteProject.mockResolvedValueOnce({
      requestId: "r-1",
      projectId: "project-1",
      deletedWorkspaceIds: ["workspace-1"],
      failedWorkspaceId: "workspace-2",
      projectDeleted: false,
      error: "boom",
    });
    await expect(runDeleteCommand("project-1", {}, {} as never)).rejects.toMatchObject({
      code: "PROJECT_DELETE_FAILED",
      message: "Deleted 1 session(s), then stopped: boom The project was kept.",
    });
  });

  it("prints what the delete left behind as warnings", async () => {
    const warn = vi.spyOn(console, "error").mockImplementation(() => {});
    deleteProject.mockResolvedValueOnce({
      requestId: "r-1",
      projectId: "project-1",
      deletedWorkspaceIds: ["workspace-1"],
      failedWorkspaceId: null,
      projectDeleted: true,
      error: null,
      gaps: ["The project's icon was kept: locked."],
    } as never);
    const result = await runDeleteCommand("project-1", {}, {} as never);
    expect(result.data.gaps).toEqual(["The project's icon was kept: locked."]);
    expect(warn).toHaveBeenCalledWith("Warning: The project's icon was kept: locked.");
    warn.mockRestore();
  });
});
