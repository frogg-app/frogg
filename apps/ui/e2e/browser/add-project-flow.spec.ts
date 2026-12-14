import { randomUUID } from "node:crypto";
import { mkdir, mkdtemp, rm, stat } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import path from "node:path";
import { test, expect } from "../support/fixtures";
import {
  addProjectFlow,
  addProjectFlowBack,
  addProjectFlowHost,
  addProjectFlowInput,
  addProjectFlowMethod,
  browseAddProjectDirectory,
  chooseAddProjectMethod,
  expectAddProjectPage,
  expectBrowsedDirectory,
  expectNewWorkspaceForAddedProject,
  openAddProjectFlow,
  openAddProjectHostSelection,
} from "../support/helpers/add-project-flow";
import { gotoAppShell } from "../support/helpers/app";
import {
  addConnectedHostAndReload,
  addOfflineHostAndReload,
  waitForConnectedHost,
} from "../support/helpers/hosts";
import {
  type IsolatedHostDaemon,
  startIsolatedHostDaemon,
} from "../support/helpers/isolated-host-daemon";
import { expectOpenedProject } from "../support/helpers/project-picker-ui";
import { connectSeedClient } from "../support/helpers/seed-client";
import { getServerId } from "../support/helpers/server-id";

const SECONDARY_HOST_ID = "add-project-flow-secondary";
const SECONDARY_HOST_LABEL = "Secondary Host";

async function expectProjectDirectory(pathname: string): Promise<void> {
  await expect.poll(async () => (await stat(pathname)).isDirectory()).toBe(true);
}

async function removeCreatedProject(
  pathname: string,
  knownProjectId: string | null,
): Promise<void> {
  const client = await connectSeedClient();
  try {
    let projectId = knownProjectId;
    if (!projectId) {
      const result = await client.addProject(pathname);
      projectId = result.project?.projectId ?? null;
    }
    if (projectId) await client.removeProject(projectId).catch(() => undefined);
  } finally {
    await client.close();
  }
}

async function expectProjectHasNoWorkspaces(projectId: string): Promise<void> {
  const client = await connectSeedClient();
  try {
    const result = await client.fetchWorkspaces({ filter: { projectId } });
    expect(result.entries).toEqual([]);
  } finally {
    await client.close();
  }
}

