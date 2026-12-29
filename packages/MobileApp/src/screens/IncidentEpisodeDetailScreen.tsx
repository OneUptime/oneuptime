import React, { useState, useCallback, useMemo } from "react";
import {
  ScrollView,
  RefreshControl,
  Alert,
  View,
  type ViewStyle,
} from "react-native";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import { useToast } from "../components/Toast";
import QueryErrorNotice from "../components/QueryErrorNotice";
import RecordOwnersAndLabels from "../components/RecordOwnersAndLabels";
import {
  useIncidentEpisodeDetail,
  useIncidentEpisodeStates,
  useIncidentEpisodeStateTimeline,
  useIncidentEpisodeNotes,
  useIncidentEpisodeFeed,
} from "../hooks/useIncidentEpisodeDetail";
import {
  useIncidentEpisodeMembers,
  useIncidentEpisodePublicNotes,
} from "../hooks/useEpisodeExtras";
import {
  useIncidentNoteTemplates,
  useOptionalCurrentUserId,
} from "../hooks/useIncidentCommanderExtras";
import { useOfferedStates } from "../hooks/useOfferedStates";
import {
  changeIncidentEpisodeState,
  createIncidentEpisodeNote,
} from "../api/incidentEpisodes";
import {
  createIncidentEpisodePublicNote,
  deleteIncidentEpisodeInternalNote,
  deleteIncidentEpisodePublicNote,
  updateEpisodeRootCauseAndRemediation,
  updateIncidentEpisodeInternalNote,
  updateIncidentEpisodePublicNote,
} from "../api/incidentCommander";
import {
  executeOrQueueMutation,
  getPendingNotesForRecord,
  type ExecuteOrQueueResult,
  type PendingOfflineNote,
} from "../api/offlineMutationQueue";
import {
  useOfflineMutationQueue,
  type UseOfflineMutationQueueResult,
} from "../hooks/useOfflineMutationQueue";
import Banner from "../components/Banner";
import { rgbToHex } from "../utils/color";
import { formatDateTime } from "../utils/date";
import { getFriendlyErrorMessage } from "../utils/error";
import { toPlainText } from "../utils/text";
import { openRecordInWeb, shareRecord } from "../utils/webRecordLink";
import {
  computeResponseTimelineSummary,
  type ResponseTimelineSummary,
} from "../utils/stateTimelineMetrics";
import { getResolvedState, isResolvedStateId } from "../utils/resolvedState";
import {
  getAcknowledgedState,
  isAcknowledgedById,
} from "../utils/acknowledgedState";
import type { IncidentsStackParamList } from "../navigation/types";
import type { IncidentState, NoteItem } from "../api/types";
import { useQueryClient } from "@tanstack/react-query";
import AddNoteModal, { type NoteVisibility } from "../components/AddNoteModal";
import {
  LabelsManagerSheet,
  OwnersManagerSheet,
  PageOnCallSheet,
  SeverityPickerSheet,
} from "../components/CommanderActionSheets";
import EpisodeMembersSection from "../components/EpisodeMembersSection";
import MarkdownEditorSheet from "../components/MarkdownEditorSheet";
import StatePickerSheet from "../components/StatePickerSheet";
import EmptyState from "../components/EmptyState";
import FeedTimeline from "../components/FeedTimeline";
import {
  CommanderActionGrid,
  DetailHeaderIconButton,
  ResponseDetailHeader,
  ResponseDetailSkeleton,
  ResponseActions,
  ResponseGuidance,
  ResponseInfoRow,
  ResponseSection,
  describeResponseAge,
  getResponseStage,
  getResponseStageAppearance,
  responseActionIcons,
  type CommanderActionItem,
  type ResponseAction,
  type ResponseStage,
} from "../components/ResponseDetailLayout";
import NotesSection from "../components/NotesSection";
import RootCauseCard from "../components/RootCauseCard";
import MarkdownContent from "../components/MarkdownContent";
import { useHaptics } from "../hooks/useHaptics";
import { usePassOnAction, type PassOnControls } from "../hooks/usePassOnAction";
import {
  useObserverPageAction,
  type ObserverPageControls,
} from "../hooks/useObserverPageAction";
import { usePushPageAction } from "../hooks/usePushPageAction";
import {
  getPagedResponseActions,
  isObserverOnly,
  isPagedAgain,
} from "../oncall/pagedActions";
import { getObserverPageGuidance } from "../oncall/observerPage";

type Props = NativeStackScreenProps<
  IncidentsStackParamList,
  "IncidentEpisodeDetail"
>;

