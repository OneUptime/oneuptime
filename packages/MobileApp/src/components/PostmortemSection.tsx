import React, { useState } from "react";
import {
  Alert,
  Linking,
  Pressable,
  Text,
  View,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { rgbToHex } from "../utils/color";
import { writeDay } from "../utils/date";
import {
  ACTION_ITEM_PRIORITY_NAMES,
  ACTION_ITEM_STATUS_NAMES,
  actionItemLinkText,
  isActionItemClosed,
  isActionItemOverdue,
  previewMarkdown,
  summarizeActionItems,
  type ActionItemProgress,
} from "../utils/postmortem";
import type {
  IncidentPostmortem,
  PostmortemActionItem,
} from "../api/incidentPostmortem";
import { ResponseSection } from "./ResponseDetailLayout";
import MarkdownContent from "./MarkdownContent";
import StatusPill from "./StatusPill";

// How much of a long write-up shows before "Read more".
const NOTE_PREVIEW_CHARACTERS: number = 420;
// How many action items show before "Show all".
const ACTION_ITEMS_SHOWN: number = 5;
// The mark at the start of an item's line, and the space after it.
const ITEM_MARK_SIZE: number = 20;
const ITEM_MARK_GAP: number = spacing.sm + 2;

export interface PostmortemSectionProps {
  postmortem: IncidentPostmortem | null | undefined;
  actionItems: Array<PostmortemActionItem> | null | undefined;
  currentUserId?: string | null | undefined;
  now: Date;
  onOpenOnWeb?: (() => void) | undefined;
}

function dayOf(value: string): string | null {
  const date: Date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : writeDay(date);
}

/*
 * The way to the ticket an action item's work is tracked by, on a line of its
 * own under the item: the item is read as one sentence, and a link inside it
 * could not be reached with a screen reader. A long address loses its middle
 * and keeps the ticket's number at its end. It answers to a finger over the
 * space around it as well, so the line itself is no taller than its words.
 */
function ActionItemLink({
  link,
  testID,
}: {
  link: string;
  testID: string;
}): React.JSX.Element {
  const { theme } = useTheme();
  const address: string = actionItemLinkText(link);

  return (
    <Pressable
      testID={testID}
      accessibilityRole="link"
      accessibilityLabel={address}
      accessibilityHint="Opens in a new window"
      onPress={(): void => {
        void Linking.openURL(link).catch((): void => {
          Alert.alert(
            "Could not open link",
            "Nothing on this device could open that link.",
          );
        });
      }}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          flexDirection: "row",
          alignItems: "center",
          alignSelf: "flex-start",
          maxWidth: "100%",
          gap: spacing.xs,
          minHeight: 44,
          marginTop: -spacing.sm - 2,
          marginBottom: -spacing.sm,
          paddingStart: ITEM_MARK_SIZE + ITEM_MARK_GAP,
          opacity: pressed ? 0.6 : 1,
        };
      }}
    >
      <Text
        numberOfLines={1}
        ellipsizeMode="middle"
        style={{
          ...typography.footnote,
          flexShrink: 1,
          fontWeight: "500",
          color: theme.colors.actionPrimary,
        }}
      >
        {address}
      </Text>
      <Ionicons
        name="open-outline"
        size={13}
        color={theme.colors.actionPrimary}
      />
    </Pressable>
  );
}

/*
 * The incident's postmortem, as a responder reads it after the fact: where
 * it stands, what it says, and what is still owed. It is read-only here -
 * the write-up is a live document people edit together on the web - and it
 * is not drawn at all until there is something written or owed, so an open
 * incident's page does not grow an empty section.
 */
