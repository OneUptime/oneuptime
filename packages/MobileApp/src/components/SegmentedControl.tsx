import React from "react";
import { View, Text, Pressable, type ViewStyle } from "react-native";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";

interface Segment<T extends string> {
  key: T;
  label: string;
  /*
   * How many the segment holds, drawn after the label and quieter than it.
   * A screen reader hears "Needs cover (1)".
   */
  count?: number;
}

interface SegmentedControlProps<T extends string> {
  segments: Array<Segment<T>>;
  selected: T;
  onSelect: (key: T) => void;
  style?: ViewStyle;
}

export default function SegmentedControl<T extends string>({
  segments,
  selected,
  onSelect,
  style,
}: SegmentedControlProps<T>): React.JSX.Element {
  const { theme } = useTheme();

  const trackBg: string = theme.dark
    ? theme.colors.backgroundSecondary
    : theme.colors.backgroundTertiary;
  const activeBg: string = theme.dark
    ? theme.colors.backgroundTertiary
    : theme.colors.backgroundElevated;

  return (
    <View
      accessibilityRole="tablist"
      style={{
        flexDirection: "row",
        marginHorizontal: spacing.xl,
        marginTop: spacing.md,
        marginBottom: spacing.sm,
        borderRadius: radius.md,
        padding: 3,
        gap: 3,
        backgroundColor: trackBg,
        ...(theme.dark
          ? { borderWidth: 1, borderColor: theme.colors.borderSubtle }
          : {}),
        ...style,
      }}
    >
      {segments.map((segment: Segment<T>) => {
        const isActive: boolean = segment.key === selected;
        const spokenLabel: string =
          segment.count === undefined
            ? segment.label
            : `${segment.label} (${segment.count})`;
        return (
          <Pressable
            key={segment.key}
            /*
             * Which segment is showing is conveyed visually by a filled
             * background, which a screen reader cannot read out. Without the
             * role and the selected state, VoiceOver and TalkBack announce
             * identical, unrelated buttons and give a responder no way to tell
             * which list is under them.
             */
            accessibilityRole="tab"
            accessibilityLabel={spokenLabel}
            accessibilityState={{ selected: isActive }}
            aria-selected={isActive}
            onPress={() => {
              return onSelect(segment.key);
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flex: 1,
                minHeight: 44,
                justifyContent: "center",
                alignItems: "center",
                paddingVertical: spacing.sm,
                paddingHorizontal: spacing.sm,
                borderRadius: radius.md - 3,
                backgroundColor: isActive ? activeBg : "transparent",
                ...(isActive && theme.dark
                  ? { borderWidth: 1, borderColor: theme.colors.borderDefault }
                  : {}),
                opacity: pressed && !isActive ? 0.6 : 1,
                ...(isActive ? elevation("card", theme.dark) : {}),
              };
            }}
          >
            {/*
             * 13 points, as the system draws a segmented control: a label of
             * three fits on one line of a phone, and the chosen one is told
             * apart by its card and a semibold face.
             */}
            <Text
              numberOfLines={2}
              style={{
                ...typography.footnote,
                textAlign: "center",
                fontWeight: isActive ? "600" : "500",
                color: isActive
                  ? theme.colors.textPrimary
                  : theme.colors.textSecondary,
              }}
            >
              {segment.label}
              {segment.count === undefined ? null : (
                <Text
                  testID={`segment-${segment.key}-count`}
                  style={{
                    fontWeight: "500",
                    color: theme.colors.textTertiary,
                    fontVariant: ["tabular-nums"],
                  }}
                >
                  {` ${segment.count}`}
                </Text>
              )}
            </Text>
          </Pressable>
        );
      })}
    </View>
  );
}
