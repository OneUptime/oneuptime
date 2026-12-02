import React, { useState, useCallback } from "react";
import {
  ScrollView,
  RefreshControl,
  Alert,
  View,
  type ViewStyle,
} from "react-native";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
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
import { useIncidentNotes } from "../hooks/useIncidentNotes";
import {
  useIncidentPublicNoteReach,
  useIncidentPublicNotes,
} from "../hooks/useIncidentPublicNotes";
import { changeIncidentState } from "../api/incidents";
import { createIncidentNote } from "../api/incidentNotes";
import { createIncidentPublicNote } from "../api/incidentCommander";
import {
  executeOrQueueMutation,
  type ExecuteOrQueueResult,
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
import GradientButton from "../components/GradientButton";
import StatePickerSheet from "../components/StatePickerSheet";
import {
  OwnersManagerSheet,
  PageOnCallSheet,
  SeverityPickerSheet,
} from "../components/CommanderActionSheets";
import {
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
import type { IncidentItem, IncidentState } from "../api/types";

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
  const { refetch: refetchTimeline } = useIncidentStateTimeline(
    projectId,
    incidentId,
  );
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

  const { successFeedback, errorFeedback } = useHaptics();
  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const hasQueuedChanges: boolean = offlineQueue.hasPendingForRecord(
    "incident",
    incidentId,
  );
  const [changingState, setChangingState] = useState(false);
  const [noteModalVisible, setNoteModalVisible] = useState(false);
  const [noteVisibility, setNoteVisibility] =
    useState<NoteVisibility>("internal");
  const [submittingNote, setSubmittingNote] = useState(false);
  const [stateSheetVisible, setStateSheetVisible] = useState(false);
  const [severitySheetVisible, setSeveritySheetVisible] = useState(false);
  const [ownersSheetVisible, setOwnersSheetVisible] = useState(false);
  const [pageOnCallSheetVisible, setPageOnCallSheetVisible] = useState(false);

  const { data: publicNoteReach, isLoading: loadingPublicNoteReach } =
    useIncidentPublicNoteReach(
      projectId,
      incidentId,
      noteModalVisible && noteVisibility === "public",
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
      passOn.refetch(),
      observer.refetch(),
    ]);
  });

  const handleStateChange: (
    stateId: string,
    stateName: string,
  ) => Promise<void> = useCallback(
    async (stateId: string, stateName: string) => {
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
        if (outcome.status === "completed") {
          await refetchNotes();
          showToast({ message: "Internal note added", tone: "success" });
        } else {
          await successFeedback();
          showToast({
            message: "Note queued — will sync when online",
            tone: "warning",
          });
        }
        setNoteModalVisible(false);
      } catch {
        Alert.alert("Error", "Failed to add note.");
      } finally {
        setSubmittingNote(false);
      }
    },
    [projectId, incidentId, refetchNotes, successFeedback],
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
  const descriptionText: string = toPlainText(incident.description);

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
          label: "Acknowledge",
          accessibilityLabel: "Acknowledge incident",
          icon: responseActionIcons.acknowledge,
          primary: true,
          onPress: () => {
            return handleStateChange(
              acknowledgeState._id,
              acknowledgeState.name,
            );
          },
        }
      : null,
    resolve: resolveState
      ? {
          label: "Resolve",
          accessibilityLabel: "Resolve incident",
          icon: responseActionIcons.resolve,
          onPress: () => {
            return handleStateChange(resolveState._id, resolveState.name);
          },
        }
      : null,
    escalate: passOn.action,
    acknowledgeAgain: passOn.acknowledgeAgainAction,
    seen: observer.action,
  };
  const actions: ResponseAction[] = getPagedResponseActions(pagedActionsInput);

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
            style={{ marginBottom: 0 }}
          />
        ) : null}
      </ResponseGuidance>
      <View
        testID="incident-commander-actions"
        style={{
          flexDirection: "row",
          flexWrap: "wrap",
          gap: spacing.sm,
          marginBottom: spacing.xl,
        }}
      >
        {states && states.length > 1 ? (
          <GradientButton
            testID="incident-change-state-button"
            label={isResolved ? "Reopen" : "Change State"}
            accessibilityLabel={
              isResolved ? "Reopen incident" : "Change incident state"
            }
            icon={isResolved ? "refresh-outline" : "swap-horizontal-outline"}
            variant="secondary"
            size="sm"
            disabled={changingState}
            onPress={() => {
              setStateSheetVisible(true);
            }}
          />
        ) : null}
        <GradientButton
          testID="incident-change-severity-button"
          label="Severity"
          accessibilityLabel="Change incident severity"
          icon="flame-outline"
          variant="secondary"
          size="sm"
          onPress={() => {
            setSeveritySheetVisible(true);
          }}
        />
        <GradientButton
          testID="incident-manage-owners-button"
          label="Owners"
          accessibilityLabel="Manage incident owners"
          icon="people-outline"
          variant="secondary"
          size="sm"
          onPress={() => {
            setOwnersSheetVisible(true);
          }}
        />
        <GradientButton
          testID="incident-page-oncall-button"
          label="Page On-Call"
          accessibilityLabel="Page on-call policy"
          icon="megaphone-outline"
          variant="secondary"
          size="sm"
          onPress={() => {
            setPageOnCallSheetVisible(true);
          }}
        />
        <GradientButton
          testID="incident-public-update-button"
          label="Status Update"
          accessibilityLabel="Post public status page update"
          icon="globe-outline"
          variant="secondary"
          size="sm"
          onPress={() => {
            openNoteModal("public");
          }}
        />
        <GradientButton
          testID="incident-open-web-button"
          label="Open in Web"
          accessibilityLabel="Open incident in web browser"
          icon="open-outline"
          variant="secondary"
          size="sm"
          onPress={() => {
            void openRecordInWeb({
              kind: "incident",
              projectId,
              recordId: incidentId,
            });
          }}
        />
        <GradientButton
          testID="incident-share-button"
          label="Share"
          accessibilityLabel="Share incident link"
          icon="share-outline"
          variant="secondary"
          size="sm"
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
      </View>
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
        {incident.monitors?.length > 0 ? (
          <ResponseMonitorsRow
            label="Monitors"
            monitors={incident.monitors}
            onPressMonitor={handleOpenMonitor}
          />
        ) : null}
        <RecordOwnersAndLabels
          list="incidents"
          projectId={projectId}
          recordId={incidentId}
        />
      </ResponseSection>
      <ResponseSection title="Root Cause" iconName="bulb-outline">
        <RootCauseCard rootCauseText={rootCauseText} />
      </ResponseSection>
      {feedError ? (
        <QueryErrorNotice
          message="Unable to load the latest activity."
          retryLabel="Retry activity"
          onRetry={refetchFeed}
          error={feedFailure}
        />
      ) : null}
      {feed && feed.length > 0 ? (
        <ResponseSection title="Activity Feed" iconName="pulse-outline">
          <FeedTimeline feed={feed} />
        </ResponseSection>
      ) : null}
      {publicNotes && publicNotes.length > 0 ? (
        <View style={{ marginBottom: spacing.xl }}>
          <NotesSection
            notes={publicNotes}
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
      <NotesSection
        notes={notes}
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
      <AddNoteModal
        visible={noteModalVisible}
        onClose={() => {
          return setNoteModalVisible(false);
        }}
        onSubmit={handleAddNote}
        isSubmitting={submittingNote}
        allowPublic
        initialVisibility={noteVisibility}
        publicNoteReach={publicNoteReach}
        isLoadingReach={loadingPublicNoteReach}
        onVisibilityChange={setNoteVisibility}
        onSubmitPublic={handleAddPublicNote}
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
