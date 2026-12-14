import { toSessionId } from "@frogg/protocol/session-id";
import { expect, test, type Page } from "../support/fixtures";
import { composerLocator, expectComposerVisible } from "../support/helpers/composer";
import { openAgentRoute, seedMockAgentWorkspace } from "../support/helpers/mock-agent";

// A resolving session ID swaps the composer textarea for the link editor mid-typing. The caret
// must survive the swap at the end of the change, or the next keys land inside the ID.

function linkEditor(page: Page) {
  return page.getByTestId("composer-quote-editor");
}

async function expectLinkedText(page: Page, text: string, sessionId: string): Promise<void> {
  const editor = linkEditor(page);
  await expect(editor).toHaveText(text);
  await expect(editor.locator("[data-quote-editor-link]")).toHaveText(sessionId);
}

async function clearComposer(page: Page): Promise<void> {
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.press("Backspace");
  await expect(composerLocator(page)).toHaveValue("");
}

test("a session ID typed or pasted into the textarea keeps the caret through the swap", async ({
  page,
  context,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const agent = await seedMockAgentWorkspace({
    repoPrefix: "composer-session-link-swap-",
    title: "Composer session link swap",
  });
  const sessionId = toSessionId(agent.agentId);

  try {
    await openAgentRoute(page, agent);
    await expectComposerVisible(page);

    await test.step("type the ID key by key", async () => {
      const composer = composerLocator(page);
      await composer.click();
      await composer.pressSequentially(`see ${sessionId}`);
      await expect(linkEditor(page)).toBeFocused();
      await page.keyboard.type(" hello");
      await expectLinkedText(page, `see ${sessionId} hello`, sessionId);
    });

    await test.step("paste the ID", async () => {
      await clearComposer(page);
      await composerLocator(page).click();
      await page.keyboard.type("see ");
      await page.evaluate((text) => navigator.clipboard.writeText(text), sessionId);
      await page.keyboard.press("ControlOrMeta+V");
      await expect(linkEditor(page)).toBeFocused();
      await page.keyboard.type(" hello");
      await expectLinkedText(page, `see ${sessionId} hello`, sessionId);
    });
  } finally {
    await agent.cleanup();
  }
});
