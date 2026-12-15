// @vitest-environment jsdom
import React from "react";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "@/localisation/resources/en";
import type { DiscoveredServer } from "@/network-scan/types";

const mocks = vi.hoisted(() => ({ scan: vi.fn(), local: vi.fn() }));
// A brand that turned local-network scanning off at build time.
vi.mock("@/network-scan/discovery", () => ({ isNetworkScanEnabled: false }));
vi.mock("@/network-scan/use-network-scan", () => ({
  useNetworkScan: mocks.scan,
}));
vi.mock("@/network-scan/use-local-daemon", () => ({
  useLocalDaemon: mocks.local,
}));
vi.mock("./add-host-connection-errors", () => ({
  formatConnectionFailureMessage: vi.fn(),
  isCredentialRequiredError: () => false,
}));
vi.mock("@/hosts/add-host-flow", () => ({ openAddHostFlow: vi.fn() }));
vi.mock("@/runtime/host-runtime", () => ({
  useHosts: () => [],
  useHostRuntimeConnectionStatuses: () => new Map(),
  useHostMutations: () => ({ probeAndUpsertDirectConnection: vi.fn() }),
}));
vi.mock("react-native-unistyles", () => ({
  StyleSheet: { create: () => ({}) },
  withUnistyles: (component: unknown) => component,
}));
vi.mock("lucide-react-native", () => ({ RefreshCw: () => null }));
vi.mock("@/components/ui/loading-spinner", () => ({
  LoadingSpinner: () => null,
}));
vi.mock("@/components/ui/button", () => ({
  Button: ({ children, onPress }: React.PropsWithChildren<{ onPress: () => void }>) => (
    <button type="button" onClick={onPress}>
      {children}
    </button>
  ),
}));

const { NetworkServersList } = await import("./network-servers-list");

const localDaemon: DiscoveredServer = {
  ip: "127.0.0.1",
  port: 9999,
  endpoint: "127.0.0.1:9999",
  hostname: "this-machine",
  version: "1.4.1",
  serverId: "srv_local",
  source: "identity",
  pairingRequired: false,
  originAllowed: null,
};

const i18n = createInstance();
await i18n.init({
  lng: "en",
  resources: { en: { translation: en } },
  interpolation: { escapeValue: false },
});

function renderList() {
  return render(
    <I18nextProvider i18n={i18n}>
      <NetworkServersList onConnected={vi.fn()} />
    </I18nextProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("NetworkServersList with network scanning disabled by the brand", () => {
  it("never scans and never invites the user to scan", async () => {
    mocks.local.mockReturnValue({
      status: "absent",
      server: null,
      recheck: vi.fn(),
    });
    const { container } = renderList();
    await waitFor(() => expect(container.textContent).toBe(""));
    expect(mocks.scan).not.toHaveBeenCalled();
    // No heading, no empty state, no scan or rescan affordance of any kind.
    expect(container.querySelector('[data-testid="network-scan"]')).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    for (const label of Object.values(en.pairing.networkScan)) {
      if (typeof label === "string" && !label.includes("{{"))
        expect(container.textContent).not.toContain(label);
    }
  });

  it("still finds a daemon on this machine and offers to connect to it", async () => {
    mocks.local.mockReturnValue({
      status: "found",
      server: localDaemon,
      recheck: vi.fn(),
    });
    renderList();
    expect(await screen.findByText("On this computer")).toBeTruthy();
    expect(screen.getByText("this-machine")).toBeTruthy();
    expect(screen.getByText("127.0.0.1:9999 · v1.4.1")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Connect" })).toBeTruthy();
    expect(mocks.scan).not.toHaveBeenCalled();
  });
});
