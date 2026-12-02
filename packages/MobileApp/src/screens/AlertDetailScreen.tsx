import React, { useState, useCallback } from "react";
import {
  ScrollView,
  RefreshControl,
  Alert,
  Pressable,
  Text,
  View,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import type {
  NativeStackNavigationProp,
  NativeStackScreenProps,
} from "@react-navigation/native-stack";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { spacing, typography } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import QueryErrorNotice from "../components/QueryErrorNotice";
import RecordOwnersAndLabels from "../components/RecordOwnersAndLabels";
import {
  useAlertDetail,
  useAlertStates,
  useAlertStateTimeline,
  useAlertFeed,
} from "../hooks/useAlertDetail";
import {
  useAlertNoteTemplates,
  useOptionalCurrentUserId,
} from "../hooks/useIncidentCommanderExtras";
import { useAlertNotes } from "../hooks/useAlertNotes";
import {
  changeAlertState,
  updateAlertRootCauseAndRemediation,
} from "../api/alerts";
import {
  createAlertNote,
  deleteAlertNote,
  updateAlertNote,
} from "../api/alertNotes";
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
import { rgbToHex } from "../utils/color";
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
  AlertsStackParamList,
  InboxStackParamList,
  MainTabParamList,
} from "../navigation/types";
import { openRecordInWeb, shareRecord } from "../utils/webRecordLink";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import type { AlertItem, AlertState, NoteItem } from "../api/types";
import AddNoteModal from "../components/AddNoteModal";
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
import { useProductsOffOnServer } from "../hooks/useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";

type Props = NativeStackScreenProps<AlertsStackParamList, "AlertDetail">;

