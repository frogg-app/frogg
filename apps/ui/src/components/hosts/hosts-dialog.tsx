import { useCallback, useMemo, useState, type ReactElement } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View, type PressableStateCallbackType } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import {
  ChevronRight,
  ClipboardPaste,
  Link2,
  Rocket,
  Trash2,
  type LucideIcon,
} from "lucide-react-native";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import {
  isDeployAddHostAvailable,
  isSshAddHostDesktopOnly,
} from "@/components/add-host-method-modal";
import { HostStatusDot } from "@/components/host-status-dot";
import { formatActiveConnectionLabel } from "@/components/hosts/host-picker";
import { useLocalDaemonServerId } from "@/hooks/use-is-local-daemon";
import { openAddHostFlow, type AddHostStep } from "@/hosts/add-host-flow";
import { openHostSettings } from "@/navigation/settings-navigation";
import { useHostRuntimeSnapshot, useHosts } from "@/runtime/host-runtime";
import { RemoveHostConfirmSheet } from "@/screens/settings/host-page";
import { useSessionStore } from "@/stores/session-store";
import { orderHostsLocalFirst } from "@/types/host-connection";
import type { Theme } from "@/styles/theme";

function TintedIcon({
  Icon,
  size,
  color = "",
}: {
  Icon: LucideIcon;
  size: number;
  color?: string;
}) {
  return <Icon size={size} strokeWidth={1.6} color={color} />;
}
const ThemedIcon = withUnistyles(TintedIcon);
const SELECTED = { selected: true };
const UNSELECTED = { selected: false };
const DISABLED = { disabled: true };
const ENABLED = { disabled: false };
function trashStyle({ hovered, focused }: PressState) {
  return [styles.trash, (hovered || focused) && styles.hover];
}
type PressState = PressableStateCallbackType & { hovered?: boolean; focused?: boolean };
const mutedTint = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const fgTint = (theme: Theme) => ({ color: theme.colors.foreground });
const dangerTint = (theme: Theme) => ({ color: theme.colors.destructive });

interface HostsDialogProps {
  visible: boolean;
  onClose: () => void;
  /** The host the current screen belongs to; marked "active". */
  activeServerId: string | null;
}

interface RemovingHost {
  serverId: string;
  label: string;
}

interface AddOption {
  step: AddHostStep;
  icon: LucideIcon;
  key: "address" | "pairLink" | "deploy";
  disabledReason?: string;
}

/**
 * The rail's Hosts dialog: your hosts (open one, or remove it), then the ways
 * to add one. Each add option hands off to the existing add-host flow.
 */
export function HostsDialog({ visible, onClose, activeServerId }: HostsDialogProps): ReactElement {
  const { t } = useTranslation();
  const header = useMemo<SheetHeader>(() => ({ title: t("sidebar.hostsMenu.trigger") }), [t]);
  const localServerId = useLocalDaemonServerId();
  const [removing, setRemoving] = useState<RemovingHost | null>(null);
  const handleCloseRemove = useCallback(() => setRemoving(null), []);
  const handleOpenHost = useCallback(
    (serverId: string) => {
      onClose();
      openHostSettings(serverId);
    },
    [onClose],
  );
  const handleAdd = useCallback(
    (step: AddHostStep) => {
      onClose();
      openAddHostFlow(step);
    },
    [onClose],
  );
  return (
    <>
      <AdaptiveModalSheet
        header={header}
        visible={visible && removing === null}
        onClose={onClose}
        desktopMaxWidth={520}
        testID="hosts-dialog"
        closeButtonTestID="hosts-dialog-close"
      >
        <HostsPanel
          activeServerId={activeServerId}
          onOpenHost={handleOpenHost}
          onAdd={handleAdd}
          onRemove={setRemoving}
        />
      </AdaptiveModalSheet>
      {visible && removing ? (
        <RemoveHostConfirmSheet
          host={removing}
          isLocalDaemon={removing.serverId === localServerId}
          onClose={handleCloseRemove}
        />
      ) : null}
    </>
  );
}

interface HostsPanelProps {
  activeServerId: string | null;
  /** The host shown beside the list (Hosts page); highlighted. */
  selectedServerId?: string | null;
  onOpenHost: (serverId: string) => void;
  onAdd: (step: AddHostStep) => void;
  /** Handle removal outside the panel; otherwise the panel shows its own confirm sheet. */
  onRemove?: (host: RemovingHost) => void;
  /** Rendered between the host list and the add options (e.g. a network scan). */
  middle?: ReactElement | null;
}

