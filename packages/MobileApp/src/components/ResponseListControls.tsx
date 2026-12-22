import React from "react";
import {
  ActivityIndicator,
  Pressable,
  Text,
  View,
  type ViewStyle,
} from "react-native";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import getToggleAccessibilityProps from "../utils/getToggleAccessibilityProps";

/**
 * The Active / Resolved heading inside the list. It follows the shared
 * SectionHeader (title3 title, pill count) and adds a status tone, so the
 * section that still needs a responder stands apart from the finished one.
 * The heading and its count share one parent row: assistive tech and the web
 * build read them together.
 */
export interface ListSectionAction {
  label: string;
  accessibilityLabel: string;
  onPress: () => void;
  // While it runs: a spinner in its place, and no second press.
  busy?: boolean;
}

export function ListSectionHeader({
  title,
  count,
  isActive,
  action,
}: {
  title: string;
  count: number;
  isActive: boolean;
  /*
   * One thing to do with every row of the section, at the end of its
   * heading in the accent colour, as the detail screens' section headings
   * place theirs.
   */
  action?: ListSectionAction | undefined;
}): React.JSX.Element {
  const { theme } = useTheme();
  /*
   * The heading is its words and its count. Only the count of what is still
   * open carries colour: it is the number somebody on call is looking for.
   */
  return (
    <View
      testID={`response-section-${isActive ? "active" : "resolved"}`}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: spacing.sm,
        minHeight: 28,
        paddingTop: isActive ? spacing.xs : spacing.lg,
        marginBottom: spacing.sm,
      }}
    >
      <Text
        accessibilityRole="header"
        style={{
          ...typography.headline,
          flexShrink: 1,
          color: theme.colors.textPrimary,
        }}
      >
        {title}
      </Text>
      <View
        testID={`response-section-${isActive ? "active" : "resolved"}-count`}
        style={{
          minWidth: 22,
          paddingHorizontal: spacing.sm - 2,
          paddingVertical: 1,
          borderRadius: radius.pill,
          alignItems: "center",
          backgroundColor: isActive
            ? theme.colors.statusErrorBg
            : theme.colors.backgroundTertiary,
        }}
      >
        <Text
          style={{
            ...typography.caption,
            fontWeight: "600",
            fontVariant: ["tabular-nums"],
            color: isActive
              ? theme.colors.statusError
              : theme.colors.textSecondary,
          }}
        >
          {count}
        </Text>
      </View>
      {action ? (
        <>
          <View style={{ flex: 1 }} />
          <Pressable
            testID={`response-section-${isActive ? "active" : "resolved"}-action`}
            accessibilityRole="button"
            accessibilityLabel={action.accessibilityLabel}
            accessibilityState={{
              busy: Boolean(action.busy),
              disabled: Boolean(action.busy),
            }}
            disabled={action.busy}
            onPress={action.onPress}
            hitSlop={{ top: 8, bottom: 8, left: 8, right: 8 }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                minHeight: 32,
                justifyContent: "center",
                opacity: pressed ? 0.6 : 1,
              };
            }}
          >
            {action.busy ? (
              <ActivityIndicator
                size="small"
                color={theme.colors.actionPrimary}
              />
            ) : (
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "600",
                  color: theme.colors.actionPrimary,
                }}
              >
                {action.label}
              </Text>
            )}
          </Pressable>
        </>
      ) : null}
    </View>
  );
}

export interface ViewOption<T extends string> {
  key: T;
  label: string;
  accessibilityHint: string;
}

/**
 * Individual rows or the episodes that group them. A segmented track, as the
 * system draws one: the selected half is a raised card, the other is text on
 * the track. Each half is a toggle button, like the state chips below it, so a
 * screen reader hears "Episodes, button, selected" and the switch is not
 * confused with the Inbox category tabs above it. The track is 44 points
 * tall, and each half answers to the whole of it.
 */
export function ViewSwitch<T extends string>({
  options,
  selected,
  onSelect,
}: {
  options: Array<ViewOption<T>>;
  selected: T;
  onSelect: (key: T) => void;
}): React.JSX.Element {
  const { theme } = useTheme();
  const trackBg: string = theme.dark
    ? theme.colors.backgroundSecondary
    : theme.colors.backgroundTertiary;
  const activeBg: string = theme.dark
    ? theme.colors.backgroundTertiary
    : theme.colors.backgroundElevated;
  return (
    <View
      testID="response-view-switch"
      style={{
        flexDirection: "row",
        padding: 2,
        gap: 2,
        borderRadius: radius.md - 2,
        backgroundColor: trackBg,
        ...(theme.dark
          ? { borderWidth: 1, borderColor: theme.colors.borderSubtle }
          : {}),
      }}
    >
      {options.map((option: ViewOption<T>): React.JSX.Element => {
        const active: boolean = option.key === selected;
        return (
          <Pressable
            key={option.key}
            testID={`response-view-${option.key}`}
            accessibilityRole="button"
            accessibilityLabel={option.label}
            accessibilityHint={option.accessibilityHint}
            {...getToggleAccessibilityProps(active)}
            onPress={() => {
              if (!active) {
                onSelect(option.key);
              }
            }}
            hitSlop={{ top: 2, bottom: 2 }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flex: 1,
                minHeight: 40,
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "center",
                paddingHorizontal: spacing.sm,
                borderRadius: radius.md - 4,
                backgroundColor: active
                  ? activeBg
                  : pressed
                    ? withAlpha(theme.colors.textPrimary, 0.06)
                    : "transparent",
                ...(active && theme.dark
                  ? { borderWidth: 1, borderColor: theme.colors.borderDefault }
                  : {}),
                ...(active ? elevation("card", theme.dark) : {}),
              };
            }}
          >
            <Text
              numberOfLines={1}
              style={{
                ...typography.subhead,
                fontWeight: active ? "600" : "500",
                color: active
                  ? theme.colors.textPrimary
                  : theme.colors.textSecondary,
              }}
            >
              {option.label}
            </Text>
          </Pressable>
        );
      })}
    </View>
  );
}
