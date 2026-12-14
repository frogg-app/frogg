import { expect, type Page } from "@playwright/test";

/** Adding a project lists it with "No sessions yet"; starting its first session opens /new. */
export async function expectOpenedProject(page: Page, projectName?: string): Promise<string> {
  const scope = projectName ? page.getByRole("group", { name: projectName }) : page;
  const emptyRow = scope.locator('[data-testid^="project-first-empty-"]').last();
  await expect(emptyRow).toBeVisible({ timeout: 30_000 });
  await emptyRow.click();
  await expect(page).toHaveURL(/\/new\?.*projectId=/u, { timeout: 30_000 });
  const projectId = new URL(page.url()).searchParams.get("projectId");
  expect(projectId).not.toBeNull();
  return projectId!;
}