export default function IncidentEpisodeDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { episodeId, projectId } = route.params;
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: ReturnType<typeof useQueryClient> = useQueryClient();
  const { showToast } = useToast();
  const currentUserId: string | null = useOptionalCurrentUserId();

  const {
    data: episode,
    isLoading,
    isError,
    refetch: refetchEpisode,
  } = useIncidentEpisodeDetail(projectId, episodeId);
  const {
    data: states,
    isError: statesError,
    error: statesFailure,
    refetch: refetchStates,
  } = useIncidentEpisodeStates(projectId);
  const { data: stateTimeline, refetch: refetchTimeline } =
    useIncidentEpisodeStateTimeline(projectId, episodeId);
  const {
    data: feed,
    isError: feedError,
    error: feedFailure,
    refetch: refetchFeed,
  } = useIncidentEpisodeFeed(projectId, episodeId);
  const {
    data: notes,
    isLoading: notesLoading,
    isError: notesError,
    refetch: refetchNotes,
  } = useIncidentEpisodeNotes(projectId, episodeId);
  const {
    data: members,
    isError: membersError,
    error: membersFailure,
    refetch: refetchMembers,
  } = useIncidentEpisodeMembers(projectId, episodeId);
  const { data: publicNotes, refetch: refetchPublicNotes } =
    useIncidentEpisodePublicNotes(projectId, episodeId);

  const { successFeedback, errorFeedback } = useHaptics();
  const [changingState, setChangingState] = useState(false);
  const [busyActionKey, setBusyActionKey] = useState<string | null>(null);
  const [noteModalVisible, setNoteModalVisible] = useState(false);
  const [noteVisibility, setNoteVisibility] =
    useState<NoteVisibility>("internal");
  const [editingNote, setEditingNote] = useState<{
    id: string;
    text: string;
    isPublic: boolean;
  } | null>(null);
  const [submittingNote, setSubmittingNote] = useState(false);
  const [stateSheetVisible, setStateSheetVisible] = useState(false);
  const [severitySheetVisible, setSeveritySheetVisible] = useState(false);
  const [ownersSheetVisible, setOwnersSheetVisible] = useState(false);
  const [labelsSheetVisible, setLabelsSheetVisible] = useState(false);
  const [pageOnCallSheetVisible, setPageOnCallSheetVisible] = useState(false);
  const [editingMarkdownField, setEditingMarkdownField] = useState<
    "rootCause" | "remediationNotes" | null
  >(null);
  const [savingMarkdownField, setSavingMarkdownField] = useState(false);

  const { data: noteTemplates } = useIncidentNoteTemplates(
    projectId,
    noteModalVisible && !editingNote,
  );

  // "Escalate", for the person an on-call policy is paging about it.
  const passOn: PassOnControls = usePassOnAction({
    projectId,
    recordType: "incident-episode",
    recordId: episodeId,
    recordLabel: "incident episode",
    // Escalating it is news on the feed and the state timeline.
    onPassedOn: () => {
      return Promise.allSettled([refetchFeed(), refetchTimeline()]);
    },
  });

  /*
   * "I've seen it", for the person paged about it as an observer: kept
   * informed while others respond (oncall/observerPage.ts).
   */
  const observer: ObserverPageControls = useObserverPageAction({
    projectId,
    recordType: "incident-episode",
    recordId: episodeId,
    recordLabel: "incident episode",
    // Saying so is news on the feed.
    onSeen: () => {
      return refetchFeed();
    },
  });

  const { refreshing, onRefresh } = useRefresh(async () => {
    await Promise.allSettled([
      refetchEpisode(),
      refetchStates(),
      refetchTimeline(),
      refetchFeed(),
      refetchNotes(),
      refetchPublicNotes(),
      refetchMembers(),
      queryClient.invalidateQueries({
        queryKey: ["record-owners", "incidentEpisodes", projectId, episodeId],
      }),
      queryClient.invalidateQueries({
        queryKey: ["record-labels", "incidentEpisodes", projectId, episodeId],
      }),
      passOn.refetch(),
      observer.refetch(),
    ]);
  });

  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const hasQueuedChanges: boolean = offlineQueue.hasPendingForRecord(
    "incident-episode",
    episodeId,
  );
  const pendingInternalNotes: PendingOfflineNote[] = useMemo(() => {
    return getPendingNotesForRecord(
      offlineQueue.items,
      "incident-episode",
      episodeId,
      { isPublic: false },
    );
  }, [offlineQueue.items, episodeId]);
  const pendingPublicNotes: PendingOfflineNote[] = useMemo(() => {
    return getPendingNotesForRecord(
      offlineQueue.items,
      "incident-episode",
      episodeId,
      { isPublic: true },
    );
  }, [offlineQueue.items, episodeId]);

  const handleStateChange: (
    stateId: string,
    stateName: string,
    actionKey?: string,
  ) => Promise<void> = useCallback(
    async (
      stateId: string,
      stateName: string,
      actionKey?: string,
    ): Promise<void> => {
      if (!episode) {
        return;
      }
      const queryKey: string[] = ["incident-episode", projectId, episodeId];
      const previousData: unknown = queryClient.getQueryData(queryKey);
      const newState: IncidentState | undefined = states?.find(
        (s: IncidentState) => {
          return s._id === stateId;
        },
      );
      if (newState) {
        queryClient.setQueryData(queryKey, {
          ...episode,
          currentIncidentState: {
            _id: newState._id,
            name: newState.name,
            color: newState.color,
          },
        });
      }
      setChangingState(true);
      setBusyActionKey(actionKey ?? null);
      try {
        const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
          {
            type: "incident-episode-state-change",
            projectId,
            episodeId,
            incidentStateId: stateId,
            stateName,
          },
          () => {
            return changeIncidentEpisodeState(projectId, episodeId, stateId);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.all([
            refetchEpisode(),
            refetchTimeline(),
            refetchFeed(),
            refetchMembers(),
          ]);
          await queryClient.invalidateQueries({
            queryKey: ["incident-episodes"],
          });
          /*
           * The episode list is not the only list this just falsified. An
           * episode is a bundle of incidents, and changing the episode's state
           * changes the state of every incident inside it server-side - so the
           * moment a responder resolves an episode, every cached row on the
           * Incidents tab that belongs to it is wrong.
           */
          await queryClient.invalidateQueries({ queryKey: ["incidents"] });
          showToast({
            message: `Marked as ${stateName}`,
            tone: "success",
          });
        } else {
          showToast({
            message: `Queued state change to ${stateName}`,
            tone: "warning",
          });
        }
      } catch {
        queryClient.setQueryData(queryKey, previousData);
        await errorFeedback();
        Alert.alert("Error", `Failed to change state to ${stateName}.`);
      } finally {
        setChangingState(false);
        setBusyActionKey(null);
      }
    },
    [
      projectId,
      episodeId,
      episode,
      states,
      refetchEpisode,
      refetchTimeline,
      refetchFeed,
      refetchMembers,
      queryClient,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  // Where Acknowledge and Resolve move it: the project's own two states.
  const acknowledgeState: IncidentState | undefined =
    getAcknowledgedState(states);
  const resolveState: IncidentState | undefined = getResolvedState(states);

  const currentStateId: string | undefined = episode?.currentIncidentState?._id;
  // The project's states Change State lists for this episode.
  const offeredStates: Array<IncidentState> = useOfferedStates<IncidentState>({
    list: "incidentEpisodes",
    projectId,
    recordId: episodeId,
    states,
    currentStateId,
  });
  /*
   * Resolved: in the project's resolved state or in a state placed after
   * it ("Closed"), so there is nothing left to acknowledge or resolve
   * (utils/resolvedState).
   */
  const isResolved: boolean = isResolvedStateId(states, currentStateId);
  /*
   * Acknowledged: in the project's acknowledged state or in a state placed
   * after it ("Investigating"), so Acknowledge - a move back up the list -
   * is not offered (utils/acknowledgedState).
   */
  const isAcknowledged: boolean = isAcknowledgedById(states, currentStateId);

  /*
   * Acknowledge, Escalate or I've seen it tapped under the page's push,
   * done here once.
   */
  usePushPageAction({
    request: route.params.pushAction,
    clear: () => {
      navigation?.setParams?.({ pushAction: undefined });
    },
    ready: Boolean(episode) && Boolean(states) && passOn.pagesSettled,
    // Only I've seen it waits for these: Acknowledge and Escalate never do.
    observerPagesSettled: observer.pagesSettled,
    state: {
      recordType: "incident-episode",
      isResolved,
      isAcknowledged,
      canAcknowledge: Boolean(acknowledgeState),
      hasOpenPages: passOn.hasOpenPages,
      isPageAgain: passOn.isPageAgain,
      pagesKnown: passOn.pagesKnown,
      observerPages: {
        hasOpenPages: observer.hasOpenPages,
        known: observer.pagesKnown,
      },
    },
    acknowledge: () => {
      return acknowledgeState
        ? handleStateChange(
            acknowledgeState._id,
            acknowledgeState.name,
            "acknowledge",
          )
        : undefined;
    },
    acknowledgeAgain: passOn.acknowledgeAgain,
    askToEscalate: passOn.askToPassOn,
    // Never the record's Acknowledge: only the reader's page is marked seen.
    markSeen: observer.markSeen,
  });

  const handleAddNote: (noteText: string) => Promise<void> = useCallback(
    async (noteText: string): Promise<void> => {
      setSubmittingNote(true);
      try {
        if (editingNote) {
          if (editingNote.isPublic) {
            await updateIncidentEpisodePublicNote(
              projectId,
              editingNote.id,
              noteText,
            );
            await Promise.allSettled([refetchPublicNotes(), refetchFeed()]);
          } else {
            await updateIncidentEpisodeInternalNote(
              projectId,
              editingNote.id,
              noteText,
            );
            await Promise.allSettled([refetchNotes(), refetchFeed()]);
          }
          await successFeedback();
          showToast({ message: "Note updated", tone: "success" });
          setEditingNote(null);
          setNoteModalVisible(false);
          return;
        }
        const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
          {
            type: "incident-episode-note",
            projectId,
            episodeId,
            note: noteText,
          },
          () => {
            return createIncidentEpisodeNote(projectId, episodeId, noteText);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.allSettled([refetchNotes(), refetchFeed()]);
          showToast({ message: "Note added", tone: "success" });
        } else {
          showToast({
            message: "Note queued — will sync when online",
            tone: "warning",
          });
        }
        setNoteModalVisible(false);
      } catch {
        await errorFeedback();
        Alert.alert(
          "Error",
          editingNote ? "Failed to update note." : "Failed to add note.",
        );
      } finally {
        setSubmittingNote(false);
      }
    },
    [
      editingNote,
      projectId,
      episodeId,
      refetchNotes,
      refetchPublicNotes,
      refetchFeed,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  const handleAddPublicNote: (
    noteText: string,
    options: { notifySubscribers: boolean },
  ) => Promise<void> = useCallback(
    async (noteText: string, options: { notifySubscribers: boolean }) => {
      setSubmittingNote(true);
      try {
        const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
          {
            type: "incident-episode-note",
            projectId,
            episodeId,
            note: noteText,
            isPublic: true,
            notifySubscribers: options.notifySubscribers,
          },
          () => {
            return createIncidentEpisodePublicNote(
              projectId,
              episodeId,
              noteText,
              {
                shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
                  options.notifySubscribers,
              },
            );
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.allSettled([refetchPublicNotes(), refetchFeed()]);
          showToast({ message: "Status page update posted", tone: "success" });
        } else {
          showToast({
            message: "Update queued — will sync when online",
            tone: "warning",
          });
        }
        setNoteModalVisible(false);
      } catch (err: unknown) {
        await errorFeedback();
        Alert.alert(
          "Could not post status update",
          getFriendlyErrorMessage(err),
        );
      } finally {
        setSubmittingNote(false);
      }
    },
    [
      projectId,
      episodeId,
      refetchPublicNotes,
      refetchFeed,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  const handleDeleteNote: (note: NoteItem, isPublic: boolean) => void =
    useCallback(
      (note: NoteItem, isPublic: boolean): void => {
        Alert.alert(
          "Delete note?",
          "This note will be permanently removed from the episode.",
          [
            { text: "Cancel", style: "cancel" },
            {
              text: "Delete",
              style: "destructive",
              onPress: () => {
                void (async (): Promise<void> => {
                  try {
                    if (isPublic) {
                      await deleteIncidentEpisodePublicNote(
                        projectId,
                        note._id,
                      );
                      await Promise.allSettled([
                        refetchPublicNotes(),
                        refetchFeed(),
                      ]);
                    } else {
                      await deleteIncidentEpisodeInternalNote(
                        projectId,
                        note._id,
                      );
                      await Promise.allSettled([refetchNotes(), refetchFeed()]);
                    }
                    await successFeedback();
                    showToast({ message: "Note deleted", tone: "success" });
                  } catch (err: unknown) {
                    await errorFeedback();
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
        refetchNotes,
        refetchPublicNotes,
        refetchFeed,
        successFeedback,
        errorFeedback,
        showToast,
      ],
    );

  const handleSaveMarkdownField: (value: string) => Promise<void> = useCallback(
    async (value: string): Promise<void> => {
      if (!editingMarkdownField) {
        return;
      }
      setSavingMarkdownField(true);
      try {
        await updateEpisodeRootCauseAndRemediation(
          projectId,
          "incident-episode",
          episodeId,
          { [editingMarkdownField]: value },
        );
        await successFeedback();
        await Promise.allSettled([refetchEpisode(), refetchFeed()]);
        showToast({
          message:
            editingMarkdownField === "rootCause"
              ? "Root cause saved"
              : "Remediation notes saved",
          tone: "success",
        });
        setEditingMarkdownField(null);
      } catch (err: unknown) {
        await errorFeedback();
        Alert.alert("Could not save changes", getFriendlyErrorMessage(err));
      } finally {
        setSavingMarkdownField(false);
      }
    },
    [
      editingMarkdownField,
      projectId,
      episodeId,
      refetchEpisode,
      refetchFeed,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  const openNoteModal: (initialVisibility: NoteVisibility) => void =
    useCallback((initialVisibility: NoteVisibility): void => {
      setEditingNote(null);
      setNoteVisibility(initialVisibility);
      setNoteModalVisible(true);
    }, []);

  /*
   * The loading, failed and missing states share the page's gutters so the
   * layout does not jump when the episode lands.
   */
  const placeholderContainerStyle: ViewStyle = {
    padding: spacing.xl,
    ...gutters,
    paddingBottom: bottomPadding,
    flexGrow: 1,
  };

  if (isLoading) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={placeholderContainerStyle}
      >
        <ResponseDetailSkeleton />
      </ScrollView>
    );
  }

  if (isError && !episode) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={placeholderContainerStyle}
      >
        <EmptyState
          title="Something went wrong"
          subtitle="This incident episode could not be loaded, which is not the same as it no longer existing. Try again."
          icon="error"
          actionLabel="Retry"
          onAction={() => {
            return refetchEpisode();
          }}
        />
      </ScrollView>
    );
  }

  if (!episode) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={placeholderContainerStyle}
      >
        <EmptyState
          title="Episode not found"
          subtitle="This incident episode no longer exists, or it is not part of this project."
          icon="episodes"
        />
      </ScrollView>
    );
  }

  const stateColor: string = episode.currentIncidentState?.color
    ? rgbToHex(episode.currentIncidentState.color)
    : theme.colors.textTertiary;

  const rootCauseTextRaw: string = toPlainText(episode.rootCause);
  const rootCauseText: string | undefined =
    rootCauseTextRaw.trim() || undefined;
  const remediationNotesRaw: string = toPlainText(episode.remediationNotes);
  const remediationNotesText: string | undefined =
    remediationNotesRaw.trim() || undefined;
  const descriptionText: string = toPlainText(episode.description);
  const episodeNumber: string =
    episode.episodeNumberWithPrefix || `#${episode.episodeNumber}`;
  const timelineMetrics: ResponseTimelineSummary =
    computeResponseTimelineSummary({
      startedAt: episode.declaredAt || episode.createdAt,
      timeline: stateTimeline,
      states,
    });

  /*
   * Acknowledge again first while the reader is paged again, then the
   * record's own Acknowledge and Resolve, then Escalate for somebody paged
   * about it who cannot take it - and for somebody paged about it only
   * as an observer, I've seen it in place of Acknowledge
   * (oncall/pagedActions.ts).
   */
  const pagedActionsInput: Parameters<typeof getPagedResponseActions>[0] = {
    isResolved,
    isAcknowledged,
    acknowledge: acknowledgeState
      ? {
          key: "acknowledge",
          label: "Acknowledge",
          accessibilityLabel: "Acknowledge incident episode",
          icon: responseActionIcons.acknowledge,
          busyAccessibilityLabel:
            "Acknowledge incident episode, state change in progress",
          primary: true,
          onPress: () => {
            return handleStateChange(
              acknowledgeState._id,
              acknowledgeState.name,
              "acknowledge",
            );
          },
        }
      : null,
    resolve: resolveState
      ? {
          key: "resolve",
          label: "Resolve",
          accessibilityLabel: "Resolve incident episode",
          icon: responseActionIcons.resolve,
          busyAccessibilityLabel:
            "Resolve incident episode, state change in progress",
          onPress: () => {
            return handleStateChange(
              resolveState._id,
              resolveState.name,
              "resolve",
            );
          },
        }
      : null,
    escalate: passOn.action,
    acknowledgeAgain: passOn.acknowledgeAgainAction,
    seen: observer.action,
  };
  const actions: ResponseAction[] = getPagedResponseActions(pagedActionsInput);
  const effectiveBusyActionKey: string | null = busyActionKey
    ? busyActionKey
    : passOn.passingOn
      ? passOn.action?.accessibilityLabel ?? null
      : passOn.acknowledgingAgain
        ? passOn.acknowledgeAgainAction?.accessibilityLabel ?? null
        : observer.markingSeen
          ? observer.action?.accessibilityLabel ?? null
          : null;

  const stage: ResponseStage = getResponseStage(
    isResolved,
    isAcknowledged,
    isPagedAgain(pagedActionsInput),
    isObserverOnly(pagedActionsInput),
    passOn.isPagedToHelp,
  );
  const guidanceMessage: string =
    stage === "resolved"
      ? "This incident episode is resolved. Review the context and team notes below."
      : stage === "pagedAgain"
        ? "This incident episode is still not resolved. Acknowledge again if you're still on it, or escalate it."
        : stage === "pagedToHelp"
          ? "A responder has acknowledged this incident episode, and you're being paged to help. Acknowledge again to answer your page, or escalate it."
          : stage === "observer"
            ? getObserverPageGuidance("incident-episode")
            : stage === "acknowledged"
              ? "A responder has acknowledged this incident episode. Resolve it once recovery is confirmed."
              : "Actions on this episode apply to its grouped incidents. Acknowledge to take responsibility, or resolve when recovery is confirmed.";

  return (
    <ScrollView
      style={{ backgroundColor: theme.colors.backgroundPrimary }}
      testID="detail-scroll"
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={{
        padding: spacing.xl,
        ...gutters,
        paddingBottom: bottomPadding,
      }}
      refreshControl={
        <RefreshControl
          refreshing={refreshing}
          onRefresh={onRefresh}
          tintColor={theme.colors.actionPrimary}
          colors={[theme.colors.actionPrimary]}
          progressBackgroundColor={theme.colors.backgroundElevated}
        />
      }
    >
      <ResponseDetailHeader
        title={episode.title}
        kind="Incident episode"
        number={episodeNumber}
        state={episode.currentIncidentState?.name}
        stateColor={stateColor}
        severity={episode.incidentSeverity?.name}
        severityColor={
          episode.incidentSeverity?.color
            ? rgbToHex(episode.incidentSeverity.color)
            : undefined
        }
        meta={
          episode.declaredAt
            ? describeResponseAge("Declared", episode.declaredAt)
            : describeResponseAge("Created", episode.createdAt)
        }
        headerActions={
          <>
            <DetailHeaderIconButton
              testID="incident-episode-open-web-button"
              icon="open-outline"
              accessibilityLabel="Open incident episode in web browser"
              onPress={() => {
                void openRecordInWeb({
                  kind: "incident-episode",
                  projectId,
                  recordId: episodeId,
                });
              }}
            />
            <DetailHeaderIconButton
              testID="incident-episode-share-button"
              icon="share-outline"
              accessibilityLabel="Share incident episode link"
              onPress={() => {
                void shareRecord({
                  kind: "incident-episode",
                  projectId,
                  recordId: episodeId,
                  title: episode.title,
                  number: episodeNumber,
                });
              }}
            />
          </>
        }
      />
      {statesError ? (
        <QueryErrorNotice
          message="Unable to load the latest response actions."
          retryLabel="Retry actions"
          onRetry={refetchStates}
          error={statesFailure}
        />
      ) : null}
      {hasQueuedChanges ? (
        <Banner
          testID="queued-sync-banner"
          tone="info"
          icon="cloud-upload-outline"
          message="Queued — will sync when online"
          style={{ marginBottom: spacing.lg }}
        />
      ) : null}
      <ResponseGuidance
        {...getResponseStageAppearance(stage)}
        message={guidanceMessage}
      >
        {actions.length > 0 ? (
          <ResponseActions
            actions={actions}
            busy={
              changingState ||
              passOn.passingOn ||
              passOn.acknowledgingAgain ||
              observer.markingSeen
            }
            busyActionKey={effectiveBusyActionKey}
            style={{ marginBottom: 0 }}
          />
        ) : null}
      </ResponseGuidance>
      <CommanderActionGrid
        testID="incident-episode-commander-actions"
        items={[
          ...(offeredStates.length > 1
            ? [
                {
                  testID: "incident-episode-change-state-button",
                  label: isResolved ? "Reopen" : "State",
                  accessibilityLabel: isResolved
                    ? "Reopen incident episode"
                    : "Change incident episode state",
                  icon: (isResolved
                    ? "refresh-outline"
                    : "swap-horizontal-outline") as CommanderActionItem["icon"],
                  disabled: changingState,
                  onPress: () => {
                    setStateSheetVisible(true);
                  },
                },
              ]
            : []),
          {
            testID: "incident-episode-change-severity-button",
            label: "Severity",
            accessibilityLabel: "Change incident episode severity",
            icon: "flame-outline",
            onPress: () => {
              setSeveritySheetVisible(true);
            },
          },
          {
            testID: "incident-episode-manage-owners-button",
            label: "Owners",
            accessibilityLabel: "Manage incident episode owners",
            icon: "people-outline",
            onPress: () => {
              setOwnersSheetVisible(true);
            },
          },
          {
            testID: "incident-episode-manage-labels-button",
            label: "Labels",
            accessibilityLabel: "Manage incident episode labels",
            icon: "pricetags-outline",
            onPress: () => {
              setLabelsSheetVisible(true);
            },
          },
          {
            testID: "incident-episode-page-oncall-button",
            label: "Page On-Call",
            accessibilityLabel: "Page on-call policy",
            icon: "megaphone-outline",
            onPress: () => {
              setPageOnCallSheetVisible(true);
            },
          },
          {
            testID: "incident-episode-public-update-button",
            label: "Status Update",
            accessibilityLabel: "Post public status page update",
            icon: "globe-outline",
            onPress: () => {
              openNoteModal("public");
            },
          },
        ]}
      />
      {descriptionText ? (
        <ResponseSection title="Description">
          <MarkdownContent content={descriptionText} />
        </ResponseSection>
      ) : null}
      {membersError ? (
        <QueryErrorNotice
          message="Could not load the incidents of this episode."
          retryLabel="Retry incidents"
          onRetry={refetchMembers}
          error={membersFailure}
        />
      ) : null}
      <EpisodeMembersSection
        title="Member Incidents"
        members={members ?? []}
        testID="incident-episode-members-section"
        onPressMember={(incidentId: string) => {
          navigation?.navigate?.("IncidentDetail", {
            incidentId,
            projectId,
          });
        }}
      />
      <ResponseSection title="Details">
        {episode.declaredAt ? (
          <ResponseInfoRow
            label="Declared"
            value={formatDateTime(episode.declaredAt)}
          />
        ) : null}
        <ResponseInfoRow
          label="Created"
          value={formatDateTime(episode.createdAt)}
        />
        {timelineMetrics.summaryText ? (
          <ResponseInfoRow
            label="Response"
            value={timelineMetrics.summaryText}
          />
        ) : null}
        <ResponseInfoRow label="Incidents" value={episode.incidentCount ?? 0} />
        <RecordOwnersAndLabels
          list="incidentEpisodes"
          projectId={projectId}
          recordId={episodeId}
        />
      </ResponseSection>
      <ResponseSection
        title="Root Cause"
        actionLabel={rootCauseText ? "Edit" : undefined}
        onAction={
          rootCauseText
            ? () => {
                setEditingMarkdownField("rootCause");
              }
            : undefined
        }
      >
        <RootCauseCard
          rootCauseText={rootCauseText}
          addActionLabel="Add root cause"
          onEdit={() => {
            setEditingMarkdownField("rootCause");
          }}
        />
      </ResponseSection>
      <ResponseSection
        title="Remediation Notes"
        actionLabel={remediationNotesText ? "Edit" : undefined}
        onAction={
          remediationNotesText
            ? () => {
                setEditingMarkdownField("remediationNotes");
              }
            : undefined
        }
      >
        <RootCauseCard
          rootCauseText={remediationNotesText}
          emptyText="No remediation steps documented yet."
          addActionLabel="Add remediation"
          testIDPrefix="remediation-notes"
          onEdit={() => {
            setEditingMarkdownField("remediationNotes");
          }}
        />
      </ResponseSection>
      {(publicNotes && publicNotes.length > 0) ||
      pendingPublicNotes.length > 0 ? (
        <View style={{ marginBottom: spacing.xl }}>
          <NotesSection
            notes={publicNotes}
            pendingNotes={pendingPublicNotes}
            currentUserId={currentUserId}
            onEditNote={(note: NoteItem) => {
              setEditingNote({
                id: note._id,
                text: toPlainText(note.note),
                isPublic: true,
              });
              setNoteVisibility("public");
              setNoteModalVisible(true);
            }}
            onDeleteNote={(note: NoteItem) => {
              handleDeleteNote(note, true);
            }}
            setNoteModalVisible={(visible: boolean) => {
              if (visible) {
                openNoteModal("public");
              } else {
                setNoteModalVisible(false);
              }
            }}
            title="Status Page Updates"
            actionLabel="Post Update"
            testIDPrefix="public-notes"
            badgeLabel="Public"
          />
        </View>
      ) : null}
      <View style={{ marginBottom: spacing.xl }}>
        <NotesSection
          notes={notes}
          pendingNotes={pendingInternalNotes}
          currentUserId={currentUserId}
          onEditNote={(note: NoteItem) => {
            setEditingNote({
              id: note._id,
              text: toPlainText(note.note),
              isPublic: false,
            });
            setNoteVisibility("internal");
            setNoteModalVisible(true);
          }}
          onDeleteNote={(note: NoteItem) => {
            handleDeleteNote(note, false);
          }}
          setNoteModalVisible={(visible: boolean) => {
            if (visible) {
              openNoteModal("internal");
            } else {
              setNoteModalVisible(false);
            }
          }}
          isLoading={notesLoading}
          isError={notesError}
          onRetry={refetchNotes}
        />
      </View>
      {feedError ? (
        <QueryErrorNotice
          message="Unable to load the latest activity."
          retryLabel="Retry activity"
          onRetry={refetchFeed}
          error={feedFailure}
        />
      ) : null}
      {feed && feed.length > 0 ? (
        <ResponseSection title="Activity Feed" count={feed.length}>
          <FeedTimeline feed={feed} maxInitialItems={5} />
        </ResponseSection>
      ) : null}
      <AddNoteModal
        visible={noteModalVisible}
        onClose={() => {
          setEditingNote(null);
          setNoteModalVisible(false);
        }}
        onSubmit={handleAddNote}
        isSubmitting={submittingNote}
        allowPublic
        initialVisibility={noteVisibility}
        onVisibilityChange={setNoteVisibility}
        onSubmitPublic={handleAddPublicNote}
        templates={noteTemplates}
        editingNote={editingNote}
      />
      <MarkdownEditorSheet
        visible={editingMarkdownField !== null}
        testID={
          editingMarkdownField === "remediationNotes"
            ? "remediation-editor-sheet"
            : "root-cause-editor-sheet"
        }
        title={
          editingMarkdownField === "remediationNotes"
            ? "Remediation Notes"
            : "Root Cause"
        }
        description={
          editingMarkdownField === "remediationNotes"
            ? "Document recovery steps and follow-up actions. Markdown is supported."
            : "Explain what caused this incident episode. Markdown is supported."
        }
        placeholder={
          editingMarkdownField === "remediationNotes"
            ? "Steps taken to restore service..."
            : "Describe the root cause..."
        }
        icon={
          editingMarkdownField === "remediationNotes"
            ? "medkit-outline"
            : "bulb-outline"
        }
        initialValue={
          editingMarkdownField === "remediationNotes"
            ? remediationNotesRaw
            : rootCauseTextRaw
        }
        saving={savingMarkdownField}
        onSave={handleSaveMarkdownField}
        onClose={() => {
          setEditingMarkdownField(null);
        }}
      />
      {offeredStates.length > 0 ? (
        <StatePickerSheet
          visible={stateSheetVisible}
          recordLabel="incident episode"
          states={offeredStates}
          currentStateId={currentStateId}
          isSubmitting={changingState}
          onSelectState={(stateId: string, stateName: string) => {
            setStateSheetVisible(false);
            void handleStateChange(stateId, stateName);
          }}
          onClose={() => {
            setStateSheetVisible(false);
          }}
        />
      ) : null}
      <SeverityPickerSheet
        visible={severitySheetVisible}
        kind="incident-episode"
        projectId={projectId}
        recordId={episodeId}
        currentSeverityId={episode.incidentSeverity?._id}
        onUpdated={async () => {
          await Promise.allSettled([refetchEpisode(), refetchFeed()]);
          await queryClient.invalidateQueries({
            queryKey: ["incident-episodes"],
          });
        }}
        onClose={() => {
          setSeveritySheetVisible(false);
        }}
      />
      <OwnersManagerSheet
        visible={ownersSheetVisible}
        kind="incident-episode"
        projectId={projectId}
        recordId={episodeId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: [
                "record-owners",
                "incidentEpisodes",
                projectId,
                episodeId,
              ],
            }),
            refetchFeed(),
          ]);
        }}
        onClose={() => {
          setOwnersSheetVisible(false);
        }}
      />
      <LabelsManagerSheet
        visible={labelsSheetVisible}
        kind="incident-episode"
        projectId={projectId}
        recordId={episodeId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: [
                "record-labels",
                "incidentEpisodes",
                projectId,
                episodeId,
              ],
            }),
            refetchFeed(),
          ]);
        }}
        onClose={() => {
          setLabelsSheetVisible(false);
        }}
      />
      <PageOnCallSheet
        visible={pageOnCallSheetVisible}
        kind="incident-episode"
        projectId={projectId}
        recordId={episodeId}
        onPaged={async () => {
          await Promise.allSettled([
            refetchFeed(),
            passOn.refetch(),
            observer.refetch(),
          ]);
        }}
        onClose={() => {
          setPageOnCallSheetVisible(false);
        }}
      />
    </ScrollView>
  );
}
