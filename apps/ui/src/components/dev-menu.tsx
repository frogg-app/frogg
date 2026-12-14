/**
 * COMPAT(devDaemonRebuild): added in v1.6.7.
 *
 * Dev builds at a glance, for developer options: a "Dev" menu at the top of the main panel whose
 * trigger carries a status dot each for the dev daemon and its web app (running, out of date,
 * rebuilding, stopped). Its sections show and rebuild the daemon and web app of the dev build for
 * the session in view, and one block starts or stops that build. Dev builds running for other
 * sessions are listed below. In a dev build's own web app it manages that build.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { brand } from "@frogg/branding";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import type { DaemonDevBuild, DaemonDevDaemonCheckout } from "@frogg/protocol/messages";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useHosts } from "@/runtime/host-runtime";
import { siblingDaemonWebUrl } from "@/screens/settings/developer/daemon-web-url";
import { useActiveWorkspaceSelection } from "@/stores/navigation-active-workspace-store";
import { useSessionStore } from "@/stores/session-store";
import { useWorkspace } from "@/stores/session-store-hooks";
import type { HostProfile } from "@/types/host-connection";
import {
  openPairedWebUrl,
  type WebUiPairingTarget,
} from "@/screens/settings/developer/open-web-ui-button";
import { devBuildDotTones } from "./dev-builds/dev-build-dot";
import {
  devBuildTone,
  useDevBuilds,
  useDevBuildsEnabled,
  type DevBuildTone,
} from "./dev-builds/use-dev-builds";

type Tone = DevBuildTone | "stopped";

interface DevMenuItem {
  id: string;
  label: string;
  description?: string;
  disabled?: boolean;
  onSelect?: () => void;
}

type DevAction = "launch" | "stop" | "rebuildDaemon" | "restartWeb";
type Perform = (action: DevAction, cwd: string) => void;
type Pending = { cwd: string; action: DevAction } | null;

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function invoke(client: DaemonClient, action: DevAction, cwd: string) {
  switch (action) {
    case "launch":
      return client.startDevDaemon(cwd);
    case "stop":
      return client.stopDevDaemon(cwd);
    case "rebuildDaemon":
      return client.rebuildDevDaemon("daemon", cwd);
    case "restartWeb":
      return client.rebuildDevDaemon("web", cwd);
  }
}

/** Opens a dev build's web app paired with its daemon, minted by the host that launched it. */
function pairingOf(host: HostProfile, build: DaemonDevBuild, isSelf: boolean) {
  if (!build.daemonPort) return null;
  return {
    host,
    daemonPort: build.daemonPort,
    anchorIsTarget: isSelf,
    viaDevDaemonAnchor: true,
    devBuildCwd: build.cwd,
  } satisfies WebUiPairingTarget;
}

function webUrlOf(host: HostProfile, build: DaemonDevBuild): string | null {
  return build.webReady && build.webPort ? siblingDaemonWebUrl(host, build.webPort) : null;
}

export function DevMenu() {
  const enabled = useDevBuildsEnabled();
  const hosts = useHosts();
  const selection = useActiveWorkspaceSelection();
  const workspace = useWorkspace(selection?.serverId ?? null, selection?.workspaceId ?? null);
  // The session's own host when it launches dev builds, else the first that does (in a dev
  // build's web app, the dev build itself).
  const serverId = useSessionStore((state) => {
    const manages = (id: string) =>
      state.sessions[id]?.serverInfo?.features?.devDaemonRebuild === true;
    if (selection && manages(selection.serverId)) return selection.serverId;
    return hosts.find((host) => manages(host.serverId))?.serverId ?? null;
  });
  const host = hosts.find((candidate) => candidate.serverId === serverId) ?? null;
  if (!enabled || !host) return null;
  const cwd = selection?.serverId === host.serverId ? workspace?.workspaceDirectory || null : null;
  return <DevMenuForHost host={host} cwd={cwd} />;
}