export default function AlertDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { alertId, projectId } = route.params;
  const { theme } = useTheme();
  const { showToast } = useToast();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: QueryClient = useQueryClient();

  const {
    data: alert,
    isLoading,
    isError,
    refetch: refetchAlert,
  } = useAlertDetail(projectId, alertId);
  const {
    data: states,
    isError: statesError,
    error: statesFailure,
    refetch: refetchStates,
  } = useAlertStates(projectId);
  const { data: stateTimeline, refetch: refetchTimeline } =
    useAlertStateTimeline(projectId, alertId);
  const {
    data: feed,
    isError: feedError,
    error: feedFailure,
    refetch: refetchFeed,
  } = useAlertFeed(projectId, alertId);
  const {
    data: notes,
    isLoading: notesLoading,
    isError: notesError,
    refetch: refetchNotes,
  } = useAlertNotes(projectId, alertId);

  const currentUserId: string | null = useOptionalCurrentUserId();
  const productsOff: ReturnType<typeof useProductsOffOnServer> =
    useProductsOffOnServer();
  const canDeclareIncident: boolean = !productsOff.isOff(AppProduct.Incidents);
  const { successFeedback, errorFeedback } = useHaptics();
  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const hasQueuedChanges: boolean = offlineQueue.hasPendingForRecord(
    "alert",
    alertId,
  );
  const pendingInternalNotes: PendingOfflineNote[] =
    offlineQueue.getPendingNotesForRecord("alert", alertId);
  const [changingState, setChangingState] = useState(false);
  const [busyActionKey, setBusyActionKey] = useState<string | null>(null);
  const [noteModalVisible, setNoteModalVisible] = useState(false);
  const [editingNote, setEditingNote] = useState<{
    id: string;
    text: string;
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

  const { data: noteTemplates } = useAlertNoteTemplates(
    projectId,
    noteModalVisible && !editingNote,
  );

  // "Escalate", for the person an on-call policy is paging about it.
  const passOn: PassOnControls = usePassOnAction({
    projectId,
    recordType: "alert",
    recordId: alertId,
    recordLabel: "alert",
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
    recordType: "alert",
    recordId: alertId,
    recordLabel: "alert",
    // Saying so is news on the feed.
    onSeen: () => {
      return refetchFeed();
    },
  });

  const { refreshing, onRefresh } = useRefresh(async () => {
    await Promise.allSettled([
      refetchAlert(),
      refetchStates(),
      refetchTimeline(),
      refetchFeed(),
      refetchNotes(),
      queryClient.invalidateQueries({
        queryKey: ["record-owners", "alerts", projectId, alertId],
      }),
      queryClient.invalidateQueries({
        queryKey: ["record-labels", "alerts", projectId, alertId],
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
      if (!alert) {
        return;
      }
      const queryKey: string[] = ["alert", projectId, alertId];
      const previousData: unknown = queryClient.getQueryData(queryKey);
      const newState: AlertState | undefined = states?.find((s: AlertState) => {
        return s._id === stateId;
      });
      if (newState) {
        queryClient.setQueryData(queryKey, {
          ...alert,
          currentAlertState: {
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
            type: "alert-state-change",
            projectId,
            alertId,
            alertStateId: stateId,
            stateName,
          },
          () => {
            return changeAlertState(projectId, alertId, stateId);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.all([refetchAlert(), refetchTimeline(), refetchFeed()]);
          await queryClient.invalidateQueries({ queryKey: ["alerts"] });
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
      alertId,
      alert,
      states,
      refetchAlert,
      refetchTimeline,
      refetchFeed,
      queryClient,
      showToast,
      successFeedback,
      errorFeedback,
    ],
  );

  // Where Acknowledge and Resolve move it: the project's own two states.
  const acknowledgeState: AlertState | undefined = getAcknowledgedState(states);
  const resolveState: AlertState | undefined = getResolvedState(states);

  const currentStateId: string | undefined = alert?.currentAlertState?._id;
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
    ready: Boolean(alert) && Boolean(states) && passOn.pagesSettled,
    // Only I've seen it waits for these: Acknowledge and Escalate never do.
    observerPagesSettled: observer.pagesSettled,
    state: {
      recordType: "alert",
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
          await updateAlertNote(projectId, editingNote.id, noteText);
          await successFeedback();
          await Promise.allSettled([refetchNotes(), refetchFeed()]);
          showToast({ message: "Note updated", tone: "success" });
          setEditingNote(null);
          setNoteModalVisible(false);
          return;
        }

        const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
          {
            type: "alert-note",
            projectId,
            alertId,
            note: noteText,
          },
          () => {
            return createAlertNote(projectId, alertId, noteText);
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
      alertId,
      editingNote,
      refetchNotes,
      refetchFeed,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  const handleDeleteNote: (note: NoteItem) => void = useCallback(
    (note: NoteItem): void => {
      if (!note._id) {
        return;
      }
      Alert.alert("Delete note?", "This cannot be undone.", [
        { text: "Cancel", style: "cancel" },
        {
          text: "Delete",
          style: "destructive",
          onPress: () => {
            void (async (): Promise<void> => {
              try {
                await deleteAlertNote(projectId, note._id);
                await successFeedback();
                await Promise.allSettled([refetchNotes(), refetchFeed()]);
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
      ]);
    },
    [
      projectId,
      refetchNotes,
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
        await updateAlertRootCauseAndRemediation(projectId, alertId, {
          [editingMarkdownField]: value,
        });
        await successFeedback();
        await Promise.allSettled([refetchAlert(), refetchFeed()]);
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
      alertId,
      refetchAlert,
      refetchFeed,
      successFeedback,
      errorFeedback,
      showToast,
    ],
  );

  const handleDeclareIncidentFromAlert: () => void = useCallback((): void => {
    if (!alert) {
      return;
    }
    const nav: NativeStackNavigationProp<InboxStackParamList, "AlertDetail"> =
      navigation as unknown as NativeStackNavigationProp<
        InboxStackParamList,
        "AlertDetail"
      >;
    nav.navigate("CreateIncident", {
      projectId,
      prefillTitle: alert.title,
      prefillDescription: toPlainText(alert.description),
      prefillMonitorIds: alert.monitor?._id ? [alert.monitor._id] : [],
      sourceAlertId: alertId,
    });
  }, [alert, alertId, navigation, projectId]);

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
   * layout does not jump when the alert lands.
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
   * notification about an alert that is on fire somewhere. "Alert not found."
   * was every one of those endings - the token expired, the gateway was down,
   * the train went into a tunnel - and it told the responder the page they
   * were woken for does not exist, with nothing to press. The alert was still
   * on fire.
   *
   * So a failure that might clear says so and offers another go, and only a
   * request that succeeded and found nothing is allowed to say the alert is
   * gone. Telling them apart takes no cleverness now: `fetchAlertById` resolves
   * `null` for an alert that is not there, so a deleted alert reaches us as
   * settled data and `isError` means only that the request failed.
   *
   * Note the guard is inside `!alert`: a refresh that fails while the alert is
   * already on screen must not replace it with an error page, because a stale
   * alert is worth vastly more here than an apology.
   */
  if (!alert) {
    if (isError) {
      return (
        <ScrollView
          style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
          contentContainerStyle={placeholderContainerStyle}
        >
          <EmptyState
            title="Something went wrong"
            subtitle="This alert could not be loaded, which is not the same as it no longer existing. Try again."
            icon="error"
            actionLabel="Retry"
            onAction={() => {
              return refetchAlert();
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
          title="Alert not found"
          subtitle="This alert no longer exists, or it is not part of this project."
          icon="alerts"
        />
      </ScrollView>
    );
  }

  const stateColor: string = alert.currentAlertState?.color
    ? rgbToHex(alert.currentAlertState.color)
    : theme.colors.textTertiary;

  const rootCauseTextRaw: string = toPlainText(alert.rootCause);
  const rootCauseText: string | undefined =
    rootCauseTextRaw.trim() || undefined;
  const remediationNotesRaw: string = toPlainText(alert.remediationNotes);
  const remediationNotesText: string | undefined =
    remediationNotesRaw.trim() || undefined;
  const descriptionText: string = toPlainText(alert.description);
  const timelineMetrics: ResponseTimelineSummary =
    computeResponseTimelineSummary({
      startedAt: alert.createdAt,
      timeline: stateTimeline,
      states,
    });
  const parentEpisodeId: string | null =
    alert.alertEpisode?._id ?? alert.alertEpisodeId ?? null;
  const parentEpisodeLabel: string = (() => {
    const ep: AlertItem["alertEpisode"] = alert.alertEpisode;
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
          accessibilityLabel: "Acknowledge alert",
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
          accessibilityLabel: "Resolve alert",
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
      ? "This alert is resolved. Review the context and team notes below."
      : stage === "pagedAgain"
        ? "This alert is still not resolved. Acknowledge again if you're still on it, or escalate it."
        : stage === "pagedToHelp"
          ? "A responder has acknowledged this alert, and you're being paged to help. Acknowledge again to answer your page, or escalate it."
          : stage === "observer"
            ? getObserverPageGuidance("alert")
            : stage === "acknowledged"
              ? "A responder has acknowledged this alert. Resolve it once recovery is confirmed."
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
        title={alert.title}
        kind="Alert"
        number={alert.alertNumberWithPrefix || `#${alert.alertNumber}`}
        state={alert.currentAlertState?.name}
        stateColor={stateColor}
        severity={alert.alertSeverity?.name}
        severityColor={
          alert.alertSeverity?.color
            ? rgbToHex(alert.alertSeverity.color)
            : undefined
        }
        meta={describeResponseAge("Created", alert.createdAt)}
        headerActions={
          <>
            <DetailHeaderIconButton
              testID="alert-open-web-button"
              icon="open-outline"
              accessibilityLabel="Open alert in web browser"
              onPress={() => {
                void openRecordInWeb({
                  kind: "alert",
                  projectId,
                  recordId: alertId,
                });
              }}
            />
            <DetailHeaderIconButton
              testID="alert-share-button"
              icon="share-outline"
              accessibilityLabel="Share alert link"
              onPress={() => {
                void shareRecord({
                  kind: "alert",
                  projectId,
                  recordId: alertId,
                  title: alert.title,
                  number:
                    alert.alertNumberWithPrefix ||
                    (alert.alertNumber ? `#${alert.alertNumber}` : undefined),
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
        testID="alert-commander-actions"
        items={[
          ...(states && states.length > 1
            ? [
                {
                  testID: "alert-change-state-button",
                  label: isResolved ? "Reopen" : "State",
                  accessibilityLabel: isResolved
                    ? "Reopen alert"
                    : "Change alert state",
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
            testID: "alert-change-severity-button",
            label: "Severity",
            accessibilityLabel: "Change alert severity",
            icon: "flame-outline",
            iconColor: theme.colors.statusWarning,
            onPress: () => {
              setSeveritySheetVisible(true);
            },
          },
          {
            testID: "alert-manage-owners-button",
            label: "Owners",
            accessibilityLabel: "Manage alert owners",
            icon: "people-outline",
            iconColor: theme.colors.actionPrimary,
            onPress: () => {
              setOwnersSheetVisible(true);
            },
          },
          {
            testID: "alert-manage-labels-button",
            label: "Labels",
            accessibilityLabel: "Manage alert labels",
            icon: "pricetags-outline",
            iconColor: theme.colors.accentCyan,
            onPress: () => {
              setLabelsSheetVisible(true);
            },
          },
          {
            testID: "alert-page-oncall-button",
            label: "Page On-Call",
            accessibilityLabel: "Page on-call policy",
            icon: "megaphone-outline",
            iconColor: theme.colors.statusError,
            onPress: () => {
              setPageOnCallSheetVisible(true);
            },
          },
          ...(canDeclareIncident
            ? [
                {
                  testID: "alert-declare-incident-button",
                  label: "Declare Incident",
                  accessibilityLabel: "Declare incident from alert",
                  icon: "warning-outline" as CommanderActionItem["icon"],
                  iconColor: theme.colors.actionPrimary,
                  emphasized: true,
                  onPress: handleDeclareIncidentFromAlert,
                },
              ]
            : []),
        ]}
      />
      {descriptionText ? (
        <ResponseSection title="Description" iconName="document-text-outline">
          <MarkdownContent content={descriptionText} />
        </ResponseSection>
      ) : null}
      <ResponseSection title="Details" iconName="information-circle-outline">
        {alert.monitor ? (
          <ResponseMonitorsRow
            label="Monitor"
            monitors={[alert.monitor]}
            onPressMonitor={handleOpenMonitor}
          />
        ) : null}
        {parentEpisodeId ? (
          <Pressable
            testID="alert-parent-episode-row"
            accessibilityRole="button"
            accessibilityLabel={`Episode: ${parentEpisodeLabel}`}
            onPress={() => {
              navigation?.navigate?.("AlertEpisodeDetail", {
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
        <ResponseInfoRow
          label="Created"
          value={formatDateTime(alert.createdAt)}
        />
        {timelineMetrics.summaryText ? (
          <ResponseInfoRow
            label="Response"
            value={timelineMetrics.summaryText}
          />
        ) : null}
        <RecordOwnersAndLabels
          list="alerts"
          projectId={projectId}
          recordId={alertId}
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
      <View style={{ marginBottom: spacing.xl }}>
        <NotesSection
          notes={notes}
          pendingNotes={pendingInternalNotes}
          currentUserId={currentUserId}
          onEditNote={(note: NoteItem) => {
            setEditingNote({
              id: note._id,
              text: toPlainText(note.note),
            });
            setNoteModalVisible(true);
          }}
          onDeleteNote={handleDeleteNote}
          setNoteModalVisible={(visible: boolean) => {
            if (visible) {
              setEditingNote(null);
            }
            setNoteModalVisible(visible);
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
            : "Explain what caused this alert. Markdown is supported."
        }
        placeholder={
          editingMarkdownField === "remediationNotes"
            ? "Steps taken to resolve the alert..."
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
        kind="alert"
        projectId={projectId}
        recordId={alertId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: ["record-labels", "alerts", projectId, alertId],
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
          recordLabel="alert"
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
        kind="alert"
        projectId={projectId}
        recordId={alertId}
        currentSeverityId={alert.alertSeverity?._id}
        onUpdated={async () => {
          await Promise.allSettled([refetchAlert(), refetchFeed()]);
          await queryClient.invalidateQueries({ queryKey: ["alerts"] });
        }}
        onClose={() => {
          setSeveritySheetVisible(false);
        }}
      />
      <OwnersManagerSheet
        visible={ownersSheetVisible}
        kind="alert"
        projectId={projectId}
        recordId={alertId}
        onUpdated={async () => {
          await Promise.allSettled([
            queryClient.invalidateQueries({
              queryKey: ["record-owners", "alerts", projectId, alertId],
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
        kind="alert"
        projectId={projectId}
        recordId={alertId}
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
