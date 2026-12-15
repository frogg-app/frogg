import { useCallback, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { MenuHeader } from "@/components/headers/menu-header";
import { ChangesSurface } from "@/git/diff-pane";
import { DiffDocumentWorkspaceCacheProvider } from "@/git/diff-document/workspace-cache";
import { useCheckoutStatusQuery } from "@/git/use-status-query";
import { useAddFileToChat } from "@/panels/use-add-file-to-chat";
import { defaultChangesState, type ChangesState } from "@/panels/changes/state";
import { useWorkspaceDirectory } from "@/stores/session-store-hooks";

/**
 * Full-page source control: classic's Changes surface as a file list on the left (branch, git
 * actions, Uncommitted / vs base) and the selected file's diff on the right.
 */
export function ScmPageScreen({
  serverId,
  workspaceId,
}: {
  serverId: string;
  workspaceId: string;
}) {
  const { t } = useTranslation();
  const cwd = useWorkspaceDirectory(serverId, workspaceId);
  const { addFile, canAddToChat } = useAddFileToChat({ serverId, workspaceId });
  const [listState, setListState] = useState<ChangesState>(defaultChangesState);
  const [diffState, setDiffState] = useState<ChangesState>(defaultChangesState);
  const [focus, setFocus] = useState<{ path: string; requestId: number } | null>(null);
  const selectFile = useCallback((path: string) => setFocus({ path, requestId: Date.now() }), []);
  const { status } = useCheckoutStatusQuery({ serverId, cwd: cwd ?? "" });
  const git = status && status.isGit ? status : null;
  const ahead = git?.aheadOfOrigin ?? null;
  const behind = git?.behindOfOrigin ?? null;

  return (
    <View style={styles.container} testID="scm-page">
      <MenuHeader title={t("scmPage.title")} />
      {!cwd ? (
        <View style={styles.center}>
          <Text style={styles.muted}>{t("scmPage.noWorkspace")}</Text>
        </View>
      ) : (
        <DiffDocumentWorkspaceCacheProvider key={`${serverId}:${workspaceId}`}>
          <View style={styles.body}>
            <View style={styles.list} testID="scm-page-list">
              {ahead !== null || behind !== null ? (
                <Text style={styles.sync} testID="scm-page-sync">
                  {t("scmPage.aheadBehind", { ahead: ahead ?? 0, behind: behind ?? 0 })}
                </Text>
              ) : null}
              <ChangesSurface
                serverId={serverId}
                workspaceId={workspaceId}
                cwd={cwd}
                enabled
                presentation="tree"
                onSelectDiffFile={selectFile}
                onAddToChat={canAddToChat ? addFile : undefined}
                state={listState}
                onStateChange={setListState}
              />
            </View>
            <View style={styles.detail} testID="scm-page-diff">
              <ChangesSurface
                serverId={serverId}
                workspaceId={workspaceId}
                cwd={cwd}
                enabled
                presentation="diff"
                focusPath={focus?.path}
                focusRequestId={focus?.requestId}
                onAddToChat={canAddToChat ? addFile : undefined}
                state={diffState}
                onStateChange={setDiffState}
              />
            </View>
          </View>
        </DiffDocumentWorkspaceCacheProvider>
      )}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  body: { flex: 1, flexDirection: "row", minHeight: 0 },
  list: {
    width: 340,
    borderRightWidth: theme.borderWidth[1],
    borderRightColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    minHeight: 0,
  },
  detail: { flex: 1, minWidth: 0, minHeight: 0 },
  sync: {
    paddingHorizontal: theme.spacing[3],
    paddingTop: theme.spacing[2],
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  center: { flex: 1, alignItems: "center", justifyContent: "center" },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
}));