/** The hosts list plus the ways to add one; shared by the dialog and the Hosts page. */
export function HostsPanel({
  activeServerId,
  selectedServerId = null,
  onOpenHost,
  onAdd,
  onRemove,
  middle = null,
}: HostsPanelProps): ReactElement {
  const { t } = useTranslation();
  const hosts = useHosts();
  const localServerId = useLocalDaemonServerId();
  const orderedHosts = useMemo(
    () => orderHostsLocalFirst(hosts, localServerId),
    [hosts, localServerId],
  );
  const [removing, setRemoving] = useState<RemovingHost | null>(null);

  const options = useMemo<AddOption[]>(() => {
    const list: AddOption[] = [
      { step: "direct", icon: Link2, key: "address" },
      { step: "pair-link", icon: ClipboardPaste, key: "pairLink" },
    ];
    if (isDeployAddHostAvailable()) list.push({ step: "deploy", icon: Rocket, key: "deploy" });
    else if (isSshAddHostDesktopOnly())
      list.push({
        step: "deploy",
        icon: Rocket,
        key: "deploy",
        disabledReason: t("pairing.connectionMethods.desktopOnly"),
      });
    return list;
  }, [t]);

  const handleCloseRemove = useCallback(() => setRemoving(null), []);

  return (
    <>
      <View style={styles.list} role="list">
        {orderedHosts.length === 0 ? (
          <Text style={styles.empty}>{t("sidebar.hostsMenu.noHosts")}</Text>
        ) : null}
        {orderedHosts.map((host) => (
          <HostCard
            key={host.serverId}
            serverId={host.serverId}
            label={host.label?.trim() || host.serverId}
            active={host.serverId === activeServerId}
            selected={host.serverId === selectedServerId}
            onOpen={onOpenHost}
            onRemove={onRemove ?? setRemoving}
          />
        ))}
      </View>
      {middle}
      <View style={styles.divider} />
      <Text style={styles.heading} role="heading">
        {t("sidebar.hostsMenu.addHost")}
      </Text>
      <View style={styles.list}>
        {options.map((option) => (
          <AddOptionCard key={option.key} option={option} onAdd={onAdd} />
        ))}
      </View>
      {!onRemove && removing ? (
        <RemoveHostConfirmSheet
          host={removing}
          isLocalDaemon={removing.serverId === localServerId}
          onClose={handleCloseRemove}
        />
      ) : null}
    </>
  );
}

function HostCard({
  serverId,
  label,
  active,
  selected = false,
  onOpen,
  onRemove,
}: {
  serverId: string;
  label: string;
  active: boolean;
  selected?: boolean;
  onOpen: (serverId: string) => void;
  onRemove: (host: { serverId: string; label: string }) => void;
}): ReactElement {
  const { t } = useTranslation();
  const activeConnection = useHostRuntimeSnapshot(serverId)?.activeConnection ?? null;
  const version = useSessionStore((state) => state.sessions[serverId]?.serverInfo?.version ?? null);
  const sessionCount = useSessionStore((state) => state.sessions[serverId]?.agents?.size ?? 0);
  const meta = [
    activeConnection ? formatActiveConnectionLabel(activeConnection) : null,
    version,
    sessionCount > 0 ? t("hostsPage.sessionCount", { count: sessionCount }) : null,
  ]
    .filter(Boolean)
    .join(" · ");
  const handleOpen = useCallback(() => onOpen(serverId), [onOpen, serverId]);
  const handleRemove = useCallback(
    () => onRemove({ serverId, label }),
    [label, onRemove, serverId],
  );
  return (
    <View
      style={[styles.card, active && styles.cardActive, selected && styles.cardSelected]}
      role="listitem"
    >
      <Pressable
        onPress={handleOpen}
        accessibilityRole="button"
        accessibilityLabel={label}
        accessibilityState={active || selected ? SELECTED : UNSELECTED}
        testID={`hosts-dialog-host-${serverId}`}
        style={styles.cardMain}
      >
        {({ hovered, focused }: PressState) => (
          <View style={[styles.cardRow, (hovered || focused) && styles.hover]}>
            <View style={styles.dotSlot}>
              <HostStatusDot serverId={serverId} />
            </View>
            <View style={styles.body}>
              <Text style={styles.title} numberOfLines={1}>
                {label}
              </Text>
              {meta ? (
                <Text style={styles.mono} numberOfLines={1}>
                  {meta}
                </Text>
              ) : null}
            </View>
            {active ? (
              <Text style={styles.activeLabel}>{t("sidebar.hostsMenu.active")}</Text>
            ) : null}
          </View>
        )}
      </Pressable>
      <Pressable
        onPress={handleRemove}
        accessibilityRole="button"
        accessibilityLabel={t("sidebar.hostsMenu.remove", { name: label })}
        testID={`hosts-dialog-remove-${serverId}`}
        style={trashStyle}
      >
        {({ hovered }: PressState) => (
          <ThemedIcon Icon={Trash2} size={15} uniProps={hovered ? dangerTint : mutedTint} />
        )}
      </Pressable>
    </View>
  );
}

