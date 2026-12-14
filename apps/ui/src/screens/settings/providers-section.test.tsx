/**
 * @vitest-environment jsdom
 */
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProviderSnapshotEntry } from "@frogg/protocol/agent-types";
import type { MutableDaemonConfig } from "@frogg/protocol/messages";

const {
  theme,
  snapshotState,
  configState,
  patchConfigMock,
  openProviderSettingsMock,
  providerUpdateState,
} = vi.hoisted(() => ({
  theme: {
    spacing: { 1: 4, "1.5": 6, 2: 8, 3: 12, 4: 16, 6: 24 },
    iconSize: { sm: 14, md: 20 },
    fontSize: { xs: 11, sm: 13, base: 15 },
    fontWeight: { normal: "400" },
    borderRadius: { lg: 8 },
    opacity: { 50: 0.5 },
    colors: {
      surface1: "#111",
      surface2: "#222",
      surface3: "#333",
      foreground: "#fff",
      foregroundMuted: "#aaa",
      border: "#555",
      accent: "#0a84ff",
      statusSuccess: "#00ff00",
      statusWarning: "#ff9500",
      statusDanger: "#ff0000",
      palette: { red: { 300: "#ff6b6b" }, white: "#fff" },
    },
  },
  snapshotState: {
    entries: undefined as ProviderSnapshotEntry[] | undefined,
    isLoading: false,
    isRefreshing: false,
  },
  configState: {
    config: null as MutableDaemonConfig | null,
  },
  patchConfigMock: vi.fn(async () => undefined),
  openProviderSettingsMock: vi.fn(),
  providerUpdateState: {
    entries: [] as Array<{
      provider: string;
      status: string;
      updatable: boolean;
    }>,
  },
}));

vi.mock("react-native", () => ({
  Platform: { OS: "web" },
  View: ({ children, testID }: { children?: React.ReactNode; testID?: string }) =>
    React.createElement("div", { "data-testid": testID }, children),
  Text: ({ children }: { children?: React.ReactNode }) =>
    React.createElement("span", null, children),
  Pressable: ({
    children,
    onPress,
    onPressIn,
    onHoverIn,
    onHoverOut,
    accessibilityRole,
    accessibilityLabel,
    disabled,
    testID,
  }: {
    children?:
      | React.ReactNode
      | ((state: { pressed: boolean; hovered: boolean }) => React.ReactNode);
    onPress?: (event: React.MouseEvent) => void;
    onPressIn?: (event: { stopPropagation: () => void }) => void;
    onHoverIn?: () => void;
    onHoverOut?: () => void;
    accessibilityRole?: string;
    accessibilityLabel?: string;
    disabled?: boolean;
    testID?: string;
  }) =>
    React.createElement(
      "div",
      {
        role: accessibilityRole,
        "aria-label": accessibilityLabel,
        "aria-disabled": disabled ? "true" : undefined,
        "data-testid": testID,
        onClick: disabled
          ? undefined
          : (event: React.MouseEvent) => {
              onPressIn?.(event);
              onPress?.(event);
            },
        onMouseEnter: onHoverIn,
        onMouseLeave: onHoverOut,
      },
      typeof children === "function" ? children({ pressed: false, hovered: false }) : children,
    ),
  ActivityIndicator: () => React.createElement("span", { "data-testid": "activity-indicator" }),
}));

vi.mock("react-native-unistyles", () => ({
  StyleSheet: {
    create: (factory: unknown) =>
      typeof factory === "function" ? (factory as (t: typeof theme) => unknown)(theme) : factory,
  },
  useUnistyles: () => ({ theme, rt: { breakpoint: "md" } }),
}));

