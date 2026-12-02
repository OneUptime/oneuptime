import React, { useState, useCallback } from "react";
import {
  ScrollView,
  RefreshControl,
  Alert,
  Linking,
  Pressable,
  StyleSheet,
  Text,
  View,
  type ViewStyle,
} from "react-native";
import { LinearGradient } from "expo-linear-gradient";
import { Ionicons } from "@expo/vector-icons";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { elevation, radius, spacing, typography } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import QueryErrorNotice from "../components/QueryErrorNotice";
import RecordOwnersAndLabels from "../components/RecordOwnersAndLabels";
import {
  useIncidentDetail,
  useIncidentStates,
  useIncidentStateTimeline,
  useIncidentFeed,
} from "../hooks/useIncidentDetail";
import {
  useIncidentMembers,
  useIncidentNoteTemplates,
  useIncidentVideoCalls,
  useOptionalCurrentUserId,
} from "../hooks/useIncidentCommanderExtras";
import { useIncidentNotes } from "../hooks/useIncidentNotes";
import {
  useIncidentPublicNoteReach,
  useIncidentPublicNotes,
} from "../hooks/useIncidentPublicNotes";
import {
  changeIncidentState,
  updateIncidentRootCauseAndRemediation,
} from "../api/incidents";
import {
  createIncidentNote,
  deleteIncidentNote,
  deleteIncidentPublicNote,
  updateIncidentNote,
  updateIncidentPublicNote,
} from "../api/incidentNotes";
import {
  createIncidentPublicNote,
  type IncidentMemberItem,
  type IncidentVideoCallItem,
} from "../api/incidentCommander";
import {
  executeOrQueueMutation,
  type ExecuteOrQueueResult,
  type PendingOfflineNote,
} from "../api/offlineMutationQueue";
import {
  useOfflineMutationQueue,
  type UseOfflineMutationQueueResult,
} from "../hooks/useOfflineMutationQueue";
import Banner from "../components/Banner";
import { rgbToHex, withAlpha } from "../utils/color";
import { formatDateTime } from "../utils/date";
import { getFriendlyErrorMessage } from "../utils/error";
import { toPlainText } from "../utils/text";
import {
  computeResponseTimelineSummary,
  type ResponseTimelineSummary,
} from "../utils/stateTimelineMetrics";
import { getResolvedState, isResolvedStateId } from "../utils/resolvedState";
import {
  getAcknowledgedState,
  isAcknowledgedById,
} from "../utils/acknowledgedState";
import type {
  IncidentsStackParamList,
  MainTabParamList,
} from "../navigation/types";
import { openRecordInWeb, shareRecord } from "../utils/webRecordLink";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import AddNoteModal, { type NoteVisibility } from "../components/AddNoteModal";
import EmptyState from "../components/EmptyState";
import FeedTimeline from "../components/FeedTimeline";
import MarkdownEditorSheet from "../components/MarkdownEditorSheet";
import StatePickerSheet from "../components/StatePickerSheet";
import {
  LabelsManagerSheet,
  OwnersManagerSheet,
  PageOnCallSheet,
  SeverityPickerSheet,
} from "../components/CommanderActionSheets";
import {
  CommanderActionGrid,
  DetailHeaderIconButton,
  ResponseDetailHeader,
  ResponseDetailSkeleton,
  ResponseActions,
  ResponseGuidance,
  ResponseInfoRow,
  ResponseMonitorsRow,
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
import { useToast } from "../components/Toast";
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
import type { IncidentItem, IncidentState, NoteItem } from "../api/types";

type Props = NativeStackScreenProps<IncidentsStackParamList, "IncidentDetail">;

export default function IncidentDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { incidentId, projectId } = route.params;
  const { theme } = useTheme();
  const { showToast } = useToast();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: QueryClient = useQueryClient();

  const {
    data: incident,
    isLoading,
    isError,
    refetch: refetchIncident,
  } = useIncidentDetail(projectId, incidentId);
  const {
    data: states,
    isError: statesError,
    error: statesFailure,
    refetch: refetchStates,
  } = useIncidentStates(projectId);
  const { data: stateTimeline, refetch: refetchTimeline } =
    useIncidentStateTimeline(projectId, incidentId);
  const {
    data: feed,
    isError: feedError,
    error: feedFailure,
    refetch: refetchFeed,
  } = useIncidentFeed(projectId, incidentId);
  const {
    data: notes,
    isLoading: notesLoading,
    isError: notesError,
    refetch: refetchNotes,
  } = useIncidentNotes(projectId, incidentId);
  const { data: publicNotes, refetch: refetchPublicNotes } =
    useIncidentPublicNotes(projectId, incidentId);
  const { data: incidentMembers, refetch: refetchMembers } = useIncidentMembers(
    projectId,
    incidentId,
  );
  const { data: videoCalls, refetch: refetchVideoCalls } =
    useIncidentVideoCalls(projectId, incidentId);

  const currentUserId: string | null = useOptionalCurrentUserId();
  const { successFeedback, errorFeedback } = useHaptics();
  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const hasQueuedChanges: boolean = offlineQueue.hasPendingForRecord(
    "incident",
    incidentId,
  );
  const pendingInternalNotes: PendingOfflineNote[] =
    offlineQueue.getPendingNotesForRecord("incident", incidentId, {
      isPublic: false,
    });
  const pendingPublicNotes: PendingOfflineNote[] =
    offlineQueue.getPendingNotesForRecord("incident", incidentId, {
      isPublic: true,
    });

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

  const { data: publicNoteReach, isLoading: loadingPublicNoteReach } =
    useIncidentPublicNoteReach(
      projectId,
      incidentId,
      noteModalVisible && noteVisibility === "public" && !editingNote,
    );
  const { data: noteTemplates } = useIncidentNoteTemplates(
    projectId,
    noteModalVisible && !editingNote,
  );

  // "Escalate", for the person an on-call policy is paging about it.
  const passOn: PassOnControls = usePassOnAction({
    projectId,
    recordType: "incident",
    recordId: incidentId,
    recordLabel: "incident",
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
    recordType: "incident",
    recordId: incidentId,
    recordLabel: "incident",
    // Saying so is news on the feed.
    onSeen: () => {
      return refetchFeed();
    },
  });

  const { refreshing, onRefresh } = useRefresh(async () => {
    await Promise.allSettled([
      refetchIncident(),
      refetchStates(),
      refetchTimeline(),
      refetchFeed(),
      refetchNotes(),
      refetchPublicNotes(),
      refetchMembers(),
      refetchVideoCalls(),
      queryClient.invalidateQueries({
        queryKey: ["record-owners", "incidents", projectId, incidentId],
      }),
      queryClient.invalidateQueries({
        queryKey: ["record-labels", "incidents", projectId, incidentId],
      }),
      passOn.refetch(),
      observer.refetch(),
    ]);
  });

  const handleStateChange: (
    stateId: string,
    stateName: string,
    actionKey?: string,
  ) => Promise<void> = useCallback(
    async (stateId: string, stateName: string, actionKey?: string) => {
      if (!incident) {
        return;
      }
      const queryKey: string[] = ["incident", projectId, incidentId];
      const previousData: IncidentItem | undefined =
        queryClient.getQueryData(queryKey);
      const newState: IncidentState | undefined = states?.find(
        (s: IncidentState) => {
          return s._id === stateId;
        },
      );
      if (newState) {
        queryClient.setQueryData(queryKey, {
          ...incident,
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
            type: "incident-state-change",
            projectId,
            incidentId,
            incidentStateId: stateId,
            stateName,
          },
          () => {
            return changeIncidentState(projectId, incidentId, stateId);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.all([
            refetchIncident(),
            refetchTimeline(),
            refetchFeed(),
          ]);
          await queryClient.invalidateQueries({ queryKey: ["incidents"] });
          showToast({
            message: `Marked as ${stateName}`,
            tone: "success",
          });
        } else {
          showToast({
            message: "Queued — will sync when online",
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
      incidentId,
      incident,
      states,
      refetchIncident,
      refetchTimeline,
      refetchFeed,
      queryClient,
      showToast,
      successFeedback,
      errorFeedback,
    ],
  );

  // Where Acknowledge and Resolve move it: the project's own two states.
  const acknowledgeState: IncidentState | undefined =
    getAcknowledgedState(states);
  const resolveState: IncidentState | undefined = getResolvedState(states);

  const currentStateId: string | undefined =
    incident?.currentIncidentState?._id;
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
    ready: Boolean(incident) && Boolean(states) && passOn.pagesSettled,
    // Only I've seen it waits for these: Acknowledge and Escalate never do.
    observerPagesSettled: observer.pagesSettled,
    state: {
      recordType: "incident",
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
        ? handleStateChange(acknowledgeState._id, acknowledgeState.name)
        : undefined;
    },
    acknowledgeAgain: passOn.acknowledgeAgain,
    askToEscalate: passOn.askToPassOn,
    // Never the record's Acknowledge: only the reader's page is marked seen.
    markSeen: observer.markSeen,
  });

  const handleAddNote: (noteText: string) => Promise<void> = useCallback(
    async (noteText: string) => {
      setSubmittingNote(true);
      try {
        if (editingNote) {
          if (editingNote.isPublic) {
            await updateIncidentPublicNote(projectId, editingNote.id, noteText);
            await Promise.allSettled([refetchPublicNotes(), refetchFeed()]);
          } else {
            await updateIncidentNote(projectId, editingNote.id, noteText);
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
            type: "incident-note",
            projectId,
            incidentId,
            note: noteText,
            isPublic: false,
          },
          () => {
            return createIncidentNote(projectId, incidentId, noteText);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.allSettled([refetchNotes(), refetchFeed()]);
          showToast({ message: "Internal note added", tone: "success" });
        } else {
          showToast({
            message: "Note queued — will sync when online",
            tone: "warning",
          });
        }
        setNoteModalVisible(false);
      } catch (err: unknown) {
        await errorFeedback();
        Alert.alert(
          "Error",
          editingNote ? getFriendlyErrorMessage(err) : "Failed to add note.",
        );
      } finally {
        setSubmittingNote(false);
      }
    },
    [
      projectId,
      incidentId,
      editingNote,
      refetchNotes,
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
        if (!note._id) {
          return;
        }
        Alert.alert(
          isPublic ? "Delete status update?" : "Delete note?",
          "This cannot be undone.",
          [
            { text: "Cancel", style: "cancel" },
            {
              text: "Delete",
              style: "destructive",
              onPress: () => {
                void (async (): Promise<void> => {
                  try {
                    if (isPublic) {
                      await deleteIncidentPublicNote(projectId, note._id);
                      await Promise.allSettled([
                        refetchPublicNotes(),
                        refetchFeed(),
                      ]);
                    } else {
                      await deleteIncidentNote(projectId, note._id);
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
        await updateIncidentRootCauseAndRemediation(projectId, incidentId, {
          [editingMarkdownField]: value,
        });
        await successFeedback();
        await Promise.allSettled([refetchIncident(), refetchFeed()]);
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
      incidentId,
      refetchIncident,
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
            type: "incident-note",
            projectId,
            incidentId,
            note: noteText,
            isPublic: true,
            notifySubscribers: options.notifySubscribers,
          },
          () => {
            return createIncidentPublicNote(projectId, incidentId, noteText, {
              shouldStatusPageSubscribersBeNotifiedOnNoteCreated:
                options.notifySubscribers,
            });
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
      incidentId,
      refetchPublicNotes,
      refetchFeed,
      successFeedback,
      errorFeedback,
    ],
  );

  const openNoteModal: (initialVisibility: NoteVisibility) => void =
    useCallback((initialVisibility: NoteVisibility): void => {
      setEditingNote(null);
      setNoteVisibility(initialVisibility);
      setNoteModalVisible(true);
    }, []);

  const handleOpenMonitor: (monitorId: string) => void = useCallback(
    (monitorId: string): void => {
      const parent: BottomTabNavigationProp<MainTabParamList> | undefined =
        navigation?.getParent?.<BottomTabNavigationProp<MainTabParamList>>();

      if (!parent) {
        return;
      }

      parent.navigate("Monitors", {
        screen: "MonitorDetail",
        initial: false,
        params: {
          monitorId,
          projectId,
        },
      });
    },
    [navigation, projectId],
  );

  /*
   * The loading, failed and missing states share the page's gutters so the
   * layout does not jump when the incident lands.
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

  /*
   * Nothing to show, and the two reasons for that are not the same reason.
   *
   * This screen is where a page lands: the responder tapped a push
   * notification about an incident that is still burning. "Incident not
   * found." was every one of those endings - the token expired, the gateway
   * was down, the train went into a tunnel - and it told the responder the
   * page they were woken for does not exist, with nothing to press. Checkout
   * was still down.
   *
   * So a failure that might clear says so and offers another go, and only a
   * request that succeeded and found nothing is allowed to say the incident is
   * gone. Telling them apart takes no cleverness now: `fetchIncidentById`
   * resolves `null` for an incident that is not there, so a deleted incident
   * reaches us as settled data and `isError` means only that the request
   * failed.
   *
   * Note the guard is inside `!incident`: a refresh that fails while the
   * incident is already on screen must not replace it with an error page,
   * because a stale incident is worth vastly more here than an apology.
   */
  if (!incident) {
    if (isError) {
      return (
        <ScrollView
          style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
          contentContainerStyle={placeholderContainerStyle}
        >
          <EmptyState
            title="Something went wrong"
            subtitle="This incident could not be loaded, which is not the same as it no longer existing. Try again."
            icon="error"
            actionLabel="Retry"
            onAction={() => {
              return refetchIncident();
            }}
          />
        </ScrollView>
      );
    }

    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={placeholderContainerStyle}
      >
        <EmptyState
          title="Incident not found"
          subtitle="This incident no longer exists, or it is not part of this project."
          icon="incidents"
        />
      </ScrollView>
    );
  }

  const stateColor: string = incident.currentIncidentState?.color
    ? rgbToHex(incident.currentIncidentState.color)
    : theme.colors.textTertiary;

  const rootCauseTextRaw: string = toPlainText(incident.rootCause);
  const rootCauseText: string | undefined =
    rootCauseTextRaw.trim() || undefined;
  const remediationNotesRaw: string = toPlainText(incident.remediationNotes);
  const remediationNotesText: string | undefined =
    remediationNotesRaw.trim() || undefined;
  const descriptionText: string = toPlainText(incident.description);
  const timelineMetrics: ResponseTimelineSummary =
    computeResponseTimelineSummary({
      startedAt: incident.declaredAt || incident.createdAt,
      timeline: stateTimeline,
      states,
    });
  const activeVideoCall: IncidentVideoCallItem | undefined = videoCalls?.[0];
  const rolesList: IncidentMemberItem[] = incidentMembers ?? [];
  const parentEpisodeId: string | null =
    incident.incidentEpisode?._id ?? incident.incidentEpisodeId ?? null;
  const parentEpisodeLabel: string = (() => {
    const ep: IncidentItem["incidentEpisode"] = incident.incidentEpisode;
    const epNum: string =
      ep?.episodeNumberWithPrefix ||
      (ep?.episodeNumber !== undefined ? `#${ep.episodeNumber}` : "");
    const epTitle: string = toPlainText(ep?.title).trim();
    if (epNum && epTitle) {
      return `${epNum} · ${epTitle}`;
    }
    return epTitle || epNum || "View parent episode";
  })();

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
          accessibilityLabel: "Acknowledge incident",
          icon: responseActionIcons.acknowledge,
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
          accessibilityLabel: "Resolve incident",
          icon: responseActionIcons.resolve,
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
      ? "This incident is resolved. Review the context and team notes below."
      : stage === "pagedAgain"
        ? "This incident is still not resolved. Acknowledge again if you're still on it, or escalate it."
        : stage === "pagedToHelp"
          ? "A responder has acknowledged this incident, and you're being paged to help. Acknowledge again to answer your page, or escalate it."
          : stage === "observer"
            ? getObserverPageGuidance("incident")
            : stage === "acknowledged"
              ? "A responder has acknowledged this incident. Resolve it once recovery is confirmed."
              : "Acknowledge to let your team know you are responding. Resolve once recovery is confirmed.";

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
        title={incident.title}
        kind="Incident"
        number={
          incident.incidentNumberWithPrefix || `#${incident.incidentNumber}`
        }
        state={incident.currentIncidentState?.name}
        stateColor={stateColor}
        severity={incident.incidentSeverity?.name}
        severityColor={
          incident.incidentSeverity?.color
            ? rgbToHex(incident.incidentSeverity.color)
            : undefined
        }
        meta={
          incident.declaredAt
            ? describeResponseAge("Declared", incident.declaredAt)
            : describeResponseAge("Created", incident.createdAt)
        }
        headerActions={
          <>
            <DetailHeaderIconButton
              testID="incident-open-web-button"
              icon="open-outline"
              accessibilityLabel="Open incident in web browser"
              onPress={() => {
                void openRecordInWeb({
                  kind: "incident",
                  projectId,
                  recordId: incidentId,
                });
              }}
            />
            <DetailHeaderIconButton
              testID="incident-share-button"
              icon="share-outline"
              accessibilityLabel="Share incident link"
              onPress={() => {
                void shareRecord({
                  kind: "incident",
                  projectId,
                  recordId: incidentId,
                  title: incident.title,
                  number:
                    incident.incidentNumberWithPrefix ||
                    (incident.incidentNumber
                      ? `#${incident.incidentNumber}`
                      : undefined),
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
      {activeVideoCall ? (
        <Pressable
          testID="incident-war-room-card"
          accessibilityRole="button"
          accessibilityLabel={`Join war-room call${activeVideoCall.title ? `: ${activeVideoCall.title}` : ""}`}
          onPress={() => {
            void Linking.openURL(activeVideoCall.joinUrl).catch(() => {
              Alert.alert(
                "Could not open meeting",
                "Check that a compatible browser or meeting app is installed.",
              );
            });
          }}
          style={({ pressed }: { pressed: boolean }): ViewStyle => {
            return {
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.md,
              padding: spacing.md + 2,
              marginBottom: spacing.lg,
              borderRadius: radius.lg,
              overflow: "hidden",
              borderWidth: 1,
              borderColor: withAlpha(theme.colors.actionPrimary, 0.35),
              backgroundColor: pressed
                ? withAlpha(
                    theme.colors.actionPrimary,
                    theme.dark ? 0.24 : 0.14,
                  )
                : theme.colors.backgroundElevated,
              transform: pressed ? [{ scale: 0.99 }] : undefined,
              ...elevation("card", theme.dark),
            };
          }}
        >
          <LinearGradient
            pointerEvents="none"
            colors={[
              withAlpha(theme.colors.actionPrimary, theme.dark ? 0.2 : 0.1),
              withAlpha(theme.colors.accentCyan, theme.dark ? 0.1 : 0.04),
            ]}
            start={{ x: 0, y: 0.5 }}
            end={{ x: 1, y: 0.5 }}
            style={StyleSheet.absoluteFill}
          />
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              bottom: 0,
              width: 3.5,
              backgroundColor: theme.colors.actionPrimary,
            }}
          />
          <View
            style={{
              width: 40,
              height: 40,
              borderRadius: radius.md,
              alignItems: "center",
              justifyContent: "center",
              backgroundColor: theme.colors.actionPrimary,
            }}
          >
            <Ionicons
              name="videocam"
              size={20}
              color={theme.colors.textInverse}
            />
          </View>
          <View style={{ flex: 1, gap: 2 }}>
            <Text
              style={{
                ...typography.headline,
                color: theme.colors.textPrimary,
              }}
            >
              {activeVideoCall.title || "Incident War Room"}
            </Text>
            <Text
              style={{
                ...typography.footnote,
                color: theme.colors.textSecondary,
              }}
            >
              {activeVideoCall.provider
                ? `Join ${activeVideoCall.provider} call`
                : "Tap to join video bridge"}
            </Text>
          </View>
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs,
              paddingHorizontal: spacing.md,
              paddingVertical: spacing.xs + 2,
              borderRadius: radius.pill,
              backgroundColor: theme.colors.actionPrimary,
            }}
          >
            <Text
              style={{
                ...typography.footnote,
                fontWeight: "700",
                color: theme.colors.textInverse,
              }}
            >
              Join Call
            </Text>
            <Ionicons
              name="arrow-forward"
              size={13}
              color={theme.colors.textInverse}
            />
          </View>
        </Pressable>
      ) : null}
      <CommanderActionGrid
        testID="incident-commander-actions"
        items={[
          ...(states && states.length > 1
            ? [
                {
                  testID: "incident-change-state-button",
                  label: isResolved ? "Reopen" : "State",
                  accessibilityLabel: isResolved
                    ? "Reopen incident"
                    : "Change incident state",
                  icon: (isResolved
                    ? "refresh-outline"
                    : "swap-horizontal-outline") as CommanderActionItem["icon"],
                  iconColor: theme.colors.actionPrimary,
                  disabled: changingState,
                  onPress: () => {
                    setStateSheetVisible(true);
                  },
                },
              ]
            : []),
          {
            testID: "incident-change-severity-button",
            label: "Severity",
            accessibilityLabel: "Change incident severity",
            icon: "flame-outline",
            iconColor: theme.colors.statusWarning,
            onPress: () => {
              setSeveritySheetVisible(true);
            },
          },
          {
            testID: "incident-manage-owners-button",
            label: "Owners",
            accessibilityLabel: "Manage incident owners",
            icon: "people-outline",
            iconColor: theme.colors.actionPrimary,
            onPress: () => {
              setOwnersSheetVisible(true);
            },
          },
          {
            testID: "incident-manage-labels-button",
            label: "Labels",
            accessibilityLabel: "Manage incident labels",
            icon: "pricetags-outline",
            iconColor: theme.colors.accentCyan,
            onPress: () => {
              setLabelsSheetVisible(true);
            },
          },
          {
            testID: "incident-page-oncall-button",
            label: "Page On-Call",
            accessibilityLabel: "Page on-call policy",
            icon: "megaphone-outline",
            iconColor: theme.colors.statusError,
            onPress: () => {
              setPageOnCallSheetVisible(true);
            },
          },
          {
            testID: "incident-public-update-button",
            label: "Status Update",
            accessibilityLabel: "Post public status page update",
            icon: "globe-outline",
            iconColor: theme.colors.statusSuccess,
            onPress: () => {
              openNoteModal("public");
            },
          },
        ]}
      />
      {descriptionText ? (
        <ResponseSection title="Description" iconName="document-text-outline">
          <MarkdownContent content={descriptionText} />
        </ResponseSection>
      ) : null}
      <ResponseSection title="Details" iconName="information-circle-outline">
        {incident.declaredAt ? (
          <ResponseInfoRow
            label="Declared"
            value={formatDateTime(incident.declaredAt)}
          />
        ) : null}
        <ResponseInfoRow
          label="Created"
          value={formatDateTime(incident.createdAt)}
        />
        {timelineMetrics.summaryText ? (
          <ResponseInfoRow
            label="Response"
            value={timelineMetrics.summaryText}
          />
        ) : null}
        {incident.monitors?.length > 0 ? (
          <ResponseMonitorsRow
            label="Monitors"
            monitors={incident.monitors}
            onPressMonitor={handleOpenMonitor}
          />
        ) : null}
        {parentEpisodeId ? (
          <Pressable
            testID="incident-parent-episode-row"
            accessibilityRole="button"
            accessibilityLabel={`Episode: ${parentEpisodeLabel}`}
            onPress={() => {
              navigation?.navigate?.("IncidentEpisodeDetail", {
                episodeId: parentEpisodeId,
                projectId,
              });
            }}
            style={({ pressed }: { pressed: boolean }): ViewStyle => {
              return {
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.lg,
                minHeight: 44,
                paddingVertical: spacing.md,
                opacity: pressed ? 0.65 : 1,
              };
            }}
          >
            <Text
              style={{
                ...typography.subhead,
                width: 96,
                flexShrink: 0,
                color: theme.colors.textSecondary,
              }}
            >
              Episode
            </Text>
            <View
              style={{
                flex: 1,
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs,
              }}
            >
              <Ionicons
                name="layers-outline"
                size={15}
                color={theme.colors.actionPrimary}
              />
              <Text
                numberOfLines={2}
                style={{
                  ...typography.subhead,
                  flex: 1,
                  fontWeight: "600",
                  color: theme.colors.actionPrimary,
                }}
              >
                {parentEpisodeLabel}
              </Text>
              <Ionicons
                name="chevron-forward"
                size={16}
                color={theme.colors.textTertiary}
              />
            </View>
          </Pressable>
        ) : null}
        {rolesList.length > 0 ? (
          <View
            testID="incident-roles-row"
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
                color: theme.colors.textSecondary,
              }}
            >
              Roles
            </Text>
            <View style={{ flex: 1, gap: spacing.xs + 2 }}>
              {rolesList.map((member: IncidentMemberItem) => {
                return (
                  <View
                    key={member._id}
                    testID={`incident-role-${member._id}`}
                    style={{
                      flexDirection: "row",
                      flexWrap: "wrap",
                      alignItems: "center",
                      gap: spacing.xs + 2,
                    }}
                  >
                    <View
                      style={{
                        paddingHorizontal: spacing.sm,
                        paddingVertical: 2,
                        borderRadius: radius.pill,
                        backgroundColor: withAlpha(
                          member.roleColor
                            ? rgbToHex(member.roleColor)
                            : theme.colors.actionPrimary,
                          theme.dark ? 0.22 : 0.12,
                        ),
                      }}
                    >
                      <Text
                        style={{
                          ...typography.caption,
                          fontWeight: "700",
                          color: theme.colors.textPrimary,
                        }}
                      >
                        {member.roleName}
                      </Text>
                    </View>
                    <Text
                      style={{
                        ...typography.subhead,
                        color: theme.colors.textPrimary,
                      }}
                    >
                      {member.userName}
                    </Text>
                  </View>
                );
              })}
            </View>
          </View>
        ) : null}
        <RecordOwnersAndLabels
          list="incidents"
          projectId={projectId}
          recordId={incidentId}
        />
      </ResponseSection>
      <ResponseSection
        title="Root Cause"
        iconName="bulb-outline"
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
        iconName="medkit-outline"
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
            iconName="globe-outline"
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
        <ResponseSection
          title="Activity Feed"
          iconName="pulse-outline"
          count={feed.length}
        >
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
        publicNoteReach={publicNoteReach}
        isLoadingReach={loadingPublicNoteReach}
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
            : "Explain what caused this incident. Markdown is supported."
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
      <LabelsManagerSheet
        visible={labelsSheetVisible}
        kind="incident"
        projectId={projectId}
        recordId={incidentId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: ["record-labels", "incidents", projectId, incidentId],
            }),
            refetchFeed(),
          ]);
        }}
        onClose={() => {
          setLabelsSheetVisible(false);
        }}
      />
      {states && states.length > 0 ? (
        <StatePickerSheet
          visible={stateSheetVisible}
          recordLabel="incident"
          states={states}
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
        kind="incident"
        projectId={projectId}
        recordId={incidentId}
        currentSeverityId={incident.incidentSeverity?._id}
        onUpdated={async () => {
          await Promise.allSettled([refetchIncident(), refetchFeed()]);
          await queryClient.invalidateQueries({ queryKey: ["incidents"] });
        }}
        onClose={() => {
          setSeveritySheetVisible(false);
        }}
      />
      <OwnersManagerSheet
        visible={ownersSheetVisible}
        kind="incident"
        projectId={projectId}
        recordId={incidentId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: ["record-owners", "incidents", projectId, incidentId],
            }),
            refetchFeed(),
          ]);
        }}
        onClose={() => {
          setOwnersSheetVisible(false);
        }}
      />
      <PageOnCallSheet
        visible={pageOnCallSheetVisible}
        kind="incident"
        projectId={projectId}
        recordId={incidentId}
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
