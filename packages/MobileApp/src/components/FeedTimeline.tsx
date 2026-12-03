import React, { useState } from "react";
import { Pressable, View, Text, type ViewStyle } from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { getReadableIndicatorColor, rgbToHex, withAlpha } from "../utils/color";
import type { FeedItem } from "../api/types";
import MarkdownContent from "./MarkdownContent";
import { formatResponseTimestamp } from "./ResponseDetailLayout";

interface FeedTimelineProps {
  feed: FeedItem[];
  /** Optional cap on initial rows shown before expanding with "Show all". */
  maxInitialItems?: number;
}

/** Size of the soft halo around each dot, and of the dot inside it. */
const HALO_SIZE: number = 20;
const DOT_SIZE: number = 10;

/**
 * A vertical timeline: one dot per entry on a rail that stops at the last
 * one, the entry's markdown beside it and its time underneath. Entries render
 * in the order the server sent them (newest first).
 */
export default function FeedTimeline({
  feed,
  maxInitialItems,
}: FeedTimelineProps): React.JSX.Element {
  const { theme } = useTheme();
  const [expanded, setExpanded] = useState<boolean>(false);

  const canCollapse: boolean =
    typeof maxInitialItems === "number" &&
    maxInitialItems > 0 &&
    feed.length > maxInitialItems;
  const visibleFeed: FeedItem[] =
    canCollapse && !expanded ? feed.slice(0, maxInitialItems) : feed;

  return (
    <View testID="feed-timeline">
      {visibleFeed.map((entry: FeedItem, index: number) => {
        const entryColor: string = getReadableIndicatorColor(
          entry.displayColor
            ? rgbToHex(entry.displayColor)
            : theme.colors.actionPrimary,
          theme.colors.backgroundElevated,
          theme.dark,
        );
        const isLast: boolean = index === visibleFeed.length - 1;
        const timeString: string = formatResponseTimestamp(
          entry.postedAt || entry.createdAt,
        );
        const moreText: string | undefined = entry.moreInformationInMarkdown;

        return (
          <View
            key={entry._id}
            testID="feed-entry"
            style={{ flexDirection: "row", gap: spacing.md }}
          >
            <View style={{ alignItems: "center", width: HALO_SIZE }}>
              <View
                testID="feed-entry-halo"
                style={{
                  width: HALO_SIZE,
                  height: HALO_SIZE,
                  borderRadius: HALO_SIZE / 2,
                  marginTop: spacing.xs + 1,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: withAlpha(
                    entryColor,
                    theme.dark ? 0.24 : 0.16,
                  ),
                }}
              >
                <View
                  testID="feed-entry-dot"
                  style={{
                    width: DOT_SIZE,
                    height: DOT_SIZE,
                    borderRadius: DOT_SIZE / 2,
                    backgroundColor: entryColor,
                  }}
                />
              </View>
              {!isLast ? (
                <View
                  testID="feed-entry-connector"
                  style={{
                    width: 2,
                    flex: 1,
                    marginTop: spacing.xs,
                    borderRadius: 1,
                    backgroundColor: theme.colors.borderSubtle,
                  }}
                />
              ) : null}
            </View>
            <View
              style={{
                flex: 1,
                paddingBottom: isLast ? 0 : spacing.lg,
              }}
            >
              <MarkdownContent content={entry.feedInfoInMarkdown} />
              {moreText ? (
                <View style={{ marginTop: spacing.xxs }}>
                  <MarkdownContent content={moreText} variant="secondary" />
                </View>
              ) : null}
              <Text
                testID="feed-entry-time"
                style={{
                  ...typography.footnote,
                  marginTop: spacing.xs,
                  color: theme.colors.textTertiary,
                  fontVariant: ["tabular-nums"],
                }}
              >
                {timeString}
              </Text>
            </View>
          </View>
        );
      })}
      {canCollapse ? (
        <Pressable
          testID="feed-timeline-toggle"
          accessibilityRole="button"
          accessibilityLabel={
            expanded
              ? "Show fewer activity events"
              : `Show all ${feed.length} activity events`
          }
          onPress={(): void => {
            setExpanded((prev: boolean): boolean => {
              return !prev;
            });
          }}
          style={({ pressed }: { pressed: boolean }): ViewStyle => {
            return {
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "center",
              gap: spacing.xs,
              minHeight: 44,
              marginTop: spacing.md,
              paddingHorizontal: spacing.md,
              borderRadius: radius.md,
              borderTopWidth: 1,
              borderTopColor: theme.colors.borderSubtle,
              backgroundColor: pressed
                ? theme.colors.backgroundTertiary
                : "transparent",
            };
          }}
        >
          <Text
            style={{
              ...typography.subhead,
              fontWeight: "600",
              color: theme.colors.actionPrimary,
            }}
          >
            {expanded ? "Show fewer" : `Show all ${feed.length} events`}
          </Text>
          <Ionicons
            name={expanded ? "chevron-up" : "chevron-down"}
            size={16}
            color={theme.colors.actionPrimary}
          />
        </Pressable>
      ) : null}
    </View>
  );
}
