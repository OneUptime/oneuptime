import React from "react";
import { Pressable, Text, View, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { rgbToHex, withAlpha } from "../utils/color";
import { formatRelativeTime } from "../utils/date";
import ResponseRow from "./ResponseRow";
import type { AlertItem } from "../api/types";

interface AlertCardProps {
  alert: AlertItem;
  onPress: () => void;
  onQuickAcknowledge?: () => void;
  projectName?: string;
  muted?: boolean;
  /** Open in the detail pane beside the list. */
  selected?: boolean;
  showChevron?: boolean;
}

export default function AlertCard({
  alert,
  onPress,
  onQuickAcknowledge,
  projectName,
  muted,
  selected,
  showChevron,
}: AlertCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const alertNumberLabel: string =
    alert.alertNumberWithPrefix || `#${alert.alertNumber}`;
  const row: React.JSX.Element = (
    <ResponseRow
      title={alert.title}
      kind="Alert"
      number={alertNumberLabel}
      time={formatRelativeTime(alert.createdAt)}
      state={alert.currentAlertState?.name}
      stateColor={
        alert.currentAlertState?.color
          ? rgbToHex(alert.currentAlertState.color)
          : theme.colors.textTertiary
      }
      severity={alert.alertSeverity?.name}
      context={alert.monitor?.name}
      contextLabel={alert.monitor ? "Linked monitor" : undefined}
      projectName={projectName}
      muted={muted}
      selected={selected}
      showChevron={showChevron}
      noBottomMargin={Boolean(onQuickAcknowledge)}
      accessibilityLabel={`Alert ${alert.alertNumberWithPrefix || alert.alertNumber}, ${alert.title}. State: ${alert.currentAlertState?.name ?? "unknown"}. Severity: ${alert.alertSeverity?.name ?? "unknown"}.`}
      accessibilityHint="Open details and response actions"
      onPress={onPress}
    />
  );

  if (!onQuickAcknowledge) {
    return row;
  }

  return (
    <View style={{ marginBottom: spacing.md, gap: spacing.xs }}>
      {row}
      <View style={{ flexDirection: "row", justifyContent: "flex-end" }}>
        <Pressable
          testID={`quick-acknowledge-alert-${alert._id}`}
          accessibilityRole="button"
          accessibilityLabel={`Acknowledge alert ${alertNumberLabel}`}
          onPress={onQuickAcknowledge}
          style={({ pressed }: { pressed: boolean }): ViewStyle => {
            return {
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs,
              minHeight: 36,
              paddingHorizontal: spacing.md,
              paddingVertical: spacing.xs,
              borderRadius: radius.pill,
              borderWidth: 1,
              borderColor: withAlpha(theme.colors.statusSuccess, 0.4),
              backgroundColor: pressed
                ? withAlpha(
                    theme.colors.statusSuccess,
                    theme.dark ? 0.28 : 0.18,
                  )
                : withAlpha(
                    theme.colors.statusSuccess,
                    theme.dark ? 0.16 : 0.09,
                  ),
            };
          }}
        >
          <Ionicons
            name="checkmark-circle-outline"
            size={15}
            color={theme.colors.statusSuccess}
          />
          <Text
            style={{
              ...typography.footnote,
              fontWeight: "600",
              color: theme.colors.statusSuccess,
            }}
          >
            Quick Ack
          </Text>
        </Pressable>
      </View>
    </View>
  );
}
