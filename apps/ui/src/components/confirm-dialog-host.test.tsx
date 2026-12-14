/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { createInstance } from "i18next";
import type { ReactNode } from "react";
import { en } from "@/localisation/resources/en";
import type { SheetHeader } from "@/components/adaptive-modal-sheet";

vi.hoisted(() => {
  Object.defineProperty(Element.prototype, "animate", {
    configurable: true,
    value: () => ({ startTime: 0, cancel() {} }),
  });
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: () => ({
      addEventListener: () => {},
      addListener: () => {},
      dispatchEvent: () => false,
      matches: false,
      media: "",
      onchange: null,
      removeEventListener: () => {},
      removeListener: () => {},
    }),
  });
});

const sheet = vi.hoisted(() => ({ header: null as SheetHeader | null }));
vi.mock("@/components/adaptive-modal-sheet", () => ({
  AdaptiveModalSheet: ({ header, children }: { header: SheetHeader; children: ReactNode }) => {
    sheet.header = header;
    return <div>{children}</div>;
  },
}));

const { ConfirmDialogHost } = await import("./confirm-dialog-host");
const { confirmDialog, getActiveConfirmDialogRequest, settleConfirmDialogRequest } =
  await import("@/utils/confirm-dialog");

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: en } } });

afterEach(() => {
  const active = getActiveConfirmDialogRequest();
  if (active) settleConfirmDialogRequest(active.id, false, false);
  cleanup();
  sheet.header = null;
});

describe("ConfirmDialogHost", () => {
  it("lets a long title wrap instead of cutting the name it quotes", async () => {
    render(
      <I18nextProvider i18n={i18n}>
        <ConfirmDialogHost />
      </I18nextProvider>,
    );
    const title = 'Delete "Have a look at the attached file. Tell me about the format a"?';
    await act(async () => {
      void confirmDialog({ title, message: "This cannot be undone." });
    });

    expect(sheet.header?.title).toBe(title);
    expect(sheet.header?.titleLines).toBeGreaterThan(1);
  });
});
