import React from "react";
import { Pressable, Text, View } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, touchTarget, typography } from "../theme/tokens";
import getToggleAccessibilityProps from "../utils/getToggleAccessibilityProps";

interface FilterOption<T extends string> {
  key: T;
  label: string;
  accessibilityLabel: string;
}

interface ListFiltersProps<T extends string> {
  options: Array<FilterOption<T>>;
  selected: T;
  onSelect: (key: T) => void;
  resultCount?: number;
  /** Optional custom count label (e.g. "Showing 100 of 240"). */
  resultCountLabel?: string;
  /** Optional trailing control beside the result count (e.g. a Sort toggle). */
  trailing?: React.ReactNode;
  onReset?: () => void;
  // Drawn between the chips and the result count: the filters that are on.
  children?: React.ReactNode;
}

/** The visible height of a quick chip, inside its 48-point touch row. */
export const QUICK_CHIP_HEIGHT: number = 34;

/** Keep the current filter, result count and way back to the full list together. */
export default function ListFilters<T extends string>({
  options,
  selected,
  onSelect,
  resultCount,
  resultCountLabel,
  trailing,
  onReset,
  children,
}: ListFiltersProps<T>): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View style={{ marginTop: spacing.xs, gap: 0 }}>
      {/*
       * Chips wrap rather than scroll sideways: a filter hidden past the edge
       * of a small phone is a filter nobody finds. Each chip answers to a
       * 48-point row but draws a compact capsule inside it, so a row of
       * three reads as one quiet control rather than three big buttons.
       */}
      <View
        testID="list-filter-chips"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          columnGap: spacing.sm,
        }}
      >
        {options.map((option: FilterOption<T>) => {
          const active: boolean = option.key === selected;
          return (
            <Pressable
              key={option.key}
              accessibilityRole="button"
              accessibilityLabel={option.accessibilityLabel}
              {...getToggleAccessibilityProps(active)}
              onPress={() => {
                return onSelect(option.key);
              }}
              style={{ minHeight: touchTarget, justifyContent: "center" }}
            >
              {({ pressed }: { pressed: boolean }) => {
                return (
                  <View
                    style={{
                      minHeight: QUICK_CHIP_HEIGHT,
                      paddingHorizontal: spacing.md + 2,
                      borderRadius: radius.pill,
                      borderWidth: 1,
                      borderColor: active
                        ? theme.colors.actionPrimary
                        : theme.colors.borderDefault,
                      backgroundColor: active
                        ? theme.colors.cardAccent
                        : pressed
                          ? theme.colors.backgroundTertiary
                          : theme.colors.backgroundElevated,
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "center",
                    }}
                  >
                    <Text
                      style={{
                        ...typography.subhead,
                        fontWeight: active ? "600" : "500",
                        color: active
                          ? theme.colors.actionPrimary
                          : theme.colors.textPrimary,
                      }}
                    >
                      {option.label}
                    </Text>
                  </View>
                );
              }}
            </Pressable>
          );
        })}
      </View>
      {children}
      {resultCount !== undefined || resultCountLabel || onReset || trailing ? (
        <View
          style={{
            minHeight: onReset || trailing ? touchTarget : 28,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            gap: spacing.sm,
          }}
        >
          <Text
            accessibilityLiveRegion="polite"
            style={{
              ...typography.footnote,
              flex: 1,
              color: theme.colors.textSecondary,
            }}
          >
            {resultCountLabel
              ? resultCountLabel
              : resultCount !== undefined
                ? `${resultCount} ${resultCount === 1 ? "result" : "results"}`
                : ""}
          </Text>
          {trailing}
          {onReset ? (
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Reset filters"
              onPress={onReset}
              hitSlop={8}
              style={{
                minHeight: touchTarget,
                paddingHorizontal: spacing.sm,
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs,
              }}
            >
              <Ionicons
                name="close-circle-outline"
                size={16}
                color={theme.colors.actionPrimary}
              />
              <Text
                style={{
                  ...typography.footnote,
                  fontWeight: "600",
                  color: theme.colors.actionPrimary,
                }}
              >
                Reset
              </Text>
            </Pressable>
          ) : null}
        </View>
      ) : null}
    </View>
  );
}