function AddOptionCard({
  option,
  onAdd,
}: {
  option: AddOption;
  onAdd: (step: AddHostStep) => void;
}): ReactElement {
  const { t } = useTranslation();
  const disabled = option.disabledReason !== undefined;
  const handlePress = useCallback(() => onAdd(option.step), [onAdd, option.step]);
  const title = t(`sidebar.hostsMenu.options.${option.key}.title`);
  return (
    <Pressable
      onPress={handlePress}
      disabled={disabled}
      accessibilityRole="button"
      accessibilityLabel={title}
      accessibilityHint={option.disabledReason}
      accessibilityState={disabled ? DISABLED : ENABLED}
      testID={`hosts-dialog-add-${option.step}`}
      style={[styles.card, disabled && styles.disabled]}
    >
      {({ hovered, focused }: PressState) => (
        <View style={[styles.cardRow, !disabled && (hovered || focused) && styles.hover]}>
          <View style={styles.tile}>
            <ThemedIcon Icon={option.icon} size={16} uniProps={fgTint} />
          </View>
          <View style={styles.body}>
            <View style={styles.titleRow}>
              <Text style={styles.title} numberOfLines={1}>
                {title}
              </Text>
              <Text style={styles.tag} numberOfLines={1}>
                {t(`sidebar.hostsMenu.options.${option.key}.tag`)}
              </Text>
            </View>
            <Text style={styles.desc}>
              {option.disabledReason ?? t(`sidebar.hostsMenu.options.${option.key}.description`)}
            </Text>
          </View>
          <ThemedIcon Icon={ChevronRight} size={15} uniProps={mutedTint} />
        </View>
      )}
    </Pressable>
  );
}

const styles = StyleSheet.create((theme) => ({
  list: { gap: theme.spacing[2] },
  empty: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  divider: {
    height: 1,
    backgroundColor: theme.colors.border,
    marginVertical: theme.spacing[4],
  },
  heading: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    marginBottom: theme.spacing[2],
  },
  card: {
    flexDirection: "row",
    alignItems: "stretch",
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    overflow: "hidden",
  },
  cardActive: { borderColor: theme.colors.borderAccent },
  cardSelected: { backgroundColor: theme.colors.surface2 },
  cardMain: { flex: 1 },
  cardRow: {
    flex: 1,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[3],
  },
  hover: { backgroundColor: theme.colors.surface2 },
  disabled: { opacity: 0.5 },
  dotSlot: { width: 16, alignItems: "center", justifyContent: "center" },
  body: { flex: 1, minWidth: 0, gap: 2 },
  titleRow: { flexDirection: "row", alignItems: "center", gap: theme.spacing[2] },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
    flexShrink: 1,
  },
  mono: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.code,
    fontFamily: theme.fontFamily.mono,
  },
  tag: {
    color: theme.colors.foregroundMuted,
    fontSize: 11,
    fontFamily: theme.fontFamily.mono,
    paddingHorizontal: theme.spacing[1.5],
    paddingVertical: 1,
    borderRadius: theme.borderRadius.base,
    backgroundColor: theme.colors.surface2,
  },
  desc: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  activeLabel: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  tile: {
    width: 32,
    height: 32,
    borderRadius: theme.borderRadius.md,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  trash: {
    width: 40,
    alignItems: "center",
    justifyContent: "center",
  },
}));
