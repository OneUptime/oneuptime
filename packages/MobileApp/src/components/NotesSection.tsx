import React from "react";
import {
  ActivityIndicator,
  Pressable,
  View,
  Text,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import type { NoteItem } from "../api/types";
import type { PendingOfflineNote } from "../api/offlineMutationQueue";
import QueryErrorNotice from "./QueryErrorNotice";
import MarkdownContent from "./MarkdownContent";
import GradientButton from "./GradientButton";
import { formatResponseTimestamp } from "./ResponseDetailLayout";
import { getInitials, toPlainText } from "../utils/text";

interface NotesSectionProps {
  notes: NoteItem[] | undefined;
  setNoteModalVisible: (visible: boolean) => void;
  isLoading?: boolean;
  isError?: boolean;
  onRetry?: () => unknown;
  title?: string;
  iconName?: keyof typeof Ionicons.glyphMap;
  actionLabel?: string;
  emptyTitle?: string;
  emptyDescription?: string;
  testIDPrefix?: string;
  badgeLabel?: string;
  /** Optimistic notes queued while offline for this record. */
  pendingNotes?: PendingOfflineNote[];
  /** Current signed-in user id, used to gate Edit/Delete controls on own notes. */
  currentUserId?: string | null;
  onEditNote?: (note: NoteItem) => void;
  onDeleteNote?: (note: NoteItem) => void;
}

const AVATAR_SIZE: number = 34;

export default function NotesSection({
  notes,
  setNoteModalVisible,
  isLoading = false,
  isError = false,
  onRetry,
  title = "Internal Notes",
  iconName = "chatbubbles-outline",
  actionLabel = "Add Note",
  emptyTitle = "No notes yet.",
  emptyDescription = "Record what you tried so the next responder can pick up from here.",
  testIDPrefix = "notes",
  badgeLabel,
  pendingNotes = [],
  currentUserId = null,
  onEditNote,
  onDeleteNote,
}: NotesSectionProps): React.JSX.Element {
  const { theme } = useTheme();
  const totalCount: number = (notes?.length ?? 0) + pendingNotes.length;
  const isDefaultPrefix: boolean = testIDPrefix === "notes";
  const addButtonTestId: string = isDefaultPrefix
    ? "add-note-button"
    : `${testIDPrefix}-add-button`;
  const noteCardTestId: string = isDefaultPrefix
    ? "note-card"
    : `${testIDPrefix}-card`;
  const surface: {
    borderRadius: number;
    backgroundColor: string;
    borderWidth: number;
    borderColor: string;
  } = {
    borderRadius: radius.lg,
    backgroundColor: theme.colors.backgroundElevated,
    borderWidth: 1,
    borderColor: theme.colors.borderSubtle,
  };

  return (
    <View
      testID={`${testIDPrefix}-section`}
      style={{ marginBottom: spacing.sm }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          flexWrap: "wrap",
          gap: spacing.sm,
          marginBottom: spacing.md,
        }}
      >
        <Ionicons
          name={iconName}
          size={18}
          color={theme.colors.textTertiary}
          style={{ width: 20, textAlign: "center" }}
        />
        <Text
          accessibilityRole="header"
          style={{
            ...typography.title3,
            flexShrink: 1,
            color: theme.colors.textPrimary,
          }}
        >
          {title}
        </Text>
        {totalCount > 0 ? (
          <View
            testID={`${testIDPrefix}-count`}
            style={{
              minWidth: 24,
              paddingHorizontal: spacing.sm - 1,
              paddingVertical: 1,
              borderRadius: radius.pill,
              backgroundColor: theme.colors.backgroundTertiary,
              alignItems: "center",
            }}
          >
            <Text
              accessibilityLabel={`${totalCount} ${
                totalCount === 1 ? "note" : "notes"
              }`}
              style={{
                ...typography.caption,
                fontWeight: "700",
                color: theme.colors.textSecondary,
                fontVariant: ["tabular-nums"],
              }}
            >
              {totalCount}
            </Text>
          </View>
        ) : null}
        <View style={{ flex: 1 }} />
        <GradientButton
          testID={addButtonTestId}
          label={actionLabel}
          icon="add"
          variant="tonal"
          size="sm"
          style={{ minHeight: 44 }}
          onPress={() => {
            return setNoteModalVisible(true);
          }}
        />
      </View>

      {isLoading ? (
        <View
          testID={`${testIDPrefix}-loading`}
          style={{
            ...surface,
            flexDirection: "row",
            alignItems: "center",
            gap: spacing.md,
            padding: spacing.lg,
            marginBottom: spacing.md,
          }}
        >
          <ActivityIndicator size="small" color={theme.colors.textSecondary} />
          <Text
            accessibilityLiveRegion="polite"
            style={{
              ...typography.subhead,
              color: theme.colors.textSecondary,
            }}
          >
            Loading notes…
          </Text>
        </View>
      ) : null}
      {isError && onRetry ? (
        <QueryErrorNotice
          message="Unable to load the latest notes. Your team's updates may be missing."
          retryLabel="Retry notes"
          onRetry={onRetry}
        />
      ) : null}

      {totalCount > 0 ? (
        <View style={{ gap: spacing.md }}>
          {pendingNotes.map((pending: PendingOfflineNote) => {
            return (
              <View
                key={pending.id}
                testID={`${testIDPrefix}-pending-card`}
                style={{
                  ...surface,
                  borderStyle: "dashed",
                  borderColor: withAlpha(theme.colors.actionPrimary, 0.45),
                  padding: spacing.lg,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: spacing.md,
                    marginBottom: spacing.sm,
                  }}
                >
                  <View
                    style={{
                      width: AVATAR_SIZE,
                      height: AVATAR_SIZE,
                      borderRadius: AVATAR_SIZE / 2,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: withAlpha(
                        theme.colors.actionPrimary,
                        theme.dark ? 0.22 : 0.12,
                      ),
                    }}
                  >
                    <Ionicons
                      name="cloud-upload-outline"
                      size={16}
                      color={theme.colors.actionPrimary}
                    />
                  </View>
                  <View style={{ flex: 1, gap: 1 }}>
                    <Text
                      numberOfLines={1}
                      style={{
                        ...typography.subhead,
                        fontWeight: "600",
                        color: theme.colors.textPrimary,
                      }}
                    >
                      You
                    </Text>
                    <Text
                      style={{
                        ...typography.footnote,
                        color: theme.colors.textTertiary,
                        fontVariant: ["tabular-nums"],
                      }}
                    >
                      {formatResponseTimestamp(pending.createdAt)}
                    </Text>
                  </View>
                  <View
                    style={{
                      paddingHorizontal: spacing.sm,
                      paddingVertical: 2,
                      borderRadius: radius.pill,
                      backgroundColor: withAlpha(
                        theme.colors.actionPrimary,
                        theme.dark ? 0.22 : 0.12,
                      ),
                    }}
                  >
                    <Text
                      style={{
                        ...typography.caption,
                        fontWeight: "600",
                        color: theme.colors.actionPrimary,
                      }}
                    >
                      Pending sync
                    </Text>
                  </View>
                </View>
                <MarkdownContent content={pending.note} />
              </View>
            );
          })}
          {(notes ?? []).map((note: NoteItem, index: number) => {
            const noteText: string = toPlainText(note.note);
            const authorName: string = toPlainText(note.createdByUser?.name);
            const initials: string = note.createdByUser
              ? getInitials(authorName)
              : "";
            const isOwnNote: boolean =
              Boolean(currentUserId) &&
              Boolean(note._id) &&
              Boolean(note.createdByUser?._id) &&
              String(note.createdByUser?._id) === String(currentUserId);

            return (
              <View
                key={note._id || `${note.createdAt}-${index}`}
                testID={noteCardTestId}
                style={{
                  ...surface,
                  ...elevation("card", theme.dark),
                  padding: spacing.lg,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    gap: spacing.md,
                    marginBottom: spacing.sm,
                  }}
                >
                  <View
                    testID="note-avatar"
                    accessibilityElementsHidden
                    importantForAccessibility="no-hide-descendants"
                    style={{
                      width: AVATAR_SIZE,
                      height: AVATAR_SIZE,
                      borderRadius: AVATAR_SIZE / 2,
                      alignItems: "center",
                      justifyContent: "center",
                      backgroundColor: initials
                        ? withAlpha(
                            theme.colors.actionPrimary,
                            theme.dark ? 0.22 : 0.12,
                          )
                        : theme.colors.backgroundTertiary,
                    }}
                  >
                    {initials ? (
                      <Text
                        testID="note-avatar-initials"
                        style={{
                          ...typography.footnote,
                          fontWeight: "700",
                          color: theme.colors.actionPrimary,
                        }}
                      >
                        {initials}
                      </Text>
                    ) : (
                      <Ionicons
                        name={
                          note.createdByUser
                            ? "person-outline"
                            : "sparkles-outline"
                        }
                        size={16}
                        color={theme.colors.textSecondary}
                      />
                    )}
                  </View>
                  <View style={{ flex: 1, gap: 1 }}>
                    <Text
                      numberOfLines={1}
                      style={{
                        ...typography.subhead,
                        fontWeight: "600",
                        color: note.createdByUser
                          ? theme.colors.textPrimary
                          : theme.colors.textSecondary,
                      }}
                    >
                      {note.createdByUser ? authorName : "System"}
                    </Text>
                    <Text
                      testID="note-time"
                      style={{
                        ...typography.footnote,
                        color: theme.colors.textTertiary,
                        fontVariant: ["tabular-nums"],
                      }}
                    >
                      {formatResponseTimestamp(note.createdAt)}
                    </Text>
                  </View>
                  {badgeLabel ? (
                    <View
                      testID={`${testIDPrefix}-badge`}
                      style={{
                        paddingHorizontal: spacing.sm,
                        paddingVertical: 2,
                        borderRadius: radius.pill,
                        backgroundColor: withAlpha(
                          theme.colors.actionPrimary,
                          theme.dark ? 0.22 : 0.12,
                        ),
                      }}
                    >
                      <Text
                        style={{
                          ...typography.caption,
                          fontWeight: "600",
                          color: theme.colors.actionPrimary,
                        }}
                      >
                        {badgeLabel}
                      </Text>
                    </View>
                  ) : null}
                  {isOwnNote && (onEditNote || onDeleteNote) ? (
                    <View style={{ flexDirection: "row", gap: 2 }}>
                      {onEditNote ? (
                        <Pressable
                          testID={`${testIDPrefix}-edit-${note._id}`}
                          accessibilityRole="button"
                          accessibilityLabel="Edit note"
                          onPress={(): void => {
                            onEditNote(note);
                          }}
                          style={({
                            pressed,
                          }: {
                            pressed: boolean;
                          }): ViewStyle => {
                            return {
                              width: 40,
                              height: 40,
                              borderRadius: radius.sm,
                              alignItems: "center",
                              justifyContent: "center",
                              backgroundColor: pressed
                                ? theme.colors.backgroundTertiary
                                : "transparent",
                            };
                          }}
                        >
                          <Ionicons
                            name="create-outline"
                            size={17}
                            color={theme.colors.textSecondary}
                          />
                        </Pressable>
                      ) : null}
                      {onDeleteNote ? (
                        <Pressable
                          testID={`${testIDPrefix}-delete-${note._id}`}
                          accessibilityRole="button"
                          accessibilityLabel="Delete note"
                          onPress={(): void => {
                            onDeleteNote(note);
                          }}
                          style={({
                            pressed,
                          }: {
                            pressed: boolean;
                          }): ViewStyle => {
                            return {
                              width: 40,
                              height: 40,
                              borderRadius: radius.sm,
                              alignItems: "center",
                              justifyContent: "center",
                              backgroundColor: pressed
                                ? theme.colors.backgroundTertiary
                                : "transparent",
                            };
                          }}
                        >
                          <Ionicons
                            name="trash-outline"
                            size={17}
                            color={theme.colors.statusError}
                          />
                        </Pressable>
                      ) : null}
                    </View>
                  ) : null}
                </View>
                <MarkdownContent content={noteText} />
              </View>
            );
          })}
        </View>
      ) : null}

      {notes && totalCount === 0 && !isLoading && !isError ? (
        <View
          testID={`${testIDPrefix}-empty`}
          style={{
            ...surface,
            alignItems: "center",
            gap: spacing.xs,
            paddingVertical: spacing.xl,
            paddingHorizontal: spacing.lg,
          }}
        >
          <Ionicons
            name="chatbubble-ellipses-outline"
            size={24}
            color={theme.colors.textTertiary}
          />
          <Text
            style={{
              ...typography.subhead,
              fontWeight: "600",
              marginTop: spacing.xs,
              color: theme.colors.textSecondary,
            }}
          >
            {emptyTitle}
          </Text>
          <Text
            style={{
              ...typography.footnote,
              textAlign: "center",
              color: theme.colors.textTertiary,
            }}
          >
            {emptyDescription}
          </Text>
        </View>
      ) : null}
    </View>
  );
}