function DevMenuForHost({ host, cwd }: { host: HostProfile; cwd: string | null }) {
  const { t } = useTranslation();
  const { snapshot, refresh, client } = useDevBuilds(host.serverId);
  const [actionError, setActionError] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const perform = useCallback<Perform>(
    (action, target) => {
      if (!client) return;
      setPending({ cwd: target, action });
      setActionError(null);
      void (async () => {
        try {
          const result = await invoke(client, action, target);
          if (mounted.current && result.error) setActionError(result.error);
        } catch (error) {
          if (mounted.current) setActionError(errorText(error));
        }
        if (!mounted.current) return;
        setPending(null);
        refresh();
      })();
    },
    [client, refresh],
  );

  const status = snapshot?.status ?? null;
  const instances = useMemo(() => snapshot?.instances ?? [], [snapshot]);
  // In a dev build's web app, the session in view belongs to it; manage the build itself.
  const scope = status?.selfCwd ?? cwd;
  const current = instances.find((instance) => instance.cwd === scope) ?? null;
  const isSelf = Boolean(current && status?.selfCwd === current.cwd);
  const others = instances.filter((instance) => instance !== current);

  // dev:live runs the daemon and its web app together, so one block starts and stops both.
  const lifecycleItems = useMemo<DevMenuItem[]>(() => {
    if (!status) return [];
    if (current) {
      if (isSelf) return [];
      return [
        {
          id: "stop",
          label: t("devBar.stop"),
          disabled: pending !== null,
          onSelect: () => perform("stop", current.cwd),
        },
      ];
    }
    const running = new Set(instances.map((instance) => instance.cwd));
    const startable = status.checkouts
      .filter((checkout) => !running.has(checkout.cwd))
      .toSorted((a, b) => Number(b.cwd === scope) - Number(a.cwd === scope));
    if (startable.length === 0) {
      return status.checkouts.length === 0
        ? [{ id: "no-checkouts", label: t("devBar.noCheckouts"), disabled: true }]
        : [];
    }
    return startable.map((checkout) => ({
      id: `start-${checkout.cwd}`,
      label: t("devBar.startIn", { name: checkout.name }),
      description: blockedHint(checkout, t) ?? checkout.branch ?? checkout.cwd,
      disabled: pending !== null || blockedHint(checkout, t) !== null,
      onSelect: () => perform("launch", checkout.cwd),
    }));
  }, [current, instances, isSelf, pending, perform, scope, status, t]);

  const daemonItems = useMemo<DevMenuItem[]>(() => {
    if (!current?.canRebuild) return [];
    return [
      {
        id: "rebuild-daemon",
        label: t("devBar.rebuildDaemon"),
        disabled: Boolean(current.busy),
        onSelect: () => perform("rebuildDaemon", current.cwd),
      },
    ];
  }, [current, perform, t]);

  const webItems = useMemo<DevMenuItem[]>(() => {
    if (!current) return [];
    const items: DevMenuItem[] = [];
    const webUrl = webUrlOf(host, current);
    if (webUrl) {
      const pairing = pairingOf(host, current, isSelf);
      items.push({
        id: "open-web",
        label: t("devBar.openWeb"),
        description: webUrl,
        onSelect: () => void openPairedWebUrl(webUrl, pairing),
      });
    }
    if (current.canRebuild) {
      items.push({
        id: "restart-web",
        label: t("devBar.restartWeb"),
        disabled: Boolean(current.busy),
        onSelect: () => perform("restartWeb", current.cwd),
      });
    }
    return items;
  }, [current, host, isSelf, perform, t]);

  if (!status?.supported || !client) return null;

  const tones: { daemon: Tone; web: Tone } = current
    ? tonesOf(current, pending)
    : { daemon: "stopped", web: "stopped" };
  const notes = [
    ...(current?.lastError ? [t("devBar.lastError", { error: current.lastError })] : []),
    ...(actionError ? [actionError] : []),
    ...(current?.behindMain ? [t("devBar.behindMain", { count: current.behindMain })] : []),
  ];
  const daemonDotStyle = [styles.dot, devBuildDotTones[tones.daemon]];
  const webDotStyle = [styles.dot, devBuildDotTones[tones.web]];

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        accessibilityRole="button"
        accessibilityLabel={`${t("devBar.daemon")}: ${t(`devBar.tone.${tones.daemon}`)}, ${t("devBar.web")}: ${t(`devBar.tone.${tones.web}`)}`}
        testID="dev-menu"
        style={styles.trigger}
      >
        <View style={daemonDotStyle} />
        <View style={webDotStyle} />
        <Text style={styles.triggerText} numberOfLines={1}>
          {t("devBar.menu")}
        </Text>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" offset={6} minWidth={260} sheetTitle={t("devBar.menu")}>
        <DevMenuSection
          testID="dev-menu-daemon"
          label={current?.branch ? `${t("devBar.daemon")} · ${current.branch}` : t("devBar.daemon")}
          tone={tones.daemon}
          stale={current?.daemonStale ?? []}
          notes={notes}
          items={daemonItems}
        />
        <DropdownMenuSeparator />
        <DevMenuSection
          testID="dev-menu-web"
          label={t("devBar.web")}
          tone={tones.web}
          stale={current?.webStale ?? []}
          notes={[]}
          items={webItems}
        />
        {lifecycleItems.length > 0 ? <DropdownMenuSeparator /> : null}
        {lifecycleItems.map((item) => (
          <DropdownMenuItem
            key={item.id}
            testID={`dev-menu-${item.id}`}
            disabled={item.disabled}
            description={item.description}
            onSelect={item.onSelect}
          >
            {item.label}
          </DropdownMenuItem>
        ))}
        <OtherBuilds
          host={host}
          builds={others}
          selfCwd={status.selfCwd ?? null}
          separate
          perform={perform}
        />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** Why a checkout cannot start a dev build, or null when it can (or the host doesn't say). */
function blockedHint(checkout: DaemonDevDaemonCheckout, t: TFunction): string | null {
  if (checkout.readiness === "needs_deps") return t("settings.developer.devDaemon.needsDeps");
  if (checkout.readiness === "noexec") {
    return t("settings.developer.devDaemon.noexec", { worktrees: `~/${brand.homeDir}/worktrees` });
  }
  return null;
}

function tonesOf(build: DaemonDevBuild, pending: Pending): { daemon: Tone; web: Tone } {
  const pendingTarget = pending?.action === "restartWeb" ? "web" : "daemon";
  const busy = build.busy ?? (pending?.cwd === build.cwd ? pendingTarget : null);
  return {
    daemon: devBuildTone({
      busy: busy === "daemon",
      running: build.ready,
      stale: build.daemonStale.length > 0,
    }),
    web: devBuildTone({
      busy: busy === "web",
      running: build.webReady,
      stale: build.webStale.length > 0,
    }),
  };
}

function DevMenuSection({
  testID,
  label,
  tone,
  stale,
  notes,
  items,
}: {
  testID: string;
  label: string;
  tone: Tone;
  stale: string[];
  notes: string[];
  items: DevMenuItem[];
}) {
  const { t } = useTranslation();
  return (
    <>
      <DropdownMenuLabel testID={testID}>{label}</DropdownMenuLabel>
      <DropdownMenuItem disabled description={stale.join(" · ") || undefined}>
        {t(`devBar.tone.${tone}`)}
      </DropdownMenuItem>
      {notes.map((note) => (
        <DropdownMenuItem key={note} disabled>
          {note}
        </DropdownMenuItem>
      ))}
      {items.map((item) => (
        <DropdownMenuItem
          key={item.id}
          testID={`${testID}-${item.id}`}
          disabled={item.disabled}
          description={item.description}
          onSelect={item.onSelect}
        >
          {item.label}
        </DropdownMenuItem>
      ))}
    </>
  );
}

function OtherBuilds({
  host,
  builds,
  selfCwd,
  separate,
  perform,
}: {
  host: HostProfile;
  builds: DaemonDevBuild[];
  selfCwd: string | null;
  separate: boolean;
  perform: Perform;
}) {
  const { t } = useTranslation();
  if (builds.length === 0) return null;
  return (
    <>
      {separate ? <DropdownMenuSeparator /> : null}
      <DropdownMenuLabel testID="dev-menu-others">{t("devBar.others")}</DropdownMenuLabel>
      {builds.map((build) => (
        <OtherBuild
          key={build.cwd}
          host={host}
          build={build}
          canStop={selfCwd !== build.cwd}
          perform={perform}
        />
      ))}
    </>
  );
}

function OtherBuild({
  host,
  build,
  canStop,
  perform,
}: {
  host: HostProfile;
  build: DaemonDevBuild;
  canStop: boolean;
  perform: Perform;
}) {
  const { t } = useTranslation();
  const webUrl = webUrlOf(host, build);
  const description = build.branch ?? build.cwd;
  return (
    <>
      {webUrl ? (
        <OpenItem url={webUrl} pairing={pairingOf(host, build, false)} description={description}>
          {t("devBar.openNamed", { name: build.name })}
        </OpenItem>
      ) : null}
      {canStop ? (
        <ActionItem
          action="stop"
          cwd={build.cwd}
          perform={perform}
          description={webUrl ? undefined : description}
        >
          {t("devBar.stopNamed", { name: build.name })}
        </ActionItem>
      ) : null}
    </>
  );
}

function ActionItem({
  action,
  cwd,
  perform,
  testID,
  description,
  disabled,
  children,
}: {
  action: DevAction;
  cwd: string;
  perform: Perform;
  testID?: string;
  description?: string;
  disabled?: boolean;
  children: string;
}) {
  const handleSelect = useCallback(() => perform(action, cwd), [action, cwd, perform]);
  return (
    <DropdownMenuItem
      testID={testID}
      description={description}
      disabled={disabled}
      onSelect={handleSelect}
    >
      {children}
    </DropdownMenuItem>
  );
}

function OpenItem({
  url,
  pairing,
  description,
  testID,
  children,
}: {
  url: string;
  pairing: WebUiPairingTarget | null;
  description?: string;
  testID?: string;
  children: string;
}) {
  const handleSelect = useCallback(() => void openPairedWebUrl(url, pairing), [pairing, url]);
  return (
    <DropdownMenuItem testID={testID} description={description} onSelect={handleSelect}>
      {children}
    </DropdownMenuItem>
  );
}

const styles = StyleSheet.create((theme) => ({
  trigger: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 2,
    borderRadius: theme.borderRadius.full,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  triggerText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginLeft: 2,
  },
  dot: {
    width: 6,
    height: 6,
    borderRadius: 3,
  },
}));
