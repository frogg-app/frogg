/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { createInstance } from "i18next";
import type { ReactElement } from "react";
import { en } from "@/localisation/resources/en";
import type { AggregatedAgent } from "@/hooks/use-aggregated-agents";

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

const deleteControl = vi.hoisted(() => ({ onDelete: null as (() => void) | null }));
vi.mock("@/subagents", () => ({ useDeleteAgent: () => deleteControl.onDelete }));
const unarchiveControl = vi.hoisted(() => ({
  value: null as null | {
    label: string;
    reason: string | null;
    pending: boolean;
    onUnarchive: () => Promise<boolean>;
  },
}));
vi.mock("@/workspace-recovery/use-archived-agent-unarchive", () => ({
  useArchivedAgentUnarchive: () => unarchiveControl.value,
}));

const { ArchivedAgentMenu, ArchivedAgentSheetActions } = await import("./archived-agent-actions");

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: en } } });

const agent = {
  serverId: "host",
  id: "agent-1",
  provider: "claude",
  title: "Old run",
  archivedAt: "2026-11-01T00:00:00.000Z",
} as unknown as AggregatedAgent;

function renderWithI18n(element: ReactElement) {
  return render(<I18nextProvider i18n={i18n}>{element}</I18nextProvider>);
}

afterEach(() => {
  cleanup();
  deleteControl.onDelete = null;
  unarchiveControl.value = null;
});

describe("archived conversation actions in History", () => {
  it("offers Delete through the row's menu when the conversation can be deleted", () => {
    deleteControl.onDelete = vi.fn();
    renderWithI18n(<ArchivedAgentMenu agent={agent} />);

    expect(screen.getByTestId("agent-row-menu-host-agent-1")).toBeTruthy();
  });

  it("shows no menu when nothing can run (host not connected)", () => {
    renderWithI18n(<ArchivedAgentMenu agent={agent} />);

    expect(screen.queryByTestId("agent-row-menu-host-agent-1")).toBeNull();
  });

  it("deletes from the long-press sheet, closing it first", () => {
    const onDelete = vi.fn();
    const onClose = vi.fn();
    deleteControl.onDelete = onDelete;
    renderWithI18n(<ArchivedAgentSheetActions agent={agent} onClose={onClose} />);

    fireEvent.click(screen.getByTestId("agent-action-delete"));

    expect(onClose).toHaveBeenCalled();
    expect(onDelete).toHaveBeenCalled();
  });

  it("says why there is no Delete in the sheet", () => {
    renderWithI18n(<ArchivedAgentSheetActions agent={agent} onClose={vi.fn()} />);

    expect(screen.getByText("Its provider can't delete conversations.")).toBeTruthy();
  });

  it("offers the menu for Unarchive alone when the provider cannot delete", () => {
    unarchiveControl.value = {
      label: "Unarchive",
      reason: null,
      pending: false,
      onUnarchive: vi.fn(async () => true),
    };
    renderWithI18n(<ArchivedAgentMenu agent={agent} />);

    expect(screen.getByTestId("agent-row-menu-host-agent-1")).toBeTruthy();
  });

  it("unarchives from the sheet with the screen's label, closing it once done", async () => {
    const onUnarchive = vi.fn(async () => true);
    const onClose = vi.fn();
    unarchiveControl.value = { label: "Restore", reason: null, pending: false, onUnarchive };
    renderWithI18n(<ArchivedAgentSheetActions agent={agent} onClose={onClose} />);

    fireEvent.click(screen.getByText("Restore"));

    expect(onUnarchive).toHaveBeenCalled();
    await vi.waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it("shows why Unarchive cannot run and keeps it disabled", () => {
    const onUnarchive = vi.fn(async () => true);
    unarchiveControl.value = {
      label: "Unarchive",
      reason: "The worktree branch is gone.",
      pending: false,
      onUnarchive,
    };
    renderWithI18n(<ArchivedAgentSheetActions agent={agent} onClose={vi.fn()} />);

    expect(screen.getByText("The worktree branch is gone.")).toBeTruthy();
    fireEvent.click(screen.getByTestId("agent-action-unarchive"));
    expect(onUnarchive).not.toHaveBeenCalled();
  });
});
