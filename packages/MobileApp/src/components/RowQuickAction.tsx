import React from "react";
import {
  ActivityIndicator,
  Pressable,
  Text,
  type GestureResponderEvent,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";

interface RowQuickActionProps {
  /** The verb on the button: "Acknowledge", "Resolve". */
  label: string;
  /** The verb and what it acts on, for the screen reader: "Acknowledge incident INC-7". */
  accessibilityLabel: string;
  icon: keyof typeof Ionicons.glyphMap;
  /** This action is the one in flight: its icon turns into a spinner. */
  loading: boolean;
  /** Any action on the row is in flight, so none can be started. */
  busy: boolean;
  onPress: () => void;
  testID: string;
}

/**
 * The one-tap action at the foot of a list row (acknowledge, resolve).
 *
 * A small outlined button in the text colours, the same for every verb. The
 * row above it already says how bad things are; a button coloured amber or
 * green to match only made two actions on one card look like two more
 * status badges. 36 points tall, and its hit area reaches 48.
 */
export default function RowQuickAction({
  label,
  accessibilityLabel,
  icon,
  loading,
  busy,
  onPress,
  testID,
}: RowQuickActionProps): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={accessibilityLabel}
      accessibilityState={{ busy: loading, disabled: busy }}
      disabled={busy}
      hitSlop={6}
      onPress={(event: GestureResponderEvent) => {
        // The row behind the button opens the record; this press is not that.
        event?.stopPropagation?.();
        onPress();
      }}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          gap: spacing.xs + 2,
          minHeight: 36,
          paddingHorizontal: spacing.md,
          paddingVertical: spacing.xs,
          borderRadius: radius.sm + 2,
          borderWidth: 1,
          borderColor: theme.colors.borderDefault,
          backgroundColor: pressed
            ? theme.colors.backgroundTertiary
            : theme.colors.backgroundElevated,
          opacity: busy && !loading ? 0.55 : 1,
        };
      }}
    >
      {loading ? (
        <ActivityIndicator size="small" color={theme.colors.textSecondary} />
      ) : (
        <Ionicons name={icon} size={15} color={theme.colors.textSecondary} />
      )}
      <Text
        style={{
          ...typography.footnote,
          fontWeight: "600",
          color: theme.colors.textPrimary,
        }}
      >
        {label}
      </Text>
    </Pressable>
  );
}
