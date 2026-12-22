import React from "react";
import { View } from "react-native";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { rgbToHex } from "../utils/color";
import { formatRelativeTime } from "../utils/date";
import ResponseRow from "./ResponseRow";
import RowQuickAction from "./RowQuickAction";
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
          <RowQuickAction
            testID={`quick-acknowledge-alert-${alert._id}`}
            label="Acknowledge"
            accessibilityLabel={`Acknowledge alert ${alertNumberLabel}`}
            icon="checkmark-circle-outline"
            loading={quickActionLoading === "ack"}
            busy={isBusy}
            onPress={onQuickAcknowledge}
          />
        ) : null}
        {onQuickResolve ? (
          <RowQuickAction
            testID={`quick-resolve-alert-${alert._id}`}
            label="Resolve"
            accessibilityLabel={`Resolve alert ${alertNumberLabel}`}
            icon="checkmark-done-outline"
            loading={quickActionLoading === "resolve"}
            busy={isBusy}
            onPress={onQuickResolve}
          />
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