test.describe("Add Project command-center flow", () => {
  test.describe.configure({ timeout: 180_000 });

  test("method selection shows the daemon's available project sources without search", async ({
    page,
  }) => {
    await gotoAppShell(page);

    await openAddProjectFlow(page);

    await expect(addProjectFlowMethod(page, "local-directory")).toContainText("Local directory");
    await expect(addProjectFlowMethod(page, "github")).toContainText("Clone repository");
    await expect(addProjectFlowInput(page)).toHaveCount(0);
    await expect(addProjectFlow(page).getByRole("textbox")).toHaveCount(0);
    await expect(page.getByTestId("add-project-flow-page-host")).toHaveCount(0);
  });

  test("an offline extra host neither appears nor forces host selection", async ({ page }) => {
    await gotoAppShell(page);
    await addOfflineHostAndReload(page, {
      serverId: "add-project-flow-offline",
      label: "Offline Host",
    });

    await openAddProjectFlow(page);

    await expect(addProjectFlowHost(page, "add-project-flow-offline")).toHaveCount(0);
    await expect(addProjectFlowMethod(page, "local-directory")).toBeVisible();
  });

  test.describe("with two connected hosts", () => {
    let secondaryHost: IsolatedHostDaemon;

    test.beforeAll(async () => {
      secondaryHost = await startIsolatedHostDaemon(SECONDARY_HOST_ID);
    });

    test.afterAll(async () => {
      await secondaryHost?.close();
    });

    test("keyboard selection chooses the second host", async ({ page }) => {
      await gotoAppShell(page);
      await addConnectedHostAndReload(page, {
        serverId: secondaryHost.serverId,
        label: SECONDARY_HOST_LABEL,
        port: secondaryHost.port,
      });
      await waitForConnectedHost(page, {
        serverId: SECONDARY_HOST_ID,
        endpoint: `localhost:${secondaryHost.port}`,
      });
      await openAddProjectHostSelection(page);

      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");

      await expectAddProjectPage(page, "method");
      await expect(addProjectFlow(page)).toContainText(SECONDARY_HOST_LABEL);
    });

    test("Escape and Back restore searchable page input before closing at the root", async ({
      page,
    }) => {
      await gotoAppShell(page);
      await addConnectedHostAndReload(page, {
        serverId: secondaryHost.serverId,
        label: SECONDARY_HOST_LABEL,
        port: secondaryHost.port,
      });
      await waitForConnectedHost(page, {
        serverId: SECONDARY_HOST_ID,
        endpoint: `localhost:${secondaryHost.port}`,
      });
      await openAddProjectHostSelection(page);

      await addProjectFlowInput(page).fill("o");
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");
      await expectAddProjectPage(page, "method");

      await chooseAddProjectMethod(page, "local-directory");
      await page.keyboard.press("Escape");

      await expectAddProjectPage(page, "method");
      await expect(addProjectFlowInput(page)).toHaveCount(0);
      await chooseAddProjectMethod(page, "local-directory");
      await addProjectFlowBack(page).click();

      await expectAddProjectPage(page, "method");
      await addProjectFlowBack(page).click();
      await expectAddProjectPage(page, "host");
      await expect(addProjectFlowInput(page)).toHaveValue("o");
      await page.keyboard.press("Enter");
      await expectAddProjectPage(page, "method");
      await expect(addProjectFlow(page)).toContainText(SECONDARY_HOST_LABEL);

      await page.keyboard.press("Escape");
      await expectAddProjectPage(page, "host");
      await page.keyboard.press("Escape");
      await expect(addProjectFlow(page)).not.toBeVisible();
    });

    test("New folder creates a folder on the selected remote host and adds it", async ({
      page,
    }) => {
      const parentDirectory = await mkdtemp(path.join(tmpdir(), "frogg-e2e-remote-project-"));
      const directoryName = `remote-${randomUUID().slice(0, 8)}`;
      const directoryPath = path.join(parentDirectory, directoryName);

      try {
        await gotoAppShell(page);
        await addConnectedHostAndReload(page, {
          serverId: secondaryHost.serverId,
          label: SECONDARY_HOST_LABEL,
          port: secondaryHost.port,
        });
        await waitForConnectedHost(page, {
          serverId: SECONDARY_HOST_ID,
          endpoint: `localhost:${secondaryHost.port}`,
        });
        await openAddProjectHostSelection(page);
        await addProjectFlowHost(page, SECONDARY_HOST_ID).click();
        await expectAddProjectPage(page, "method");

        await expect(addProjectFlowMethod(page, "local-directory")).toContainText(
          `Browse to a directory on ${SECONDARY_HOST_LABEL}`,
        );
        await chooseAddProjectMethod(page, "local-directory");
        await browseAddProjectDirectory(page, parentDirectory);
        await page.getByTestId("add-project-flow-new-folder").click();
        await page.getByTestId("add-project-flow-new-folder-input").fill(directoryName);
        await page.getByTestId("add-project-flow-new-folder-input").press("Enter");
        await expectBrowsedDirectory(page, directoryPath);
        await page.getByTestId("add-project-flow-choose-directory").click();

        const projectId = await expectOpenedProject(page, directoryName);
        await expectNewWorkspaceForAddedProject(page, {
          serverId: SECONDARY_HOST_ID,
          projectId,
          projectName: directoryName,
          projectPath: directoryPath,
        });
        await expect(page.getByTestId("host-picker-trigger")).toContainText(SECONDARY_HOST_LABEL);
        await expectProjectDirectory(directoryPath);
      } finally {
        await rm(parentDirectory, { recursive: true, force: true });
      }
    });
  });

  test("keyboard directory search adds the selected Project", async ({
    page,
    projectPickerFixture,
  }) => {
    await gotoAppShell(page);
    await openAddProjectFlow(page);

    await page.keyboard.press("Enter");
    await expectAddProjectPage(page, "directory-browser");
    await addProjectFlowInput(page).fill(projectPickerFixture.projectPath);
    await page.keyboard.press("Enter");
    await expectBrowsedDirectory(page, projectPickerFixture.projectPath);
    await expect(page.getByTestId("add-project-flow-choose-directory")).toBeEnabled();
    // Nothing is highlighted after navigating, so Enter uses the shown directory.
    await page.keyboard.press("Enter");

    const projectId = await expectOpenedProject(page, projectPickerFixture.projectName);
    projectPickerFixture.rememberProjectId(projectId);
    await expectNewWorkspaceForAddedProject(page, {
      serverId: getServerId(),
      projectId,
      projectName: projectPickerFixture.projectName,
      projectPath: projectPickerFixture.projectPath,
    });
    await expectProjectHasNoWorkspaces(projectId);
  });

  test("directory browsing starts at home, navigates children, and recovers from a failed path", async ({
    page,
  }) => {
    const root = await mkdtemp(path.join(tmpdir(), "frogg-e2e-browse-"));
    const child = path.join(root, "child");
    const missing = path.join(root, "missing");
    try {
      await mkdir(path.join(child, "grandchild"), { recursive: true });
      await gotoAppShell(page);
      await openAddProjectFlow(page);
      await chooseAddProjectMethod(page, "local-directory");
      const choose = page.getByTestId("add-project-flow-choose-directory");
      const home = homedir();
      await expect(choose).toBeEnabled();
      await addProjectFlowInput(page).fill("~");
      await page.getByTestId("add-project-flow-navigate-directory").click();
      await expect(addProjectFlowInput(page)).toHaveValue("");
      await expect(choose).toBeEnabled();
      await expectBrowsedDirectory(page, home);

      await addProjectFlowInput(page).fill(root);
      await page.keyboard.press("Enter");
      await expectBrowsedDirectory(page, root);
      const childRow = page.getByTestId(`add-project-flow-path-${encodeURIComponent(child)}`);
      await expect(childRow).toBeVisible();
      await expect(
        page.getByTestId(
          `add-project-flow-path-${encodeURIComponent(path.join(child, "grandchild"))}`,
        ),
      ).toHaveCount(0);
      // One click selects a folder; the target follows the selection.
      await childRow.click();
      await expect(page.getByTestId("add-project-flow-target")).toContainText(child);
      await childRow.dblclick();
      await expectBrowsedDirectory(page, child);
      await page.getByTestId("add-project-flow-up-directory").click();
      await expect(childRow).toBeVisible();
      await childRow.dblclick();
      await expectBrowsedDirectory(page, child);
      await page.getByTestId(`add-project-flow-crumb-${encodeURIComponent(root)}`).click();
      await expectBrowsedDirectory(page, root);

      await addProjectFlowInput(page).fill(missing);
      await page.keyboard.press("Enter");
      await expect(page.getByTestId("add-project-flow-query-error")).toBeVisible();
      await expect(choose).toBeDisabled();
      await expect(childRow).toHaveCount(0);
      await mkdir(missing);
      await page.getByTestId("add-project-flow-retry-directory").click();
      await expect(choose).toBeEnabled();
      await expectBrowsedDirectory(page, missing);
      await expect(page.getByTestId("add-project-flow-query-error")).toHaveCount(0);
      await addProjectFlowBack(page).click();
      await chooseAddProjectMethod(page, "local-directory");
      await expect(choose).toBeEnabled();
      await expectBrowsedDirectory(page, home);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test("right-click menus open, create and use folders without leaving the browser", async ({
    page,
  }) => {
    const root = await mkdtemp(path.join(tmpdir(), "frogg-e2e-context-"));
    const child = path.join(root, "child");
    try {
      await mkdir(child);
      await gotoAppShell(page);
      await openAddProjectFlow(page);
      await chooseAddProjectMethod(page, "local-directory");
      await browseAddProjectDirectory(page, root);

      const childRow = page.getByTestId(`add-project-flow-path-${encodeURIComponent(child)}`);
      await childRow.click({ button: "right" });
      await expect(page.getByTestId("add-project-flow-menu-open")).toBeVisible();
      // Right-clicking selects the folder, as a file manager does.
      await expect(page.getByTestId("add-project-flow-target")).toContainText(child);
      await page.keyboard.press("Escape");
      await expect(page.getByTestId("add-project-flow-menu-open")).toHaveCount(0);
      await expectAddProjectPage(page, "directory-browser");

      await childRow.click({ button: "right" });
      await page.getByTestId("add-project-flow-menu-open").click();
      await expectBrowsedDirectory(page, child);

      await page
        .getByTestId("add-project-flow-list-area")
        .click({ button: "right", position: { x: 200, y: 200 } });
      await page.getByTestId("add-project-flow-menu-new-folder").click();
      const nameInput = page.getByTestId("add-project-flow-new-folder-input");
      await expect(nameInput).toBeFocused();
      await nameInput.fill("made-from-menu");
      await nameInput.press("Enter");
      await expectBrowsedDirectory(page, path.join(child, "made-from-menu"));
      await expectProjectDirectory(path.join(child, "made-from-menu"));
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test("a complete repository URL remains selectable without a GitHub search result", async ({
    page,
  }) => {
    await gotoAppShell(page);
    await openAddProjectFlow(page);
    await chooseAddProjectMethod(page, "github");

    const remote = "https://github.invalid/acme/manual.git";
    await addProjectFlowInput(page).fill(remote);
    await expect(addProjectFlow(page).getByText("manual", { exact: true })).toBeVisible();
    await page.keyboard.press("Enter");

    await expectAddProjectPage(page, "directory-browser");
    const title = addProjectFlow(page).getByTestId("add-project-flow-title");
    await expect(title.getByText("manual", { exact: true })).toBeVisible();
    await expect(title.getByText("localhost", { exact: true })).toBeVisible();
    await expect(page.getByTestId("add-project-flow-choose-directory")).toContainText("Clone here");
    await addProjectFlowBack(page).click();
    await expect(addProjectFlowInput(page)).toHaveValue(remote);
  });

  test("New folder validates the name, steps into the folder, then adds it as a Project", async ({
    page,
  }) => {
    const parentDirectory = await mkdtemp(path.join(tmpdir(), "frogg-e2e-new-project-"));
    const directoryName = `created-${randomUUID().slice(0, 8)}`;
    const directoryPath = path.join(parentDirectory, directoryName);
    let projectId: string | null = null;

    try {
      await gotoAppShell(page);
      await openAddProjectFlow(page);
      await chooseAddProjectMethod(page, "local-directory");
      await browseAddProjectDirectory(page, parentDirectory);

      await page.getByTestId("add-project-flow-new-folder").click();
      const nameInput = page.getByTestId("add-project-flow-new-folder-input");
      await expect(nameInput).toBeFocused();
      await nameInput.fill("../invalid");
      await nameInput.press("Enter");
      const error = page.getByTestId("add-project-flow-error");
      await expect(error).toContainText("Enter a folder name");

      // Escape closes the row without leaving the browser.
      await nameInput.press("Escape");
      await expect(nameInput).toHaveCount(0);
      await expectAddProjectPage(page, "directory-browser");

      await page.getByTestId("add-project-flow-new-folder").click();
      await nameInput.fill(directoryName);
      await nameInput.press("Enter");
      await expectBrowsedDirectory(page, directoryPath);
      await expectProjectDirectory(directoryPath);
      await page.keyboard.press("ControlOrMeta+Enter");

      projectId = await expectOpenedProject(page, directoryName);
      await expectNewWorkspaceForAddedProject(page, {
        serverId: getServerId(),
        projectId,
        projectName: directoryName,
        projectPath: directoryPath,
      });
      await expectProjectHasNoWorkspaces(projectId);
      await expectProjectDirectory(directoryPath);
    } finally {
      await removeCreatedProject(directoryPath, projectId).catch(() => undefined);
      await rm(parentDirectory, { recursive: true, force: true });
    }
  });
});