vi.mock("lucide-react-native", () => {
  const icon = (name: string) => {
    const Component = () => React.createElement("span", { "data-icon": name });
    Component.displayName = `Icon(${name})`;
    return Component;
  };
  return {
    Settings: icon("Settings"),
  };
});

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string | number>) =>
      (
        ({
          "settings.providers.providerDetails": "{{name}} provider details",
          "settings.providers.enableProvider": "Enable {{name}}",
          "settings.providers.statuses.disabled": "Disabled",
          "settings.providers.statuses.available": "Available",
          "settings.providers.statuses.loading": "Loading",
          "settings.providers.statuses.error": "Error",
          "settings.providers.statuses.notInstalled": "Not installed",
          "settings.providers.models.one": "1 model",
          "settings.providers.models.many": "{{count}} models",
          "settings.providers.addErrorTitle": "Unable to add provider",
          "settings.providers.updateErrorTitle": "Unable to update provider",
          "settings.providers.actions.settings": "{{name}} settings",
          "settings.providers.showHiddenProviders": "Show hidden providers ({{count}})",
          "settings.providers.hideHiddenProviders": "Hide hidden providers",
        })[key] ?? key
      )
        .replaceAll("{{name}}", String(values?.name ?? ""))
        .replaceAll("{{count}}", String(values?.count ?? "")),
  }),
}));

vi.mock("@/components/ui/switch", () => ({
  Switch: ({
    value,
    onValueChange,
    disabled,
    accessibilityLabel,
    testID,
  }: {
    value: boolean;
    onValueChange?: (next: boolean) => void;
    disabled?: boolean;
    accessibilityLabel?: string;
    testID?: string;
  }) =>
    React.createElement("div", {
      role: "switch",
      "aria-checked": value ? "true" : "false",
      "aria-disabled": disabled ? "true" : undefined,
      "aria-label": accessibilityLabel,
      "data-testid": testID ?? "provider-switch",
      onClick: (event: React.MouseEvent) => {
        event.stopPropagation();
        if (disabled) return;
        onValueChange?.(!value);
      },
    }),
}));

vi.mock("@/components/ui/loading-spinner", () => ({
  LoadingSpinner: () => React.createElement("span", { "data-testid": "loading-spinner" }),
}));

vi.mock("@/screens/settings/settings-info-tip", () => ({
  SettingsInfoTip: () => null,
}));

vi.mock("@/screens/settings/provider-settings-modal/provider-settings-modal", () => ({
  ProviderSettingsModal: ({ providerId }: { providerId: string; visible: boolean }) =>
    React.createElement("div", { "data-testid": "provider-settings-modal" }, providerId),
}));

vi.mock("@/components/provider-icons", () => ({
  getProviderIcon: (provider: string) => () =>
    React.createElement("span", { "data-icon": `provider-${provider}` }),
}));

vi.mock("@/stores/provider-settings-store", () => ({
  useProviderSettingsStore: (selector: (state: unknown) => unknown) =>
    selector({ open: openProviderSettingsMock }),
}));

vi.mock("@/components/provider-catalog-list", () => ({
  ProviderCatalogList: () => null,
}));

vi.mock("@/hooks/use-providers-snapshot", () => ({
  useProvidersSnapshot: () => ({
    entries: snapshotState.entries,
    isLoading: snapshotState.isLoading,
    isFetching: false,
    isRefreshing: snapshotState.isRefreshing,
    error: null,
    supportsSnapshot: true,
    refresh: vi.fn(async () => {}),
    refetchIfStale: vi.fn(),
  }),
}));

vi.mock("@/hooks/use-daemon-config", () => ({
  useDaemonConfig: () => ({
    config: configState.config,
    isLoading: false,
    patchConfig: patchConfigMock,
  }),
}));

vi.mock("@/runtime/host-runtime", () => ({
  useHostRuntimeIsConnected: () => true,
}));

// The section reads provider versions through react-query; the unit test has no
// QueryClientProvider, and the row only cares about the derived entry list.
vi.mock("@/provider-updates/use-provider-updates", () => ({
  useProviderUpdates: () => ({
    entries: providerUpdateState.entries,
    preferences: null,
    checkedAt: null,
    isLoading: false,
    isRefreshing: false,
    error: null,
    installingProvider: null,
    supported: true,
    refresh: vi.fn(async () => {}),
    install: vi.fn(async () => {}),
    setPreferences: vi.fn(async () => {}),
  }),
}));

import { ProvidersSection } from "./providers-section";

const claudeEntry: ProviderSnapshotEntry = {
  provider: "claude",
  status: "ready",
  enabled: true,
  label: "Claude",
  description: "Claude Code",
  defaultModeId: null,
  modes: [],
  models: [
    { provider: "claude", id: "claude-opus-4-7", label: "Claude Opus 4.7" },
    { provider: "claude", id: "claude-sonnet-4-6", label: "Claude Sonnet 4.6" },
    { provider: "claude", id: "claude-haiku-4-5", label: "Claude Haiku 4.5" },
  ],
};

