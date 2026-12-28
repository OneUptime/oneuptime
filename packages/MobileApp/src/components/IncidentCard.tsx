import React from "react";
import { View } from "react-native";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { rgbToHex } from "../utils/color";
import { formatRelativeTime } from "../utils/date";
import ResponseRow from "./ResponseRow";
import RowQuickAction from "./RowQuickAction";
import type { IncidentItem, NamedEntity } from "../api/types";

interface IncidentCardProps {
  incident: IncidentItem;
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

export default function IncidentCard({
  incident,
  onPress,
  onQuickAcknowledge,
  onQuickResolve,
  quickActionLoading = null,
  projectName,
  muted,
  selected,
  showChevron,
}: IncidentCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const monitorCount: number = incident.monitors?.length ?? 0;
  const incidentNumberLabel: string =
    incident.incidentNumberWithPrefix || `#${incident.incidentNumber}`;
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
            testID={`quick-acknowledge-incident-${incident._id}`}
            label="Acknowledge"
            accessibilityLabel={`Acknowledge incident ${incidentNumberLabel}`}
            icon="checkmark-circle-outline"
            loading={quickActionLoading === "ack"}
            busy={isBusy}
            onPress={onQuickAcknowledge}
          />
        ) : null}
        {onQuickResolve ? (
          <RowQuickAction
            testID={`quick-resolve-incident-${incident._id}`}
            label="Resolve"
            accessibilityLabel={`Resolve incident ${incidentNumberLabel}`}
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
      title={incident.title}
      kind="Incident"
      number={incidentNumberLabel}
      time={formatRelativeTime(incident.declaredAt || incident.createdAt)}
      state={incident.currentIncidentState?.name}
      stateColor={
        incident.currentIncidentState?.color
          ? rgbToHex(incident.currentIncidentState.color)
          : theme.colors.textTertiary
      }
      severity={incident.incidentSeverity?.name}
      severityColor={
        incident.incidentSeverity?.color
          ? rgbToHex(incident.incidentSeverity.color)
          : undefined
      }
      context={(incident.monitors ?? [])
        .map((monitor: NamedEntity) => {
          return monitor.name;
        })
        .join(", ")}
      contextLabel={
        monitorCount
          ? `${monitorCount} ${monitorCount === 1 ? "monitor" : "monitors"}`
          : undefined
      }
      projectName={projectName}
      muted={muted}
      selected={selected}
      showChevron={showChevron}
      footer={footer}
      accessibilityLabel={`Incident ${incident.incidentNumberWithPrefix || incident.incidentNumber}, ${incident.title}. State: ${incident.currentIncidentState?.name ?? "unknown"}. Severity: ${incident.incidentSeverity?.name ?? "unknown"}.`}
      accessibilityHint="Open details and response actions"
      onPress={onPress}
    />
  );
}
