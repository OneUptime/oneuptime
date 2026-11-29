import React from "react";
import { Pressable, Text, View, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { rgbToHex, withAlpha } from "../utils/color";
import { formatRelativeTime } from "../utils/date";
import ResponseRow from "./ResponseRow";
import type { IncidentItem, NamedEntity } from "../api/types";

interface IncidentCardProps {
  incident: IncidentItem;
  onPress: () => void;
  onQuickAcknowledge?: () => void;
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
  projectName,
  muted,
  selected,
  showChevron,
}: IncidentCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const monitorCount: number = incident.monitors?.length ?? 0;
  const incidentNumberLabel: string =
    incident.incidentNumberWithPrefix || `#${incident.incidentNumber}`;
  const row: React.JSX.Element = (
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
      noBottomMargin={Boolean(onQuickAcknowledge)}
      accessibilityLabel={`Incident ${incident.incidentNumberWithPrefix || incident.incidentNumber}, ${incident.title}. State: ${incident.currentIncidentState?.name ?? "unknown"}. Severity: ${incident.incidentSeverity?.name ?? "unknown"}.`}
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
          testID={`quick-acknowledge-incident-${incident._id}`}
          accessibilityRole="button"
          accessibilityLabel={`Acknowledge incident ${incidentNumberLabel}`}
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
