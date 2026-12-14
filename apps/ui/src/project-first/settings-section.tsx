import { useCallback } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { Switch } from "@/components/ui/switch";
import { useAppSettings } from "@/hooks/use-settings";
import { SettingsSection } from "@/screens/settings/settings-section";
import { settingsStyles } from "@/styles/settings";

/** The opt-out: off restores the classic sidebar exactly. */
export function ProjectFirstSettingsSection() {
  const { t } = useTranslation();
  const { settings, updateSettings } = useAppSettings();
  const handleChange = useCallback(
    (enabled: boolean) =>
      void updateSettings({
        sidebarLayout: enabled ? "project-first" : "classic",
      }),
    [updateSettings],
  );
  return (
    <SettingsSection title={t("projectFirst.setting.section")} testID="project-first-settings">
      <View style={settingsStyles.card}>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>{t("projectFirst.setting.title")}</Text>
            <Text style={settingsStyles.rowHint}>{t("projectFirst.setting.description")}</Text>
          </View>
          <Switch
            value={settings.sidebarLayout !== "classic"}
            onValueChange={handleChange}
            accessibilityLabel={t("projectFirst.setting.title")}
            testID="project-first-toggle"
          />
        </View>
      </View>
    </SettingsSection>
  );
}
