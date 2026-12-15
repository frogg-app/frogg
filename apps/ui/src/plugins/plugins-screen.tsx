import { useEffect, type ReactElement } from "react";
import { Pressable, ScrollView, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { ChevronLeft } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { MenuHeader } from "@/components/headers/menu-header";
import { usePluginsModalStore } from "./modal-store";
import { PluginsManagerBody, usePluginsHeader } from "./plugins-modal";

/**
 * `/plugins`: the plugins manager as a full main-area page (the rail's Plugins item). Shares the
 * modal's store and body, so the target picker, tabs and second-level views behave the same.
 */
export function PluginsScreen(): ReactElement {
  const { t } = useTranslation();
  const header = usePluginsHeader();
  const setView = usePluginsModalStore((state) => state.setView);
  useEffect(() => {
    setView({ kind: "tabs" });
  }, [setView]);
  return (
    <View style={styles.container} testID="plugins-screen">
      <MenuHeader title={header.title} />
      {header.back ? (
        <Pressable
          onPress={header.back.onPress}
          style={styles.back}
          accessibilityRole="button"
          accessibilityLabel={t("plugins.title")}
          testID="plugins-screen-back"
        >
          <ChevronLeft size={16} color={styles.backIcon.color} />
        </Pressable>
      ) : null}
      <ScrollView contentContainerStyle={styles.content}>
        <View style={styles.inner}>
          <PluginsManagerBody />
        </View>
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  content: { padding: theme.spacing[4] },
  inner: { width: "100%", maxWidth: 1100, gap: theme.spacing[3] },
  back: {
    paddingHorizontal: theme.spacing[4],
    paddingTop: theme.spacing[2],
    alignSelf: "flex-start",
  },
  backIcon: { color: theme.colors.foregroundMuted },
}));