const disabledCodexEntry: ProviderSnapshotEntry = {
  provider: "codex",
  status: "unavailable",
  enabled: false,
  label: "Codex",
  description: "OpenAI Codex",
  defaultModeId: null,
  modes: [],
};

function makeConfig(providers: MutableDaemonConfig["providers"] = {}): MutableDaemonConfig {
  return {
    relay: { enabled: false },
    mcp: { injectIntoAgents: false },
    browserTools: { enabled: false },
    providers,
    metadataGeneration: { providers: [] },
    autoArchiveAfterMerge: false,
    enableTerminalAgentHooks: false,
    appendSystemPrompt: "",
  };
}

function descendants(el: HTMLElement): HTMLElement[] {
  return Array.from(el.querySelectorAll<HTMLElement>("*"));
}

function indexOfMatches(nodes: HTMLElement[], selector: string): number {
  return nodes.findIndex((node) => node.matches(selector));
}

function indexOfText(nodes: HTMLElement[], text: string): number {
  return nodes.findIndex((node) => node.textContent?.trim() === text);
}

describe("ProvidersSection", () => {
  let root: Root | null = null;
  let container: HTMLElement | null = null;

  beforeEach(() => {
    vi.stubGlobal("React", React);
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    snapshotState.entries = undefined;
    snapshotState.isLoading = false;
    snapshotState.isRefreshing = false;
    configState.config = null;
    patchConfigMock.mockReset();
    patchConfigMock.mockResolvedValue(undefined);
    openProviderSettingsMock.mockReset();
    providerUpdateState.entries = [];
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root?.unmount();
      });
    }
    root = null;
    container?.remove();
    container = null;
    vi.unstubAllGlobals();
  });

  function render(): void {
    act(() => {
      root?.render(<ProvidersSection serverId="server-1" />);
    });
  }

  function findRow(accessibilityLabel: string): HTMLElement {
    const row = container?.querySelector<HTMLElement>(
      `[role="button"][aria-label="${accessibilityLabel}"]`,
    );
    if (!row) throw new Error(`Expected row with aria-label "${accessibilityLabel}"`);
    return row;
  }

  it("renders the disabled provider with its server-provided label in snapshot order", () => {
    snapshotState.entries = [claudeEntry, disabledCodexEntry];
    configState.config = makeConfig({ codex: { enabled: false } });

    render();

    const rows = Array.from(
      container?.querySelectorAll<HTMLElement>('[role="button"][aria-label$="provider details"]') ??
        [],
    );
    expect(rows.map((row) => row.getAttribute("aria-label"))).toEqual([
      "Claude provider details",
      "Codex provider details",
    ]);

    const codexRow = findRow("Codex provider details");
    const codexNodes = descendants(codexRow);
    expect(indexOfText(codexNodes, "Codex")).toBeGreaterThanOrEqual(0);
    expect(indexOfText(codexNodes, "codex")).toBe(-1);
    expect(indexOfText(codexNodes, "Disabled")).toBeGreaterThanOrEqual(0);
  });

  it("composes the row as icon, label, status, model count, switch, then settings cog", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();

    render();

    const row = findRow("Claude provider details");
    const nodes = descendants(row);
    expect(indexOfMatches(nodes, '[data-icon="ChevronRight"]')).toBe(-1);
    const icon = indexOfMatches(nodes, '[data-icon="provider-claude"]');
    const label = indexOfText(nodes, "Claude");
    const status = indexOfText(nodes, "Available");
    const modelCount = indexOfText(nodes, "3 models");
    const switchEl = indexOfMatches(nodes, '[role="switch"]');
    const cog = indexOfMatches(nodes, '[data-icon="Settings"]');

    expect(icon).toBeGreaterThanOrEqual(0);
    expect(label).toBeGreaterThan(icon);
    expect(status).toBeGreaterThan(label);
    expect(modelCount).toBeGreaterThan(status);
    expect(switchEl).toBeGreaterThan(modelCount);
    expect(cog).toBeGreaterThan(switchEl);
  });

  it("does not show the settings cog for a provider that is not installed", () => {
    snapshotState.entries = [disabledCodexEntry];
    configState.config = makeConfig({ codex: { enabled: false } });

    render();

    const row = findRow("Codex provider details");
    const nodes = descendants(row);
    expect(indexOfMatches(nodes, '[data-icon="Settings"]')).toBe(-1);
  });

  it("badges a provider whose CLI has a newer release published", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();
    providerUpdateState.entries = [
      { provider: "claude", status: "update-available", updatable: true },
    ];

    render();

    expect(container?.querySelector('[data-testid="provider-update-badge-claude"]')).not.toBeNull();
  });

  it("does not badge a provider that is already current", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();
    providerUpdateState.entries = [{ provider: "claude", status: "up-to-date", updatable: true }];

    render();

    expect(container?.querySelector('[data-testid="provider-update-badge-claude"]')).toBeNull();
  });

  it("does not badge a provider Frogg cannot install, even with a newer release", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();
    providerUpdateState.entries = [
      { provider: "claude", status: "update-available", updatable: false },
    ];

    render();

    expect(container?.querySelector('[data-testid="provider-update-badge-claude"]')).toBeNull();
  });

  it("opens the settings modal when the cog is pressed without triggering the row press", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();

    render();

    expect(container?.querySelector('[data-testid="provider-settings-modal"]')).toBeNull();

    const cogButton = container?.querySelector<HTMLElement>('[aria-label="Claude settings"]');
    expect(cogButton).not.toBeNull();

    act(() => {
      cogButton?.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
    });

    expect(openProviderSettingsMock).not.toHaveBeenCalled();
    const modal = container?.querySelector('[data-testid="provider-settings-modal"]');
    expect(modal).not.toBeNull();
    expect(modal?.textContent).toBe("claude");
  });

  it("opens the settings modal when the outer row is pressed for a disabled provider", () => {
    snapshotState.entries = [disabledCodexEntry];
    configState.config = makeConfig({ codex: { enabled: false } });

    render();

    expect(container?.querySelector('[data-testid="provider-settings-modal"]')).toBeNull();

    const row = findRow("Codex provider details");
    act(() => {
      row.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
    });

    expect(openProviderSettingsMock).not.toHaveBeenCalled();
    const modal = container?.querySelector('[data-testid="provider-settings-modal"]');
    expect(modal).not.toBeNull();
    expect(modal?.textContent).toBe("codex");
  });

  it("toggles the provider enabled flag through patchConfig when the switch is pressed", async () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();

    render();

    const row = findRow("Claude provider details");
    const switchEl = row.querySelector<HTMLElement>('[role="switch"]');
    expect(switchEl).not.toBeNull();
    expect(switchEl?.getAttribute("aria-checked")).toBe("true");

    await act(async () => {
      switchEl?.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
    });

    expect(patchConfigMock).toHaveBeenCalledTimes(1);
    expect(patchConfigMock).toHaveBeenCalledWith({
      providers: { claude: { enabled: false } },
    });
  });
  it("keeps hidden providers out of the list until revealed, then enables them explicitly", async () => {
    const hiddenPi: ProviderSnapshotEntry = {
      provider: "pi",
      status: "ready",
      enabled: true,
      hidden: true,
      label: "Pi",
      defaultModeId: null,
      modes: [],
    };
    snapshotState.entries = [claudeEntry, hiddenPi];
    configState.config = makeConfig({ pi: { hidden: true } });

    render();

    expect(container?.textContent).not.toContain("Pi");
    const toggle = container?.querySelector<HTMLElement>(
      '[data-testid="providers-show-hidden-toggle"]',
    );
    expect(toggle?.textContent).toBe("Show hidden providers (1)");

    await act(async () => {
      toggle?.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
    });

    const row = findRow("Pi provider details");
    expect(toggle?.textContent).toBe("Hide hidden providers");
    const switchEl = row.querySelector<HTMLElement>('[role="switch"]');
    expect(switchEl?.getAttribute("aria-checked")).toBe("false");

    await act(async () => {
      switchEl?.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
    });

    expect(patchConfigMock).toHaveBeenCalledWith({
      providers: { pi: { enabled: true } },
    });
  });

  it("renders no hidden-providers control when nothing is hidden", () => {
    snapshotState.entries = [claudeEntry];
    configState.config = makeConfig();

    render();

    expect(container?.querySelector('[data-testid="providers-show-hidden-toggle"]')).toBeNull();
  });
});
