import { useCallback, useMemo, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { useMutation } from "@tanstack/react-query";
import { Trash2 } from "lucide-react-native";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { useFetchQuery } from "@/data/query";
import { i18n } from "@/localisation/i18next";
import { useHostFeature } from "@/runtime/host-features";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { settingsStyles } from "@/styles/settings";
import { confirmDialog } from "@/utils/confirm-dialog";
import {
  buildDraftUploadDeviceRows,
  buildReleaseDeviceDialog,
  type DraftUploadDeviceRow,
} from "./draft-upload-devices";

type ReleaseResult =
  | { kind: "success"; device: string; count: number }
  | { kind: "error"; device: string; message: string };

/**
 * COMPAT(uploadDraftClaims): files held by unsent drafts, per device. A device that stopped
 * connecting keeps its files until a person releases them here or with `uploads release-device`.
 */
export function DraftUploadDevicesCard({ serverId }: { serverId: string }) {
  const { t } = useTranslation();
  const supported = useHostFeature(serverId, "uploadDraftClaims");
  const client = useHostRuntimeClient(serverId);
  const [result, setResult] = useState<ReleaseResult | null>(null);

  const query = useFetchQuery({
    queryKey: ["host-resources", serverId, "draft-uploads"],
    enabled: supported && Boolean(client),
    dataShape: "value",
    staleTimeMs: 0,
    retry: false,
    queryFn: async () => {
      if (!client) throw new Error(i18n.t("common.errors.daemonClientUnavailable"));
      const audit = await client.auditUploads();
      if (audit.error) throw new Error(audit.error);
      return audit;
    },
  });
  const rows = useMemo(
    () => (query.data ? buildDraftUploadDeviceRows(query.data) : []),
    [query.data],
  );

  const refetch = query.refetch;
  const release = useMutation({
    mutationFn: async (row: DraftUploadDeviceRow) => {
      if (!client) throw new Error(i18n.t("common.errors.daemonClientUnavailable"));
      const payload = await client.releaseUploadDevice(row.deviceKey);
      if (payload.error) throw new Error(payload.error);
      return payload.releasedUploadIds.length;
    },
    onSuccess: (count, row) => {
      setResult({ kind: "success", device: row.label, count });
      void refetch();
    },
    onError: (error, row) => {
      setResult({
        kind: "error",
        device: row.label,
        message: error instanceof Error ? error.message : String(error),
      });
    },
  });
  const mutate = release.mutate;
  const handleRelease = useCallback(
    (row: DraftUploadDeviceRow) => {
      void confirmDialog(buildReleaseDeviceDialog(row)).then((confirmed) => {
        if (!confirmed) return false;
        setResult(null);
        mutate(row);
        return true;
      });
    },
    [mutate],
  );

  if (!supported || !query.data) return null;
  if (query.data.unreadable) {
    return (
      <Alert
        variant="error"
        title={t("settings.host.resources.draftUploads.title")}
        description={t("settings.host.resources.draftUploads.unreadable", {
          reason: query.data.unreadable,
        })}
        testID="host-page-draft-uploads-unreadable"
      />
    );
  }
  if (rows.length === 0 && !result) return null;

  return (
    <View style={settingsStyles.card} testID="host-page-draft-uploads">
      <View style={settingsStyles.row}>
        <View style={settingsStyles.rowContent}>
          <Text style={settingsStyles.rowTitle}>
            {t("settings.host.resources.draftUploads.title")}
          </Text>
          <Text style={settingsStyles.rowHint}>
            {t("settings.host.resources.draftUploads.hint")}
          </Text>
        </View>
      </View>
      {result ? (
        <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
          <Alert
            variant={result.kind === "success" ? "success" : "error"}
            description={
              result.kind === "success"
                ? t("settings.host.resources.draftUploads.releaseSuccess", {
                    device: result.device,
                    count: result.count,
                  })
                : t("settings.host.resources.draftUploads.releaseFailed", {
                    device: result.device,
                    error: result.message,
                  })
            }
            testID="host-page-draft-uploads-result"
          />
        </View>
      ) : null}
      {rows.map((row) => (
        <DraftUploadDeviceRowView
          key={row.deviceKey}
          row={row}
          releasing={release.isPending && release.variables?.deviceKey === row.deviceKey}
          disabled={release.isPending}
          onRelease={handleRelease}
        />
      ))}
    </View>
  );
}

function DraftUploadDeviceRowView({
  row,
  releasing,
  disabled,
  onRelease,
}: {
  row: DraftUploadDeviceRow;
  releasing: boolean;
  disabled: boolean;
  onRelease: (row: DraftUploadDeviceRow) => void;
}) {
  const { t } = useTranslation();
  const handlePress = useCallback(() => onRelease(row), [onRelease, row]);
  return (
    <View
      style={[settingsStyles.row, settingsStyles.rowBorder]}
      testID={`host-page-draft-uploads-${row.deviceKey}`}
    >
      <View style={settingsStyles.rowContent}>
        <Text style={settingsStyles.rowTitle}>{row.label}</Text>
        <Text style={settingsStyles.rowHint} numberOfLines={2}>
          {row.releaseBlockedReason ? `${row.summary} · ${row.releaseBlockedReason}` : row.summary}
        </Text>
      </View>
      {row.releaseBlockedReason ? null : (
        <Button
          variant="outline"
          size="sm"
          leftIcon={Trash2}
          loading={releasing}
          disabled={disabled}
          onPress={handlePress}
          testID={`host-page-draft-uploads-release-${row.deviceKey}`}
        >
          {t("settings.host.resources.draftUploads.release")}
        </Button>
      )}
    </View>
  );
}
