import React, { useCallback, useMemo, useState } from "react";
import {
  Alert,
  Pressable,
  RefreshControl,
  ScrollView,
  Text,
  View,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useQueryClient } from "@tanstack/react-query";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import { useTheme } from "../theme";
import { radius, spacing, typography } from "../theme/tokens";
import { getReadableIndicatorColor, rgbToHex, withAlpha } from "../utils/color";
import { formatDateTime } from "../utils/date";
import { formatDuration, toTimestamp } from "../utils/duration";
import { getFriendlyErrorMessage } from "../utils/error";
import { openRecordInWeb, shareRecord } from "../utils/webRecordLink";
import {
  changeScheduledMaintenanceState,
  createScheduledMaintenanceInternalNote,
  createScheduledMaintenancePublicNote,
  deleteScheduledMaintenanceInternalNote,
  deleteScheduledMaintenancePublicNote,
  describeMaintenanceTiming,
  formatMaintenanceNumber,
  formatMaintenanceWindow,
  getCompletedMaintenanceState,
  getOngoingMaintenanceState,
  getScheduledMaintenancePhase,
  isScheduledMaintenanceCompletedState,
  updateScheduledMaintenanceInternalNote,
  updateScheduledMaintenancePublicNote,
  type ScheduledMaintenancePhase,
  type ScheduledMaintenanceStateItem,
} from "../api/scheduledMaintenance";
import type { ColorField, NoteItem } from "../api/types";
import {
  useScheduledMaintenanceDetail,
  useScheduledMaintenanceFeed,
  useScheduledMaintenanceInternalNotes,
  useScheduledMaintenancePublicNotes,
  useScheduledMaintenanceStates,
} from "../hooks/useScheduledMaintenance";
import { useCurrentUserId } from "../hooks/useCurrentUserId";
import { useHaptics } from "../hooks/useHaptics";
import { useNow } from "../hooks/useNow";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useToast } from "../components/Toast";
import type { MonitorsStackParamList } from "../navigation/types";
import AddNoteModal, { type NoteVisibility } from "../components/AddNoteModal";
import EmptyState from "../components/EmptyState";
import FeedTimeline from "../components/FeedTimeline";
import MarkdownContent from "../components/MarkdownContent";
import NotesSection from "../components/NotesSection";
import QueryErrorNotice from "../components/QueryErrorNotice";
import {
  DetailHeaderIconButton,
  ResponseActions,
  ResponseDetailHeader,
  ResponseDetailSkeleton,
  ResponseGuidance,
  ResponseInfoRow,
  ResponseMonitorsRow,
  ResponseSection,
  type ResponseAction,
} from "../components/ResponseDetailLayout";
import StatePickerSheet, {
  type StatePickerItem,
} from "../components/StatePickerSheet";
import type { StatusTone } from "../components/StatusPill";

type Props = NativeStackScreenProps<
  MonitorsStackParamList,
  "ScheduledMaintenanceDetail"
>;

interface CommanderQuickButtonProps {
  icon: keyof typeof Ionicons.glyphMap;
  label: string;
  onPress: () => void;
  disabled?: boolean;
  testID: string;
}

function CommanderQuickButton({
  icon,
  label,
  onPress,
  disabled = false,
  testID,
}: CommanderQuickButtonProps): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <Pressable
      testID={testID}
      accessibilityRole="button"
      accessibilityLabel={label}
      disabled={disabled}
      onPress={onPress}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.xs + 2,
          minHeight: 44,
          paddingHorizontal: spacing.md,
          paddingVertical: spacing.sm,
          borderRadius: radius.md,
          borderWidth: 1,
          borderColor: theme.colors.borderSubtle,
          backgroundColor: pressed
            ? theme.colors.backgroundTertiary
            : theme.colors.backgroundElevated,
          opacity: disabled ? 0.55 : 1,
        };
      }}
    >
      <Ionicons name={icon} size={17} color={theme.colors.actionPrimary} />
      <Text
        style={{
          ...typography.subhead,
          fontWeight: "600",
          color: theme.colors.textPrimary,
        }}
      >
        {label}
      </Text>
    </Pressable>
  );
}

