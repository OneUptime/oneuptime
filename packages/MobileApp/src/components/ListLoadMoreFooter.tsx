import React from "react";
import { View } from "react-native";
import { spacing } from "../theme/tokens";
import AppText from "./AppText";
import GradientButton from "./GradientButton";

interface ListLoadMoreFooterProps {
  loadedCount: number;
  totalCount: number;
  isLoadingMore: boolean;
  noun: string;
  onLoadMore: () => void;
}

/**
 * Footer for lists whose server total exceeds the currently loaded window.
 */
export default function ListLoadMoreFooter({
  loadedCount,
  totalCount,
  isLoadingMore,
  noun,
  onLoadMore,
}: ListLoadMoreFooterProps): React.JSX.Element | null {
  if (totalCount <= loadedCount) {
    return null;
  }

  return (
    <View
      testID="list-load-more-footer"
      style={{
        alignItems: "center",
        paddingTop: spacing.md,
        paddingBottom: spacing.lg,
        gap: spacing.sm,
      }}
    >
      <AppText variant="footnote" tone="secondary">
        {`Showing ${loadedCount} of ${totalCount} ${noun}`}
      </AppText>
      <GradientButton
        testID="list-load-more"
        label={isLoadingMore ? "Loading…" : "Load more"}
        variant="tonal"
        size="sm"
        loading={isLoadingMore}
        disabled={isLoadingMore}
        onPress={onLoadMore}
      />
    </View>
  );
}
