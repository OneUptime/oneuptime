import React from "react";
import { Pressable, View } from "react-native";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import AppText from "./AppText";

interface SectionHeaderProps {
  title: string;
  /** A total shown beside the title, e.g. how many rows follow. */
  count?: number;
  actionLabel?: string;
  onAction?: () => void;
}

/**
 * A section's heading: its name in words, how many it holds, and the one
 * thing to do with it. Headings carry no icon of their own - an icon beside
 * every heading made each section shout at the same volume - so the eye lands
 * on the words, and the only accent on the row is the action.
 */
export default function SectionHeader({
  title,
  count,
  actionLabel,
  onAction,
}: SectionHeaderProps): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: spacing.sm,
        marginBottom: spacing.sm + 2,
        minHeight: 28,
      }}
    >
      <AppText
        accessibilityRole="header"
        variant="title3"
        style={{ flexShrink: 1 }}
      >
        {title}
      </AppText>
      {count !== undefined ? (
        <View
          style={{
            minWidth: 22,
            paddingHorizontal: spacing.sm - 2,
            paddingVertical: 1,
            borderRadius: radius.pill,
            backgroundColor: theme.colors.backgroundTertiary,
            alignItems: "center",
          }}
        >
          <AppText
            variant="caption"
            tone="secondary"
            weight="600"
            style={{ fontVariant: ["tabular-nums"] }}
          >
            {count}
          </AppText>
        </View>
      ) : null}
      <View style={{ flex: 1 }} />
      {actionLabel && onAction ? (
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={actionLabel}
          onPress={onAction}
          hitSlop={10}
          style={({ pressed }: { pressed: boolean }) => {
            return {
              opacity: pressed ? 0.6 : 1,
              minHeight: 32,
              justifyContent: "center",
            };
          }}
        >
          <AppText
            style={[typography.subhead, { fontWeight: "600" }]}
            tone="accent"
          >
            {actionLabel}
          </AppText>
        </Pressable>
      ) : null}
    </View>
  );
}