export default function ScheduledMaintenanceDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { maintenanceId, projectId } = route.params;
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: ReturnType<typeof useQueryClient> = useQueryClient();
  const { showToast } = useToast();
  const { lightImpact, successFeedback, errorFeedback } = useHaptics();
  const currentUserId: string | null = useCurrentUserId();
  const now: number = useNow();

  const {
    data: maintenance,
    isLoading,
    isError,
    error: detailError,
    refetch: refetchDetail,
  } = useScheduledMaintenanceDetail(projectId, maintenanceId);

  const {
    data: states,
    isError: statesError,
    error: statesFailure,
    refetch: refetchStates,
  } = useScheduledMaintenanceStates(projectId);

  const {
    data: publicNotes,
    isLoading: publicNotesLoading,
    isError: publicNotesError,
    refetch: refetchPublicNotes,
  } = useScheduledMaintenancePublicNotes(projectId, maintenanceId);

  const {
    data: internalNotes,
    isLoading: internalNotesLoading,
    isError: internalNotesError,
    refetch: refetchInternalNotes,
  } = useScheduledMaintenanceInternalNotes(projectId, maintenanceId);

  const {
    data: feed,
    isError: feedError,
    error: feedFailure,
    refetch: refetchFeed,
  } = useScheduledMaintenanceFeed(projectId, maintenanceId);

  const [refreshing, setRefreshing] = useState<boolean>(false);
  const [changingState, setChangingState] = useState<boolean>(false);
  const [busyActionKey, setBusyActionKey] = useState<string | null>(null);
  const [stateSheetVisible, setStateSheetVisible] = useState<boolean>(false);
  const [noteModalVisible, setNoteModalVisible] = useState<boolean>(false);
  const [noteVisibility, setNoteVisibility] =
    useState<NoteVisibility>("internal");
  const [editingNote, setEditingNote] = useState<{
    id: string;
    text: string;
    isPublic: boolean;
  } | null>(null);
  const [submittingNote, setSubmittingNote] = useState<boolean>(false);

  const invalidateMaintenanceCaches: () => Promise<void> =
    useCallback(async () => {
      await Promise.allSettled([
        queryClient.invalidateQueries({
          queryKey: ["scheduled-maintenances"],
        }),
        queryClient.invalidateQueries({
          queryKey: ["scheduled-maintenance-summary"],
        }),
      ]);
    }, [queryClient]);

  const onRefresh: () => Promise<void> = useCallback(async () => {
    lightImpact();
    setRefreshing(true);
    try {
      await Promise.allSettled([
        refetchDetail(),
        refetchStates(),
        refetchPublicNotes(),
        refetchInternalNotes(),
        refetchFeed(),
      ]);
    } finally {
      setRefreshing(false);
    }
  }, [
    lightImpact,
    refetchDetail,
    refetchStates,
    refetchPublicNotes,
    refetchInternalNotes,
    refetchFeed,
  ]);

  const currentStateId: string | undefined =
    maintenance?.currentScheduledMaintenanceState?._id ??
    maintenance?.currentScheduledMaintenanceStateId;

  const pickerStates: StatePickerItem[] = useMemo((): StatePickerItem[] => {
    return (states ?? [])
      .filter((s: ScheduledMaintenanceStateItem): boolean => {
        return !s.isArchived || s._id === currentStateId;
      })
      .map((s: ScheduledMaintenanceStateItem): StatePickerItem => {
        return {
          _id: s._id,
          name: s.name,
          color: s.color,
          order: s.order,
          isCreatedState: s.isScheduledState,
          isAcknowledgedState: s.isOngoingState,
          isResolvedState: isScheduledMaintenanceCompletedState(s),
        };
      });
  }, [states, currentStateId]);

  const ongoingState: ScheduledMaintenanceStateItem | undefined =
    useMemo(() => {
      return getOngoingMaintenanceState(states ?? []);
    }, [states]);

  const completedState: ScheduledMaintenanceStateItem | undefined =
    useMemo(() => {
      return getCompletedMaintenanceState(states ?? []);
    }, [states]);

  const handleStateChange: (
    targetStateId: string,
    targetStateName: string,
    actionKey?: string,
  ) => Promise<void> = useCallback(
    async (
      targetStateId: string,
      targetStateName: string,
      actionKey?: string,
    ): Promise<void> => {
      setChangingState(true);
      setBusyActionKey(actionKey ?? "state");
      try {
        await changeScheduledMaintenanceState(
          projectId,
          maintenanceId,
          targetStateId,
        );
        successFeedback();
        showToast({ message: `Marked as ${targetStateName}`, tone: "success" });
        await Promise.allSettled([
          refetchDetail(),
          refetchFeed(),
          invalidateMaintenanceCaches(),
        ]);
      } catch (err: unknown) {
        errorFeedback();
        Alert.alert(
          "Could not update maintenance state",
          getFriendlyErrorMessage(err),
        );
      } finally {
        setChangingState(false);
        setBusyActionKey(null);
      }
    },
    [
      projectId,
      maintenanceId,
      successFeedback,
      errorFeedback,
      showToast,
      refetchDetail,
      refetchFeed,
      invalidateMaintenanceCaches,
    ],
  );

  const handleSubmitInternalNote: (noteText: string) => Promise<void> =
    useCallback(
      async (noteText: string): Promise<void> => {
        setSubmittingNote(true);
        try {
          if (editingNote && !editingNote.isPublic) {
            await updateScheduledMaintenanceInternalNote(
              projectId,
              editingNote.id,
              noteText,
            );
            showToast({ message: "Internal note updated", tone: "success" });
          } else {
            await createScheduledMaintenanceInternalNote(
              projectId,
              maintenanceId,
              noteText,
            );
            showToast({ message: "Internal note added", tone: "success" });
          }
          successFeedback();
          setEditingNote(null);
          setNoteModalVisible(false);
          await Promise.allSettled([refetchInternalNotes(), refetchFeed()]);
        } catch (err: unknown) {
          errorFeedback();
          Alert.alert(
            "Could not save internal note",
            getFriendlyErrorMessage(err),
          );
        } finally {
          setSubmittingNote(false);
        }
      },
      [
        editingNote,
        projectId,
        maintenanceId,
        showToast,
        successFeedback,
        errorFeedback,
        refetchInternalNotes,
        refetchFeed,
      ],
    );

  const handleSubmitPublicNote: (
    noteText: string,
    options: { notifySubscribers: boolean },
  ) => Promise<void> = useCallback(
    async (
      noteText: string,
      options: { notifySubscribers: boolean },
    ): Promise<void> => {
      setSubmittingNote(true);
      try {
        if (editingNote && editingNote.isPublic) {
          await updateScheduledMaintenancePublicNote(
            projectId,
            editingNote.id,
            noteText,
          );
          showToast({ message: "Status page update saved", tone: "success" });
        } else {
          await createScheduledMaintenancePublicNote(
            projectId,
            maintenanceId,
            noteText,
            options,
          );
          showToast({ message: "Status page update posted", tone: "success" });
        }
        successFeedback();
        setEditingNote(null);
        setNoteModalVisible(false);
        await Promise.allSettled([refetchPublicNotes(), refetchFeed()]);
      } catch (err: unknown) {
        errorFeedback();
        Alert.alert(
          "Could not post status page update",
          getFriendlyErrorMessage(err),
        );
      } finally {
        setSubmittingNote(false);
      }
    },
    [
      editingNote,
      projectId,
      maintenanceId,
      showToast,
      successFeedback,
      errorFeedback,
      refetchPublicNotes,
      refetchFeed,
    ],
  );

  const confirmDeleteNote: (note: NoteItem, isPublic: boolean) => void =
    useCallback(
      (note: NoteItem, isPublic: boolean) => {
        Alert.alert(
          isPublic ? "Delete Status Page Update" : "Delete Internal Note",
          isPublic
            ? "Remove this public update from the maintenance event?"
            : "Remove this internal note from the maintenance event?",
          [
            { text: "Cancel", style: "cancel" },
            {
              text: "Delete",
              style: "destructive",
              onPress: () => {
                void (async (): Promise<void> => {
                  try {
                    if (isPublic) {
                      await deleteScheduledMaintenancePublicNote(
                        projectId,
                        note._id,
                      );
                      showToast({
                        message: "Status page update deleted",
                        tone: "info",
                      });
                      await Promise.allSettled([
                        refetchPublicNotes(),
                        refetchFeed(),
                      ]);
                    } else {
                      await deleteScheduledMaintenanceInternalNote(
                        projectId,
                        note._id,
                      );
                      showToast({
                        message: "Internal note deleted",
                        tone: "info",
                      });
                      await Promise.allSettled([
                        refetchInternalNotes(),
                        refetchFeed(),
                      ]);
                    }
                    successFeedback();
                  } catch (err: unknown) {
                    errorFeedback();
                    Alert.alert(
                      "Could not delete note",
                      getFriendlyErrorMessage(err),
                    );
                  }
                })();
              },
            },
          ],
        );
      },
      [
        projectId,
        showToast,
        refetchPublicNotes,
        refetchInternalNotes,
        refetchFeed,
        successFeedback,
        errorFeedback,
      ],
    );

  if (isLoading) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
      >
        <ResponseDetailSkeleton />
      </ScrollView>
    );
  }

  if (isError) {
    return (
      <View
        style={{
          flex: 1,
          backgroundColor: theme.colors.backgroundPrimary,
          justifyContent: "center",
          padding: spacing.xl,
          ...gutters,
        }}
      >
        <EmptyState
          icon="error"
          title="Could Not Load Maintenance"
          subtitle={getFriendlyErrorMessage(detailError)}
          actionLabel="Retry"
          onAction={() => {
            void refetchDetail();
          }}
        />
      </View>
    );
  }

  if (!maintenance) {
    return (
      <View
        style={{
          flex: 1,
          backgroundColor: theme.colors.backgroundPrimary,
          justifyContent: "center",
          padding: spacing.xl,
          ...gutters,
        }}
      >
        <EmptyState
          icon="default"
          title="Maintenance Event Not Found"
          subtitle="This scheduled maintenance event may have been deleted or you may no longer have access to it."
        />
      </View>
    );
  }

  const phase: ScheduledMaintenancePhase = getScheduledMaintenancePhase(
    maintenance,
    states ?? [],
    now,
  );
  const numberLabel: string | undefined = formatMaintenanceNumber(maintenance);
  const stateName: string =
    maintenance.currentScheduledMaintenanceState?.name ??
    (phase === "ongoing"
      ? "Ongoing"
      : phase === "ended"
        ? "Completed"
        : "Scheduled");
  const stateColor: string = maintenance.currentScheduledMaintenanceState?.color
    ? rgbToHex(maintenance.currentScheduledMaintenanceState.color)
    : phase === "ongoing"
      ? theme.colors.statusInfo
      : phase === "ended"
        ? theme.colors.statusSuccess
        : theme.colors.statusWarning;
  const timingLabel: string | undefined = describeMaintenanceTiming(
    phase,
    maintenance.startsAt,
    maintenance.endsAt,
    now,
  );
  const windowLabel: string | null = formatMaintenanceWindow(
    maintenance.startsAt,
    maintenance.endsAt,
    now,
  );

  const startMs: number | null = toTimestamp(maintenance.startsAt);
  const endMs: number | null = toTimestamp(maintenance.endsAt);
  const durationLabel: string | null =
    startMs !== null && endMs !== null && endMs > startMs
      ? formatDuration(endMs - startMs)
      : null;

  const guidanceConfig: {
    tone: StatusTone;
    icon: keyof typeof Ionicons.glyphMap;
    title: string;
    message: string;
  } =
    phase === "ongoing"
      ? {
          tone: "info",
          icon: "construct-outline",
          title: "Maintenance in progress",
          message: timingLabel
            ? `${timingLabel}. Post a status update or mark completed once work wraps up.`
            : "Maintenance is currently underway. Mark completed when finished.",
        }
      : phase === "ended"
        ? {
            tone: "success",
            icon: "checkmark-circle-outline",
            title: "Maintenance completed",
            message: timingLabel
              ? `${timingLabel}. You can still add follow-up notes or change state if needed.`
              : "This maintenance window is complete.",
          }
        : {
            tone: "info",
            icon: "calendar-outline",
            title: "Scheduled maintenance",
            message: windowLabel
              ? `Window: ${windowLabel}. Start early or post a pre-maintenance update below.`
              : "Upcoming maintenance window. Mark ongoing when work begins.",
          };

  const primaryActions: ResponseAction[] = [];
  if (phase === "scheduled" && ongoingState) {
    primaryActions.push({
      key: "mark-ongoing",
      label: "Mark Ongoing",
      accessibilityLabel: "Mark maintenance ongoing",
      busyAccessibilityLabel: "Marking maintenance ongoing",
      icon: "play-circle-outline",
      primary: true,
      onPress: () => {
        void handleStateChange(
          ongoingState._id,
          ongoingState.name,
          "mark-ongoing",
        );
      },
    });
  }
  if (phase !== "ended" && completedState) {
    primaryActions.push({
      key: "mark-completed",
      label: "Mark Completed",
      accessibilityLabel: "Mark maintenance completed",
      busyAccessibilityLabel: "Marking maintenance completed",
      icon: "checkmark-circle-outline",
      primary: phase === "ongoing",
      onPress: () => {
        void handleStateChange(
          completedState._id,
          completedState.name,
          "mark-completed",
        );
      },
    });
  }

  const monitors: Array<{ _id: string; name: string }> =
    maintenance.monitors ?? [];
  const statusPages: Array<{ _id: string; name: string }> =
    maintenance.statusPages ?? [];
  const labels: Array<{ _id: string; name: string; color?: ColorField }> =
    maintenance.labels ?? [];
  const statusPageSummary: string =
    maintenance.isVisibleOnStatusPage === false
      ? "Hidden from status pages"
      : statusPages.length > 0
        ? statusPages
            .map((sp: { _id: string; name: string }) => {
              return sp.name;
            })
            .join(", ")
        : "Visible on linked status pages";

  return (
    <>
      <ScrollView
        testID="scheduled-maintenance-detail-scroll"
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
        refreshControl={
          <RefreshControl
            refreshing={refreshing}
            onRefresh={() => {
              void onRefresh();
            }}
            tintColor={theme.colors.actionPrimary}
            colors={[theme.colors.actionPrimary]}
            progressBackgroundColor={theme.colors.backgroundElevated}
          />
        }
      >
        <ResponseDetailHeader
          title={maintenance.title}
          kind="Scheduled maintenance"
          number={numberLabel}
          state={stateName}
          stateColor={stateColor}
          meta={timingLabel ?? windowLabel ?? undefined}
          headerActions={
            <>
              <DetailHeaderIconButton
                testID="maintenance-open-web"
                icon="open-outline"
                accessibilityLabel="Open maintenance in web dashboard"
                onPress={() => {
                  lightImpact();
                  void openRecordInWeb({
                    kind: "scheduled-maintenance",
                    projectId,
                    recordId: maintenanceId,
                  });
                }}
              />
              <DetailHeaderIconButton
                testID="maintenance-share"
                icon="share-outline"
                accessibilityLabel="Share maintenance link"
                onPress={() => {
                  lightImpact();
                  void shareRecord({
                    kind: "scheduled-maintenance",
                    projectId,
                    recordId: maintenanceId,
                    title: maintenance.title,
                    number: numberLabel,
                  });
                }}
              />
            </>
          }
        />

        <ResponseGuidance
          tone={guidanceConfig.tone}
          icon={guidanceConfig.icon}
          title={guidanceConfig.title}
          message={guidanceConfig.message}
        >
          {primaryActions.length > 0 ? (
            <ResponseActions
              actions={primaryActions}
              busy={changingState}
              busyActionKey={busyActionKey}
              style={{ marginBottom: 0 }}
            />
          ) : null}
        </ResponseGuidance>

        <View
          testID="maintenance-quick-bar"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            gap: spacing.sm,
            marginBottom: spacing.xxl,
          }}
        >
          {pickerStates.length > 0 ? (
            <CommanderQuickButton
              testID="maintenance-change-state"
              icon="swap-horizontal-outline"
              label="Change State"
              disabled={changingState}
              onPress={() => {
                lightImpact();
                setStateSheetVisible(true);
              }}
            />
          ) : null}
          <CommanderQuickButton
            testID="maintenance-post-update"
            icon="megaphone-outline"
            label="Status Update"
            onPress={() => {
              lightImpact();
              setEditingNote(null);
              setNoteVisibility("public");
              setNoteModalVisible(true);
            }}
          />
          <CommanderQuickButton
            testID="maintenance-add-internal-note"
            icon="chatbubble-outline"
            label="Internal Note"
            onPress={() => {
              lightImpact();
              setEditingNote(null);
              setNoteVisibility("internal");
              setNoteModalVisible(true);
            }}
          />
        </View>

        {statesError ? (
          <View style={{ marginBottom: spacing.lg }}>
            <QueryErrorNotice
              message="Could not load maintenance workflow states."
              retryLabel="Retry"
              onRetry={refetchStates}
              error={statesFailure}
            />
          </View>
        ) : null}

        <ResponseSection
          testID="maintenance-schedule-section"
          title="Schedule & Details"
          iconName="calendar-outline"
        >
          {maintenance.startsAt ? (
            <ResponseInfoRow
              label="Starts"
              value={formatDateTime(maintenance.startsAt)}
            />
          ) : null}
          {maintenance.endsAt ? (
            <ResponseInfoRow
              label="Ends"
              value={formatDateTime(maintenance.endsAt)}
            />
          ) : null}
          {durationLabel ? (
            <ResponseInfoRow label="Duration" value={durationLabel} />
          ) : null}
          <ResponseInfoRow label="Status Page" value={statusPageSummary} />
          {monitors.length > 0 ? (
            <ResponseMonitorsRow
              label="Monitors"
              monitors={monitors}
              onPressMonitor={(monitorId: string) => {
                lightImpact();
                navigation.navigate("MonitorDetail", {
                  monitorId,
                  projectId,
                });
              }}
            />
          ) : null}
          {labels.length > 0 ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "flex-start",
                gap: spacing.lg,
                minHeight: 44,
                paddingVertical: spacing.md,
              }}
            >
              <Text
                style={{
                  ...typography.subhead,
                  width: 96,
                  flexShrink: 0,
                  paddingTop: 2,
                  color: theme.colors.textSecondary,
                }}
              >
                Labels
              </Text>
              <View
                style={{
                  flex: 1,
                  flexDirection: "row",
                  flexWrap: "wrap",
                  gap: spacing.xs,
                }}
              >
                {labels.map(
                  (label: {
                    _id: string;
                    name: string;
                    color?: ColorField;
                  }) => {
                    const colorHex: string = getReadableIndicatorColor(
                      label.color
                        ? rgbToHex(label.color)
                        : theme.colors.actionPrimary,
                      theme.colors.backgroundElevated,
                      theme.dark,
                    );
                    return (
                      <View
                        key={label._id}
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          gap: spacing.xs,
                          paddingHorizontal: spacing.sm + 2,
                          paddingVertical: 4,
                          borderRadius: radius.pill,
                          backgroundColor: withAlpha(
                            colorHex,
                            theme.dark ? 0.2 : 0.12,
                          ),
                        }}
                      >
                        <View
                          style={{
                            width: 7,
                            height: 7,
                            borderRadius: 4,
                            backgroundColor: colorHex,
                          }}
                        />
                        <Text
                          style={{
                            ...typography.caption,
                            fontWeight: "600",
                            color: theme.colors.textPrimary,
                          }}
                        >
                          {label.name}
                        </Text>
                      </View>
                    );
                  },
                )}
              </View>
            </View>
          ) : null}
        </ResponseSection>

        {maintenance.description &&
        maintenance.description.trim().length > 0 ? (
          <ResponseSection
            testID="maintenance-description-section"
            title="Description"
            iconName="document-text-outline"
          >
            <View style={{ paddingVertical: spacing.xs }}>
              <MarkdownContent content={maintenance.description} />
            </View>
          </ResponseSection>
        ) : null}

        <View style={{ marginBottom: spacing.xl }}>
          <NotesSection
            testIDPrefix="public-notes"
            title="Status Page Updates"
            iconName="megaphone-outline"
            actionLabel="Post Update"
            badgeLabel="Public"
            emptyTitle="No status page updates yet."
            emptyDescription="Post a public update to keep status page subscribers informed during this maintenance window."
            notes={publicNotes}
            isLoading={publicNotesLoading}
            isError={publicNotesError}
            onRetry={refetchPublicNotes}
            currentUserId={currentUserId}
            setNoteModalVisible={(visible: boolean) => {
              if (visible) {
                setEditingNote(null);
                setNoteVisibility("public");
              }
              setNoteModalVisible(visible);
            }}
            onEditNote={(note: NoteItem) => {
              setEditingNote({
                id: note._id,
                text: note.note,
                isPublic: true,
              });
              setNoteVisibility("public");
              setNoteModalVisible(true);
            }}
            onDeleteNote={(note: NoteItem) => {
              confirmDeleteNote(note, true);
            }}
          />
        </View>

        <View style={{ marginBottom: spacing.xl }}>
          <NotesSection
            testIDPrefix="notes"
            title="Internal Notes"
            iconName="chatbubbles-outline"
            actionLabel="Add Note"
            emptyTitle="No internal notes yet."
            emptyDescription="Share private coordination notes with your engineering team."
            notes={internalNotes}
            isLoading={internalNotesLoading}
            isError={internalNotesError}
            onRetry={refetchInternalNotes}
            currentUserId={currentUserId}
            setNoteModalVisible={(visible: boolean) => {
              if (visible) {
                setEditingNote(null);
                setNoteVisibility("internal");
              }
              setNoteModalVisible(visible);
            }}
            onEditNote={(note: NoteItem) => {
              setEditingNote({
                id: note._id,
                text: note.note,
                isPublic: false,
              });
              setNoteVisibility("internal");
              setNoteModalVisible(true);
            }}
            onDeleteNote={(note: NoteItem) => {
              confirmDeleteNote(note, false);
            }}
          />
        </View>

        {feedError ? (
          <View style={{ marginBottom: spacing.lg }}>
            <QueryErrorNotice
              message="Could not load activity feed."
              retryLabel="Retry"
              onRetry={refetchFeed}
              error={feedFailure}
            />
          </View>
        ) : null}

        {feed && feed.length > 0 ? (
          <ResponseSection
            testID="maintenance-feed-section"
            title="Activity Feed"
            iconName="pulse-outline"
            count={feed.length}
          >
            <FeedTimeline feed={feed} maxInitialItems={5} />
          </ResponseSection>
        ) : null}
      </ScrollView>

      <AddNoteModal
        visible={noteModalVisible}
        onClose={() => {
          setEditingNote(null);
          setNoteModalVisible(false);
        }}
        onSubmit={(noteText: string) => {
          void handleSubmitInternalNote(noteText);
        }}
        isSubmitting={submittingNote}
        footnote="Internal notes are only visible to your team."
        allowPublic
        initialVisibility={noteVisibility}
        onVisibilityChange={setNoteVisibility}
        onSubmitPublic={(
          noteText: string,
          options: { notifySubscribers: boolean },
        ) => {
          void handleSubmitPublicNote(noteText, options);
        }}
        editingNote={editingNote}
      />

      {pickerStates.length > 0 ? (
        <StatePickerSheet
          visible={stateSheetVisible}
          recordLabel="scheduled maintenance"
          states={pickerStates}
          currentStateId={currentStateId}
          isSubmitting={changingState}
          onSelectState={(stateId: string, stateNameSelected: string) => {
            setStateSheetVisible(false);
            void handleStateChange(stateId, stateNameSelected, "state-picker");
          }}
          onClose={() => {
            setStateSheetVisible(false);
          }}
        />
      ) : null}
    </>
  );
}
