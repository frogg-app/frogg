import { expect, type Locator, type Page } from "@playwright/test";

export type AddProjectFlowPage = "host" | "method" | "directory-browser" | "github-search";

export type AddProjectMethod = "local-directory" | "browse" | "github";

const METHOD_DESTINATIONS: Record<Exclude<AddProjectMethod, "browse">, AddProjectFlowPage> = {
  "local-directory": "directory-browser",
  github: "github-search",
};

/** Waits until the browser shows `directory`: its breadcrumb is the last, current one. */
export async function expectBrowsedDirectory(page: Page, directory: string): Promise<void> {
  const crumb = page.getByTestId(`add-project-flow-crumb-${encodeURIComponent(directory)}`);
  await expect(crumb).toBeVisible({ timeout: 30_000 });
  await expect(crumb).toBeDisabled();
}

/** Opens a directory in the browser by typing it into the path editor (Ctrl+L). */
export async function browseAddProjectDirectory(page: Page, directory: string): Promise<void> {
  await page.getByTestId("add-project-flow-edit-path").click();
  const pathInput = page.getByTestId("add-project-flow-path-bar-input");
  await pathInput.fill(directory);
  await pathInput.press("Enter");
  await expectBrowsedDirectory(page, directory);
}

export function addProjectFlow(page: Page): Locator {
  return page.getByTestId("add-project-flow");
}

export function addProjectFlowInput(page: Page): Locator {
  return page.getByTestId("add-project-flow-input");
}

export function addProjectFlowBack(page: Page): Locator {
  return page.getByTestId("add-project-flow-back");
}

export function addProjectFlowHost(page: Page, serverId: string): Locator {
  return page.getByTestId(`add-project-flow-host-${serverId}`);
}

export function addProjectFlowMethod(page: Page, method: AddProjectMethod): Locator {
  return page.getByTestId(`add-project-flow-method-${method}`);
}

export async function expectAddProjectPage(page: Page, kind: AddProjectFlowPage): Promise<Locator> {
  const currentPage = page.getByTestId(`add-project-flow-page-${kind}`);
  await expect(currentPage).toBeVisible({ timeout: 30_000 });
  return currentPage;
}

async function openAddProjectFlowSurface(
  page: Page,
  expectedPage: "host" | "method",
): Promise<void> {
  // Desktop: Add project lives on the rail's Projects page. Compact layouts keep it in the
  // sidebar footer.
  const rail = page.getByTestId("app-rail-projects");
  if (await rail.isVisible()) {
    await rail.click();
    await page.getByTestId("projects-page-add").click();
  } else {
    await page.getByTestId("sidebar-add-project").click();
  }
  await expect(addProjectFlow(page)).toBeVisible({ timeout: 30_000 });
  await expectAddProjectPage(page, expectedPage);
}

export async function openAddProjectFlow(page: Page): Promise<void> {
  await openAddProjectFlowSurface(page, "method");
}

export async function openAddProjectHostSelection(page: Page): Promise<void> {
  await openAddProjectFlowSurface(page, "host");
  await expect(addProjectFlowInput(page)).toBeFocused();
}

export async function chooseAddProjectMethod(page: Page, method: AddProjectMethod): Promise<void> {
  const option = addProjectFlowMethod(page, method);
  await expect(option).toBeVisible();
  await option.click();
  if (method !== "browse") {
    await expectAddProjectPage(page, METHOD_DESTINATIONS[method]);
  }
}

export async function expectNewWorkspaceForAddedProject(
  page: Page,
  input: {
    serverId: string;
    projectId: string;
    projectName: string;
    projectPath: string;
  },
): Promise<void> {
  // An added project is listed on its own; its first session starts from the empty row.
  const emptyRow = page.getByTestId(`project-first-empty-${input.projectId}`);
  await expect(emptyRow).toBeVisible({ timeout: 30_000 });
  await emptyRow.click();
  await expect(page).toHaveURL(/\/new\?.*projectId=/u, { timeout: 30_000 });
  const url = new URL(page.url());
  expect(url.pathname).toBe("/new");
  expect(url.searchParams.get("serverId")).toBe(input.serverId);
  expect(url.searchParams.get("projectId")).toBe(input.projectId);
  expect(url.searchParams.get("dir")).toBe(input.projectPath);
  await expect(page.getByRole("button", { name: "Workspace project" })).toContainText(
    input.projectName,
    { timeout: 30_000 },
  );
}
