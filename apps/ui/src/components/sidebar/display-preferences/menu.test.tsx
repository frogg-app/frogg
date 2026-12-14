/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { createInstance } from "i18next";
import { en } from "@/localisation/resources/en";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";
import { SidebarDisplayPreferencesMenu } from "./menu";
import type { SidebarDisplayPreferences } from "./model";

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

// The menu reads hosts, projects and labels; one host, one project and no labels keep the root
// down to the rows every sidebar has.
vi.mock("@/runtime/host-runtime", () => ({ useHosts: () => [] }));
vi.mock("@/components/sidebar/sidebar-model", () => ({
  useSidebarModel: () => ({ allProjects: [], resolvedProjectFilters: [], hiddenCount: 0 }),
}));
vi.mock("@/workspace-labels", () => ({ useWorkspaceLabelProjection: () => ({ labels: [] }) }));
vi.mock("@/workspace-labels/manager-modal", () => ({ WorkspaceLabelManagerModal: () => null }));
vi.mock("@/projects/icons", () => ({ useProjectIcons: () => new Map() }));
vi.mock("./model", () => ({
  useSidebarDisplayPreferences: (): SidebarDisplayPreferences => ({
    grouping: "project",
    setGrouping: vi.fn(),
    sortMode: "recent",
    setSortMode: vi.fn(),
    sortReversed: false,
    toggleSortReversed: vi.fn(),
    createdSortSupported: true,
    titleSource: "title",
    setTitleSource: vi.fn(),
    rowItems: {
      branch: true,
      project: true,
      host: true,
      changeRequest: true,
      services: true,
      labels: true,
      account: true,
    },
    toggleRowItem: vi.fn(),
    checksDisplay: "iconAndText",
    setChecksDisplay: vi.fn(),
    trailing: "diff",
    toggleTrailing: vi.fn(),
    hostFilters: [],
    toggleHostFilter: vi.fn(),
    clearHostFilters: vi.fn(),
    projectFilters: [],
    toggleProjectFilter: vi.fn(),
    clearProjectFilters: vi.fn(),
    labelFilter: { labels: [] },
    toggleLabelFilter: vi.fn(),
    clearLabelFilter: vi.fn(),
  }),
}));

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: en } } });

function openSubagentsPage() {
  render(
    <I18nextProvider i18n={i18n}>
      <SidebarDisplayPreferencesMenu />
    </I18nextProvider>,
  );
  fireEvent.click(screen.getByTestId("sidebar-display-preferences-menu"));
  expect(screen.queryByTestId("sidebar-display-subagents")).toBeNull();
  fireEvent.click(screen.getByTestId("sidebar-display-show"));
  fireEvent.click(screen.getByTestId("sidebar-display-subagents"));
}

function checked(display: string) {
  return screen.getByTestId(`sidebar-subagents-display-${display}`).getAttribute("aria-checked");
}

describe("Show > Subagents", () => {
  afterEach(() => {
    cleanup();
    useSidebarViewStore.setState({ subagentsDisplay: "active" });
  });

  it("is a submenu under Show, not a row on the root", () => {
    openSubagentsPage();
    expect(screen.queryByTestId("sidebar-display-show-finished-subagents")).toBeNull();
    expect(["none", "active", "all"].map(checked)).toEqual(["false", "true", "false"]);
  });

  it("stores the picked option", () => {
    openSubagentsPage();
    fireEvent.click(screen.getByTestId("sidebar-subagents-display-none"));
    expect(useSidebarViewStore.getState().subagentsDisplay).toBe("none");
  });
});