export default function PostmortemSection({
  postmortem,
  actionItems,
  currentUserId,
  now,
  onOpenOnWeb,
}: PostmortemSectionProps): React.JSX.Element | null {
  const { theme } = useTheme();
  const [noteExpanded, setNoteExpanded] = useState<boolean>(false);
  const [allItemsShown, setAllItemsShown] = useState<boolean>(false);

  const note: string = postmortem?.note.trim() ?? "";
  const items: Array<PostmortemActionItem> = actionItems ?? [];
  if (!note && items.length === 0) {
    return null;
  }

  const preview: { text: string; isTruncated: boolean } = previewMarkdown(
    note,
    NOTE_PREVIEW_CHARACTERS,
  );
  const status: IncidentPostmortem["status"] = postmortem?.status ?? null;
  const publishedDay: string | null =
    postmortem?.showOnStatusPage && postmortem.postedAt
      ? dayOf(postmortem.postedAt)
      : null;
  const publishedText: string | null = postmortem?.showOnStatusPage
    ? publishedDay
      ? `On the status page since ${publishedDay}`
      : "Shown on the status page"
    : null;

  const progress: ActionItemProgress = summarizeActionItems(items, now);
  const shownItems: Array<PostmortemActionItem> = allItemsShown
    ? items
    : items.slice(0, ACTION_ITEMS_SHOWN);

  const toggleStyle: (state: { pressed: boolean }) => ViewStyle = ({
    pressed,
  }: {
    pressed: boolean;
  }): ViewStyle => {
    return {
      flexDirection: "row",
      alignItems: "center",
      alignSelf: "flex-start",
      gap: spacing.xs,
      minHeight: 44,
      opacity: pressed ? 0.6 : 1,
    };
  };

  return (
    <ResponseSection
      title="Postmortem"
      testID="postmortem-section"
      actionLabel={onOpenOnWeb ? "Open in Browser" : undefined}
      onAction={onOpenOnWeb}
    >
      {/*
       * ResponseSection pads a lone child itself; beside the action items,
       * each part pads its own side of the hairline between them.
       */}
      <View
        style={{
          paddingVertical: items.length > 0 ? spacing.md : 0,
          gap: spacing.md,
        }}
      >
        {status || publishedText ? (
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              flexWrap: "wrap",
              gap: spacing.sm,
            }}
          >
            {status ? (
              <StatusPill
                testID="postmortem-status"
                label={status.name}
                dotColor={status.color ? rgbToHex(status.color) : undefined}
                size="sm"
              />
            ) : null}
            {publishedText ? (
              <Text
                testID="postmortem-published"
                style={{
                  ...typography.footnote,
                  flexShrink: 1,
                  color: theme.colors.textSecondary,
                }}
              >
                {publishedText}
              </Text>
            ) : null}
          </View>
        ) : null}
        {note ? (
          <View testID="postmortem-note">
            <MarkdownContent content={noteExpanded ? note : preview.text} />
            {preview.isTruncated ? (
              <Pressable
                testID="postmortem-note-toggle"
                accessibilityRole="button"
                accessibilityLabel={
                  noteExpanded
                    ? "Show less of the postmortem"
                    : "Read the full postmortem"
                }
                accessibilityState={{ expanded: noteExpanded }}
                onPress={(): void => {
                  setNoteExpanded((prev: boolean): boolean => {
                    return !prev;
                  });
                }}
                style={toggleStyle}
              >
                <Text
                  style={{
                    ...typography.subhead,
                    fontWeight: "600",
                    color: theme.colors.actionPrimary,
                  }}
                >
                  {noteExpanded ? "Show less" : "Read more"}
                </Text>
                <Ionicons
                  name={noteExpanded ? "chevron-up" : "chevron-down"}
                  size={15}
                  color={theme.colors.actionPrimary}
                />
              </Pressable>
            ) : null}
          </View>
        ) : (
          <Text
            testID="postmortem-note-empty"
            style={{ ...typography.subhead, color: theme.colors.textTertiary }}
          >
            Nothing written yet.
          </Text>
        )}
      </View>
      {items.length > 0 ? (
        <View
          testID="postmortem-action-items"
          style={{ paddingVertical: spacing.md }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "baseline",
              justifyContent: "space-between",
              gap: spacing.sm,
              marginBottom: spacing.xs,
            }}
          >
            <Text
              accessibilityRole="header"
              style={{
                ...typography.overline,
                color: theme.colors.textSecondary,
              }}
            >
              Action items
            </Text>
            <Text
              testID="postmortem-progress"
              style={{
                ...typography.footnote,
                fontVariant: ["tabular-nums"],
                color: theme.colors.textSecondary,
              }}
            >
              {`${progress.closed} of ${progress.total} done`}
              {progress.overdue > 0 ? (
                <Text style={{ color: theme.colors.statusError }}>
                  {` · ${progress.overdue} overdue`}
                </Text>
              ) : null}
            </Text>
          </View>
          {shownItems.map((item: PostmortemActionItem) => {
            const closed: boolean = isActionItemClosed(item.status);
            const overdue: boolean = isActionItemOverdue({
              status: item.status,
              dueDate: item.dueDate,
              now,
            });
            const owner: string =
              item.ownerUser && item.ownerUser._id === currentUserId
                ? "You"
                : item.ownerUser?.name || item.ownerUser?.email || "No owner";
            const dueDay: string | null = item.dueDate
              ? dayOf(item.dueDate)
              : null;
            const when: string | null = closed
              ? ACTION_ITEM_STATUS_NAMES[item.status]
              : dueDay
                ? overdue
                  ? `Overdue, due ${dueDay}`
                  : `Due ${dueDay}`
                : null;

            const priority: string | null = item.priority
              ? ACTION_ITEM_PRIORITY_NAMES[item.priority]
              : null;

            return (
              <View key={item._id} style={{ paddingVertical: spacing.sm }}>
                <View
                  testID={`postmortem-action-item-${item._id}`}
                  accessible
                  accessibilityLabel={[
                    item.title,
                    ACTION_ITEM_STATUS_NAMES[item.status],
                    priority,
                    owner === "No owner" ? owner : `Owner: ${owner}`,
                    closed ? null : when,
                  ]
                    .filter(Boolean)
                    .join(". ")}
                  style={{
                    flexDirection: "row",
                    alignItems: "flex-start",
                    gap: ITEM_MARK_GAP,
                  }}
                >
                  <Ionicons
                    name={
                      item.status === "Done"
                        ? "checkmark-circle"
                        : item.status === "WontDo"
                          ? "remove-circle-outline"
                          : "ellipse-outline"
                    }
                    size={ITEM_MARK_SIZE}
                    color={
                      item.status === "Done"
                        ? theme.colors.statusSuccess
                        : theme.colors.textTertiary
                    }
                    style={{ marginTop: 1 }}
                  />
                  <View style={{ flex: 1, gap: 2 }}>
                    <Text
                      style={{
                        ...typography.subhead,
                        fontWeight: "500",
                        color: closed
                          ? theme.colors.textSecondary
                          : theme.colors.textPrimary,
                      }}
                    >
                      {item.title}
                    </Text>
                    <Text
                      style={{
                        ...typography.footnote,
                        color: theme.colors.textSecondary,
                      }}
                    >
                      {priority ? `${priority} · ` : ""}
                      {owner}
                      {when ? (
                        <Text
                          style={
                            overdue
                              ? {
                                  color: theme.colors.statusError,
                                  fontWeight: "600",
                                }
                              : undefined
                          }
                        >
                          {` · ${when}`}
                        </Text>
                      ) : null}
                    </Text>
                  </View>
                </View>
                {item.link ? (
                  <ActionItemLink
                    link={item.link}
                    testID={`postmortem-action-item-link-${item._id}`}
                  />
                ) : null}
              </View>
            );
          })}
          {items.length > ACTION_ITEMS_SHOWN ? (
            <Pressable
              testID="postmortem-action-items-toggle"
              accessibilityRole="button"
              accessibilityLabel={
                allItemsShown
                  ? "Show fewer action items"
                  : `Show all ${items.length} action items`
              }
              onPress={(): void => {
                setAllItemsShown((prev: boolean): boolean => {
                  return !prev;
                });
              }}
              style={({ pressed }: { pressed: boolean }): ViewStyle => {
                return {
                  ...toggleStyle({ pressed }),
                  borderRadius: radius.sm,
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
                {allItemsShown ? "Show fewer" : `Show all ${items.length}`}
              </Text>
              <Ionicons
                name={allItemsShown ? "chevron-up" : "chevron-down"}
                size={15}
                color={theme.colors.actionPrimary}
              />
            </Pressable>
          ) : null}
        </View>
      ) : null}
    </ResponseSection>
  );
}
