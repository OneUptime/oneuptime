import React from "react";
import {
  ActivityIndicator,
  Pressable,
  Text,
  View,
  type GestureResponderEvent,
  type ViewStyle,
} from "react-native";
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
  onQuickResolve?: () => void;
  quickActionLoading?: "ack" | "resolve" | null;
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
  onQuickResolve,
  quickActionLoading = null,
  projectName,
  muted,
  selected,
  showChevron,
}: AlertCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const alertNumberLabel: string =
    alert.alertNumberWithPrefix || `#${alert.alertNumber}`;
  const isBusy: boolean = quickActionLoading !== null;

  const footer: React.JSX.Element | undefined =
    onQuickAcknowledge || onQuickResolve ? (
      <View
        style={{
          flexDirection: "row",
          justifyContent: "flex-end",
          gap: spacing.sm,
        }}
      >
        {onQuickAcknowledge ? (
          <Pressable
            testID={`quick-acknowledge-alert-${alert._id}`}
            accessibilityRole="button"
            accessibilityLabel={`Acknowledge alert ${alertNumberLabel}`}
            accessibilityState={{
              busy: quickActionLoading === "ack",
              disabled: isBusy,
            }}
            disabled={isBusy}
            hitSlop={6}
            onPress={(event: GestureResponderEvent) => {
              event?.stopPropagation?.();
              onQuickAcknowledge();
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "center",
                gap: spacing.xs + 1,
                minHeight: 36,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.xs,
                borderRadius: radius.pill,
                borderWidth: 1,
                borderColor: withAlpha(theme.colors.statusWarning, 0.42),
                backgroundColor: pressed
                  ? withAlpha(
                      theme.colors.statusWarning,
                      theme.dark ? 0.28 : 0.18,
                    )
                  : withAlpha(
                      theme.colors.statusWarning,
                      theme.dark ? 0.16 : 0.1,
                    ),
                opacity: isBusy ? 0.7 : 1,
              };
            }}
          >
            {quickActionLoading === "ack" ? (
              <ActivityIndicator
                size="small"
                color={theme.colors.statusWarning}
              />
            ) : (
              <Ionicons
                name="checkmark-circle-outline"
                size={15}
                color={theme.colors.statusWarning}
              />
            )}
            <Text
              style={{
                ...typography.footnote,
                fontWeight: "700",
                color: theme.colors.statusWarning,
              }}
            >
              Quick Ack
            </Text>
          </Pressable>
        ) : null}
        {onQuickResolve ? (
          <Pressable
            testID={`quick-resolve-alert-${alert._id}`}
            accessibilityRole="button"
            accessibilityLabel={`Resolve alert ${alertNumberLabel}`}
            accessibilityState={{
              busy: quickActionLoading === "resolve",
              disabled: isBusy,
            }}
            disabled={isBusy}
            hitSlop={6}
            onPress={(event: GestureResponderEvent) => {
              event?.stopPropagation?.();
              onQuickResolve();
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "center",
                gap: spacing.xs + 1,
                minHeight: 36,
                paddingHorizontal: spacing.md,
                paddingVertical: spacing.xs,
                borderRadius: radius.pill,
                borderWidth: 1,
                borderColor: withAlpha(theme.colors.statusSuccess, 0.42),
                backgroundColor: pressed
                  ? withAlpha(
                      theme.colors.statusSuccess,
                      theme.dark ? 0.28 : 0.18,
                    )
                  : withAlpha(
                      theme.colors.statusSuccess,
                      theme.dark ? 0.16 : 0.1,
                    ),
                opacity: isBusy ? 0.7 : 1,
              };
            }}
          >
            {quickActionLoading === "resolve" ? (
              <ActivityIndicator
                size="small"
                color={theme.colors.statusSuccess}
              />
            ) : (
              <Ionicons
                name="checkmark-done-outline"
                size={15}
                color={theme.colors.statusSuccess}
              />
            )}
            <Text
              style={{
                ...typography.footnote,
                fontWeight: "700",
                color: theme.colors.statusSuccess,
              }}
            >
              Quick Resolve
            </Text>
          </Pressable>
        ) : null}
      </View>
    ) : undefined;

  return (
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
      severityColor={
        alert.alertSeverity?.color
          ? rgbToHex(alert.alertSeverity.color)
          : undefined
      }
      context={alert.monitor?.name}
      contextLabel={alert.monitor ? "Linked monitor" : undefined}
      projectName={projectName}
      muted={muted}
      selected={selected}
      showChevron={showChevron}
      footer={footer}
      accessibilityLabel={`Alert ${alert.alertNumberWithPrefix || alert.alertNumber}, ${alert.title}. State: ${alert.currentAlertState?.name ?? "unknown"}. Severity: ${alert.alertSeverity?.name ?? "unknown"}.`}
      accessibilityHint="Open details and response actions"
      onPress={onPress}
    />
  );
}
