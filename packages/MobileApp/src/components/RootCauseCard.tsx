import React from "react";
import { Pressable, View, Text, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import MarkdownContent from "./MarkdownContent";

export interface RootCauseCardProps {
  rootCauseText?: string;
  emptyText?: string;
  addActionLabel?: string;
  onEdit?: () => void;
  testIDPrefix?: string;
}

/**
 * The content of a Root Cause or Remediation Notes section. It sits inside a
 * ResponseSection card, so it draws no surface of its own; an unwritten entry
 * shows a muted sentence with an optional inline "Add" prompt.
 */
export default function RootCauseCard({
  rootCauseText,
  emptyText = "No root cause documented yet.",
  addActionLabel = "Add",
  onEdit,
  testIDPrefix = "root-cause",
}: RootCauseCardProps): React.JSX.Element {
  const { theme } = useTheme();

  if (rootCauseText) {
    return (
      <View testID={`${testIDPrefix}-content`}>
        <MarkdownContent content={rootCauseText} />
      </View>
    );
  }

  return (
    <View
      testID={`${testIDPrefix}-empty`}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: spacing.sm + 2,
        paddingVertical: spacing.xs,
      }}
    >
      <Ionicons
        name="help-circle-outline"
        size={18}
        color={theme.colors.textTertiary}
      />
      <Text
        style={{
          ...typography.subhead,
          flex: 1,
          color: theme.colors.textTertiary,
        }}
      >
        {emptyText}
      </Text>
      {onEdit ? (
        <Pressable
          testID={`${testIDPrefix}-add-button`}
          accessibilityRole="button"
          accessibilityLabel={addActionLabel}
          onPress={onEdit}
          style={({ pressed }: { pressed: boolean }): ViewStyle => {
            return {
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs,
              minHeight: 40,
              paddingHorizontal: spacing.md,
              borderRadius: radius.md,
              backgroundColor: pressed
                ? withAlpha(
                    theme.colors.actionPrimary,
                    theme.dark ? 0.24 : 0.16,
                  )
                : withAlpha(
                    theme.colors.actionPrimary,
                    theme.dark ? 0.16 : 0.09,
                  ),
            };
          }}
        >
          <Ionicons name="add" size={15} color={theme.colors.actionPrimary} />
          <Text
            style={{
              ...typography.footnote,
              fontWeight: "600",
              color: theme.colors.actionPrimary,
            }}
          >
            {addActionLabel}
          </Text>
        </Pressable>
      ) : null}
    </View>
  );
}
