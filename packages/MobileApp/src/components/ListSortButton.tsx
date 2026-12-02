import React from "react";
import { Pressable, Text } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { spacing, touchTarget, typography } from "../theme/tokens";

export interface SortOption<T extends string> {
  key: T;
  label: string;
}

interface ListSortButtonProps<T extends string> {
  options: Array<SortOption<T>>;
  selected: T;
  onSelect: (next: T) => void;
  testID?: string;
}

/**
 * Compact cycle button for list sort order, placed beside the result count
 * inside ListFilters so responders can pivot between Newest, Oldest, Severity,
 * or Name A-Z with one tap.
 */
export default function ListSortButton<T extends string>({
  options,
  selected,
  onSelect,
  testID = "list-sort-button",
}: ListSortButtonProps<T>): React.JSX.Element {
  const { theme } = useTheme();
  const currentIndex: number = Math.max(
    0,
    options.findIndex((option: SortOption<T>) => {
      return option.key === selected;
    }),
  );
  const current: SortOption<T> = options[currentIndex] ?? options[0]!;
  const nextOption: SortOption<T> =
    options[(currentIndex + 1) % options.length] ?? current;

  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={`Sort: ${current.label}`}
      accessibilityHint={`Tap to sort by ${nextOption.label}`}
      onPress={() => {
        onSelect(nextOption.key);
      }}
      hitSlop={6}
      style={({ pressed }: { pressed: boolean }) => {
        return {
          minHeight: touchTarget,
          paddingHorizontal: spacing.sm,
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.xs,
          opacity: pressed ? 0.6 : 1,
        };
      }}
    >
      <Ionicons
        name="swap-vertical-outline"
        size={15}
        color={theme.colors.textSecondary}
      />
      <Text
        style={{
          ...typography.footnote,
          fontWeight: "600",
          color: theme.colors.textSecondary,
        }}
      >
        {current.label}
      </Text>
    </Pressable>
  );
}
