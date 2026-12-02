import React from "react";
import { Pressable, Text, View } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import {
  elevation,
  radius,
  spacing,
  touchTarget,
  typography,
} from "../theme/tokens";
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
    <View style={{ marginTop: spacing.sm + 2, gap: spacing.xs }}>
      {/*
       * Chips wrap rather than scroll sideways: a filter hidden past the edge
       * of a small phone is a filter nobody finds. Compact horizontal padding
       * keeps up to 4 chips on one tidy row on standard 375-390pt phones.
       */}
      <View
        testID="list-filter-chips"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          gap: spacing.xs + 2,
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
              style={({ pressed }: { pressed: boolean }) => {
                return {
                  minHeight: touchTarget,
                  paddingHorizontal: spacing.md + 1,
                  borderRadius: radius.pill,
                  borderWidth: 1,
                  borderColor: active
                    ? theme.colors.actionPrimary
                    : theme.colors.borderDefault,
                  backgroundColor: active
                    ? theme.colors.actionPrimary
                    : pressed
                      ? theme.colors.backgroundTertiary
                      : theme.colors.backgroundElevated,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "center",
                  gap: spacing.xs + 1,
                  ...(active ? elevation("card", theme.dark) : {}),
                };
              }}
            >
              {active ? (
                <Ionicons
                  name="checkmark"
                  size={15}
                  color={theme.colors.textInverse}
                />
              ) : null}
              <Text
                style={{
                  ...typography.subhead,
                  fontWeight: "600",
                  color: active
                    ? theme.colors.textInverse
                    : theme.colors.textPrimary,
                }}
              >
                {option.label}
              </Text>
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
