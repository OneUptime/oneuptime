import React, { useEffect, useState } from "react";
import {
  View,
  Text,
  TextInput,
  Modal,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Switch,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import GradientButton from "./GradientButton";
import IconBadge from "./IconBadge";
import type {
  NoteTemplateItem,
  PublicNoteReachResult,
} from "../api/incidentCommander";
import { useWindowLayout } from "../layout/WindowLayoutProvider";
import {
  MEDIUM_HEIGHT,
  SHEET_MAX_WIDTH,
  type WindowLayout,
} from "../layout/windowLayout";
import {
  getSheetBackdropLayout,
  getSheetCorners,
  type SheetPlacement,
} from "../layout/sheetPlacement";
import { useSheetPlacement } from "../layout/useSheetPlacement";
import { countTypingAsActivity } from "../auth/userActivity";

export type NoteVisibility = "internal" | "public";

interface AddNoteModalProps {
  visible: boolean;
  onClose: () => void;
  onSubmit: (note: string) => void;
  isSubmitting: boolean;
  /** Who reads the note, under the box: an incident's never reach a status page. */
  footnote?: string;
  /** When true, responders can switch between Internal Note and Public Status Page Update. */
  allowPublic?: boolean;
  initialVisibility?: NoteVisibility;
  publicNoteReach?: PublicNoteReachResult | null;
  isLoadingReach?: boolean;
  onVisibilityChange?: (visibility: NoteVisibility) => void;
  onSubmitPublic?: (
    note: string,
    options: { notifySubscribers: boolean },
  ) => void;
  /** Optional reusable project note templates shown as quick-fill pills. */
  templates?: NoteTemplateItem[];
  /** When set, edits an existing note instead of creating a new one. */
  editingNote?: { id: string; text: string; isPublic?: boolean } | null;
}

function getPublicReachDescription(
  reach: PublicNoteReachResult | null | undefined,
  isLoadingReach: boolean,
): string {
  if (isLoadingReach) {
    return "Checking status page visibility…";
  }

  switch (reach?.nothingSentReason) {
    case "NoMonitors":
      return "This incident is not linked to any monitors, so this update will not appear on a status page yet.";
    case "HiddenFromStatusPages":
      return "This incident is hidden from status pages, so subscribers will not see this update.";
    case "NotPublishedYet":
      return "This incident is not published on status pages yet.";
    case "NoStatusPages":
      return "No status page is linked to this incident's monitors.";
    case "NotificationsOff":
      return "Visible on linked status pages. Subscriber notifications are turned off for this incident.";
    default: {
      const pages: number | undefined = reach?.statusPageCount;
      const subs: number | undefined = reach?.subscriberCount;
      if (typeof pages === "number" && pages > 0) {
        const pageLabel: string =
          pages === 1 ? "1 status page" : `${pages} status pages`;
        if (typeof subs === "number" && subs > 0) {
          const subLabel: string =
            subs === 1 ? "1 subscriber" : `${subs} subscribers`;
          return `Visible on ${pageLabel} · ${subLabel} will be notified.`;
        }
        return `Visible on ${pageLabel}.`;
      }
      return "Visible to customers on status pages linked to this incident.";
    }
  }
}

export default function AddNoteModal({
  visible,
  onClose,
  onSubmit,
  isSubmitting,
  footnote = "Internal notes are never shown on status pages.",
  allowPublic = false,
  initialVisibility = "internal",
  publicNoteReach,
  isLoadingReach = false,
  onVisibilityChange,
  onSubmitPublic,
  templates = [],
  editingNote = null,
}: AddNoteModalProps): React.JSX.Element {
  const { theme } = useTheme();
  const windowLayout: WindowLayout = useWindowLayout();
  // Clear of a tabletop fold: over the half on the table, or above the fold while typing.
  const placement: SheetPlacement = useSheetPlacement();
  const paddingBottom: number = placement.paddingBottom;
  /*
   * On a short window (a phone on its side) a 148-point box and the keyboard
   * do not both fit; a smaller box keeps Submit in view above the keys. The
   * same holds for a sheet kept to one half of a tabletop fold.
   */
  const shortWindow: boolean =
    windowLayout.heightClass === "compact" ||
    (placement.maxHeight !== undefined && placement.maxHeight < MEDIUM_HEIGHT);
  const [noteText, setNoteText] = useState("");
  const [focused, setFocused] = useState(false);
  const [visibility, setVisibility] = useState<NoteVisibility>(
    allowPublic ? initialVisibility : "internal",
  );
  const [notifySubscribers, setNotifySubscribers] = useState(true);

  const isEditing: boolean = Boolean(editingNote);
  const isPublicMode: boolean =
    !isEditing &&
    allowPublic &&
    Boolean(onSubmitPublic) &&
    visibility === "public";

  useEffect((): void => {
    if (!visible) {
      setNoteText("");
      setVisibility(allowPublic ? initialVisibility : "internal");
      setNotifySubscribers(true);
    } else if (editingNote) {
      setNoteText(editingNote.text);
      setVisibility(editingNote.isPublic ? "public" : "internal");
    } else if (allowPublic) {
      setVisibility(initialVisibility);
    }
  }, [visible, allowPublic, initialVisibility, editingNote]);

  const handleSelectVisibility: (next: NoteVisibility) => void = (
    next: NoteVisibility,
  ): void => {
    if (isSubmitting || next === visibility) {
      return;
    }
    setVisibility(next);
    onVisibilityChange?.(next);
  };

  const canSubmit: boolean = noteText.trim().length > 0 && !isSubmitting;

  const handleSubmit: () => void = (): void => {
    const trimmed: string = noteText.trim();
    if (trimmed && !isSubmitting) {
      if (isPublicMode && onSubmitPublic) {
        onSubmitPublic(trimmed, { notifySubscribers });
      } else {
        onSubmit(trimmed);
      }
    }
  };

  const handleClose: () => void = (): void => {
    if (isSubmitting) {
      return;
    }
    setNoteText("");
    onClose();
  };

  /*
   * Tapping the dimmed screen behind the sheet dismisses it only while the box
   * is empty. A stray tap above the keyboard must not throw away a note that is
   * half written; Cancel is still there for that.
   */
  const handleBackdropPress: () => void = (): void => {
    if (!noteText.trim()) {
      handleClose();
    }
  };

  const publicReachMessage: string = getPublicReachDescription(
    publicNoteReach,
    isLoadingReach,
  );
  const canNotifySubscribers: boolean =
    !isLoadingReach && !publicNoteReach?.nothingSentReason;

  return (
    <Modal
      visible={visible}
      transparent
      animationType="slide"
      onRequestClose={handleClose}
    >
      <KeyboardAvoidingView
        testID="add-note-backdrop"
        style={{
          flex: 1,
          ...getSheetBackdropLayout(placement),
          backgroundColor: theme.colors.overlay,
        }}
        behavior={Platform.OS === "ios" ? "padding" : "height"}
        enabled={placement.avoidsKeyboard}
      >
        <Pressable
          testID="add-note-dismiss-area"
          accessible={false}
          importantForAccessibility="no"
          onPress={handleBackdropPress}
          style={StyleSheet.absoluteFill}
        />
        <View
          testID="add-note-sheet"
          accessibilityViewIsModal
          style={{
            /*
             * On a wide window the sheet stops at 640 points and sits in the
             * middle, as bottom sheets do on large screens, rather than
             * stretching a text box across an unfolded foldable.
             */
            width: "100%",
            maxWidth: SHEET_MAX_WIDTH,
            alignSelf: "center",
            maxHeight: placement.maxHeight ?? "92%",
            ...getSheetCorners(placement, radius.xl),
            backgroundColor: theme.colors.backgroundSecondary,
            borderWidth: theme.dark ? 1 : 0,
            borderBottomWidth: placement.anchor === "top" && theme.dark ? 1 : 0,
            borderColor: theme.colors.borderSubtle,
            ...elevation("overlay", theme.dark),
          }}
        >
          <ScrollView
            keyboardShouldPersistTaps="handled"
            bounces={false}
            style={{ flexGrow: 0, flexShrink: 1 }}
            contentContainerStyle={{
              paddingHorizontal: spacing.xl,
              paddingTop: spacing.sm,
              paddingBottom: spacing.lg,
            }}
          >
            <View
              style={{
                alignItems: "center",
                paddingBottom: spacing.lg,
              }}
            >
              <View
                testID="add-note-grabber"
                style={{
                  width: 36,
                  height: 5,
                  borderRadius: radius.pill,
                  backgroundColor: theme.colors.borderDefault,
                }}
              />
            </View>

            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.md,
                marginBottom: spacing.lg,
              }}
            >
              <IconBadge
                name={isPublicMode ? "globe-outline" : "create-outline"}
                color={
                  isPublicMode
                    ? theme.colors.statusWarning
                    : theme.colors.actionPrimary
                }
              />
              <View style={{ flex: 1, gap: spacing.xxs }}>
                <Text
                  accessibilityRole="header"
                  style={{
                    ...typography.title3,
                    color: theme.colors.textPrimary,
                  }}
                >
                  {isEditing
                    ? "Edit Note"
                    : isPublicMode
                      ? "Post Public Update"
                      : "Add Note"}
                </Text>
                <Text
                  style={{
                    ...typography.footnote,
                    color: theme.colors.textSecondary,
                  }}
                >
                  {isEditing
                    ? "Update your note. Markdown is supported."
                    : isPublicMode
                      ? "Post a customer-facing update to your status page. Markdown is supported."
                      : "Share an update with your team. Markdown is supported."}
                </Text>
              </View>
            </View>

            {!isEditing && allowPublic && onSubmitPublic ? (
              <View
                testID="note-visibility-toggle"
                accessibilityRole="tablist"
                accessibilityLabel="Note audience"
                style={{
                  flexDirection: "row",
                  padding: 3,
                  borderRadius: radius.md,
                  backgroundColor: theme.colors.backgroundTertiary,
                  borderWidth: 1,
                  borderColor: theme.colors.borderSubtle,
                  marginBottom: spacing.md,
                  gap: 4,
                }}
              >
                {(
                  [
                    {
                      key: "internal" as const,
                      label: "Internal Note",
                      icon: "lock-closed-outline" as const,
                    },
                    {
                      key: "public" as const,
                      label: "Public Update",
                      icon: "globe-outline" as const,
                    },
                  ] as const
                ).map(
                  (tab: {
                    key: NoteVisibility;
                    label: string;
                    icon: keyof typeof Ionicons.glyphMap;
                  }) => {
                    const selected: boolean = visibility === tab.key;
                    const tint: string =
                      selected && tab.key === "public"
                        ? theme.colors.statusWarning
                        : selected
                          ? theme.colors.actionPrimary
                          : theme.colors.textSecondary;

                    return (
                      <Pressable
                        key={tab.key}
                        testID={`note-visibility-${tab.key}`}
                        accessibilityRole="tab"
                        accessibilityState={{
                          selected,
                          disabled: isSubmitting,
                        }}
                        disabled={isSubmitting}
                        onPress={() => {
                          handleSelectVisibility(tab.key);
                        }}
                        style={{
                          flex: 1,
                          minHeight: 40,
                          borderRadius: radius.sm,
                          flexDirection: "row",
                          alignItems: "center",
                          justifyContent: "center",
                          gap: spacing.xs,
                          paddingHorizontal: spacing.sm,
                          backgroundColor: selected
                            ? theme.colors.backgroundElevated
                            : "transparent",
                          borderWidth: selected ? 1 : 0,
                          borderColor: selected
                            ? withAlpha(tint, 0.35)
                            : "transparent",
                        }}
                      >
                        <Ionicons name={tab.icon} size={15} color={tint} />
                        <Text
                          style={{
                            ...typography.footnote,
                            fontWeight: selected ? "700" : "500",
                            color: selected
                              ? theme.colors.textPrimary
                              : theme.colors.textSecondary,
                          }}
                        >
                          {tab.label}
                        </Text>
                      </Pressable>
                    );
                  },
                )}
              </View>
            ) : null}

            {templates.length > 0 && !isEditing ? (
              <View
                testID="note-templates-bar"
                style={{ marginBottom: spacing.md, gap: spacing.xs }}
              >
                <Text
                  style={{
                    ...typography.caption,
                    fontWeight: "600",
                    color: theme.colors.textSecondary,
                  }}
                >
                  Templates
                </Text>
                <ScrollView
                  horizontal
                  showsHorizontalScrollIndicator={false}
                  keyboardShouldPersistTaps="handled"
                  contentContainerStyle={{ gap: spacing.xs + 2 }}
                >
                  {templates.map((tpl: NoteTemplateItem) => {
                    return (
                      <Pressable
                        key={tpl._id}
                        testID={`note-template-${tpl._id}`}
                        accessibilityRole="button"
                        accessibilityLabel={`Use template ${tpl.templateName}`}
                        disabled={isSubmitting}
                        onPress={(): void => {
                          setNoteText((prev: string): string => {
                            const existing: string = prev.trim();
                            return existing
                              ? `${existing}\n\n${tpl.note}`
                              : tpl.note;
                          });
                        }}
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          gap: spacing.xs,
                          minHeight: 36,
                          paddingHorizontal: spacing.md,
                          borderRadius: radius.pill,
                          borderWidth: 1,
                          borderColor: theme.colors.borderDefault,
                          backgroundColor: theme.colors.backgroundElevated,
                        }}
                      >
                        <Ionicons
                          name="document-text-outline"
                          size={14}
                          color={theme.colors.actionPrimary}
                        />
                        <Text
                          style={{
                            ...typography.footnote,
                            fontWeight: "600",
                            color: theme.colors.textPrimary,
                          }}
                        >
                          {tpl.templateName}
                        </Text>
                      </Pressable>
                    );
                  })}
                </ScrollView>
              </View>
            ) : null}

            <TextInput
              testID="add-note-input"
              accessibilityLabel={isPublicMode ? "Public update" : "Note"}
              style={{
                /*
                 * Size only: a lineHeight on a multiline iOS TextInput pushes
                 * the caret off the text it belongs to.
                 */
                fontSize: typography.body.fontSize,
                minHeight: shortWindow ? 88 : 148,
                maxHeight: shortWindow ? 140 : 280,
                borderRadius: radius.md,
                /*
                 * The focus ring is one point thicker, so the padding gives
                 * that point back and the text does not shift as it appears.
                 */
                paddingHorizontal: spacing.lg - (focused ? 1 : 0),
                paddingVertical: spacing.md - (focused ? 1 : 0),
                backgroundColor: theme.colors.backgroundPrimary,
                borderWidth: focused ? 2 : 1,
                borderColor: focused
                  ? isPublicMode
                    ? theme.colors.statusWarning
                    : theme.colors.actionPrimary
                  : theme.colors.borderDefault,
                color: theme.colors.textPrimary,
                opacity: isSubmitting ? 0.6 : 1,
              }}
              placeholder={
                isPublicMode
                  ? "Write a status page update for customers..."
                  : "Write a note..."
              }
              placeholderTextColor={theme.colors.textTertiary}
              selectionColor={theme.colors.actionPrimary}
              cursorColor={theme.colors.actionPrimary}
              keyboardAppearance={theme.dark ? "dark" : "light"}
              value={noteText}
              onChangeText={countTypingAsActivity(setNoteText)}
              onFocus={() => {
                setFocused(true);
              }}
              onBlur={() => {
                setFocused(false);
              }}
              multiline
              scrollEnabled
              textAlignVertical="top"
              editable={!isSubmitting}
            />

            {isPublicMode ? (
              <View
                testID="public-note-reach-card"
                style={{
                  marginTop: spacing.md,
                  padding: spacing.md,
                  borderRadius: radius.md,
                  backgroundColor: withAlpha(
                    theme.colors.statusWarning,
                    theme.dark ? 0.14 : 0.08,
                  ),
                  borderWidth: 1,
                  borderColor: withAlpha(theme.colors.statusWarning, 0.35),
                  gap: spacing.sm,
                }}
              >
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "flex-start",
                    gap: spacing.sm,
                  }}
                >
                  <Ionicons
                    name="globe-outline"
                    size={16}
                    color={theme.colors.statusWarning}
                    style={{ marginTop: 1 }}
                  />
                  <Text
                    style={{
                      ...typography.footnote,
                      flex: 1,
                      color: theme.colors.textPrimary,
                    }}
                  >
                    {publicReachMessage}
                  </Text>
                </View>

                {canNotifySubscribers ? (
                  <View
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: spacing.md,
                      paddingTop: spacing.xs,
                      borderTopWidth: 1,
                      borderTopColor: withAlpha(
                        theme.colors.statusWarning,
                        0.2,
                      ),
                    }}
                  >
                    <Text
                      style={{
                        ...typography.footnote,
                        fontWeight: "600",
                        flex: 1,
                        color: theme.colors.textPrimary,
                      }}
                    >
                      Notify status page subscribers
                    </Text>
                    <Switch
                      testID="public-note-notify-switch"
                      accessibilityLabel="Notify status page subscribers"
                      value={notifySubscribers}
                      onValueChange={setNotifySubscribers}
                      disabled={isSubmitting}
                      trackColor={{
                        false: theme.colors.borderDefault,
                        true: theme.colors.actionPrimary,
                      }}
                    />
                  </View>
                ) : null}
              </View>
            ) : (
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: spacing.sm,
                  marginTop: spacing.sm,
                  paddingHorizontal: spacing.xxs,
                }}
              >
                <Ionicons
                  name="lock-closed-outline"
                  size={13}
                  color={theme.colors.textTertiary}
                />
                <Text
                  style={{
                    ...typography.caption,
                    flex: 1,
                    fontWeight: "400",
                    color: theme.colors.textTertiary,
                  }}
                >
                  {footnote}
                </Text>
              </View>
            )}
          </ScrollView>

          <View
            testID="add-note-footer"
            style={{
              flexDirection: "row",
              gap: spacing.md,
              paddingHorizontal: spacing.xl,
              paddingTop: spacing.md,
              paddingBottom: Math.max(paddingBottom, spacing.xl),
              borderTopWidth: 1,
              borderTopColor: theme.colors.borderSubtle,
            }}
          >
            <GradientButton
              testID="add-note-cancel"
              label="Cancel"
              variant="secondary"
              onPress={handleClose}
              disabled={isSubmitting}
              style={{ flex: 1, minHeight: 52 }}
            />
            <GradientButton
              testID="add-note-submit"
              label={
                isEditing
                  ? "Save Changes"
                  : isPublicMode
                    ? "Post Update"
                    : "Submit"
              }
              icon={
                isEditing
                  ? "checkmark-outline"
                  : isPublicMode
                    ? "globe-outline"
                    : "send"
              }
              onPress={handleSubmit}
              loading={isSubmitting}
              disabled={!canSubmit}
              style={{ flex: 1, minHeight: 52 }}
            />
          </View>
        </View>
      </KeyboardAvoidingView>
    </Modal>
  );
}
