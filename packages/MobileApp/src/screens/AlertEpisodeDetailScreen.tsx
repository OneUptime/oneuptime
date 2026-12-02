import React, { useState, useCallback } from "react";
import {
  ScrollView,
  RefreshControl,
  Alert,
  type ViewStyle,
} from "react-native";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import QueryErrorNotice from "../components/QueryErrorNotice";
import RecordOwnersAndLabels from "../components/RecordOwnersAndLabels";
import {
  useAlertEpisodeDetail,
  useAlertEpisodeStates,
  useAlertEpisodeStateTimeline,
  useAlertEpisodeNotes,
  useAlertEpisodeFeed,
} from "../hooks/useAlertEpisodeDetail";
import {
  changeAlertEpisodeState,
  createAlertEpisodeNote,
} from "../api/alertEpisodes";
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
import { toPlainText } from "../utils/text";
import { getResolvedState, isResolvedStateId } from "../utils/resolvedState";
import {
  getAcknowledgedState,
  isAcknowledgedById,
} from "../utils/acknowledgedState";
import type { AlertsStackParamList } from "../navigation/types";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import type { AlertState } from "../api/types";
import AddNoteModal from "../components/AddNoteModal";
import EmptyState from "../components/EmptyState";
import FeedTimeline from "../components/FeedTimeline";
import {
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
  type ResponseAction,
  type ResponseStage,
} from "../components/ResponseDetailLayout";
import NotesSection from "../components/NotesSection";
import MarkdownContent from "../components/MarkdownContent";
import RootCauseCard from "../components/RootCauseCard";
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

type Props = NativeStackScreenProps<AlertsStackParamList, "AlertEpisodeDetail">;

export default function AlertEpisodeDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { episodeId, projectId } = route.params;
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const queryClient: QueryClient = useQueryClient();

  const {
    data: episode,
    isLoading,
    isError,
    refetch: refetchEpisode,
  } = useAlertEpisodeDetail(projectId, episodeId);
  const {
    data: states,
    isError: statesError,
    error: statesFailure,
    refetch: refetchStates,
  } = useAlertEpisodeStates(projectId);
  const { refetch: refetchTimeline } = useAlertEpisodeStateTimeline(
    projectId,
    episodeId,
  );
  const {
    data: feed,
    isError: feedError,
    error: feedFailure,
    refetch: refetchFeed,
  } = useAlertEpisodeFeed(projectId, episodeId);
  const {
    data: notes,
    isLoading: notesLoading,
    isError: notesError,
    refetch: refetchNotes,
  } = useAlertEpisodeNotes(projectId, episodeId);

  const { successFeedback, errorFeedback } = useHaptics();
  const [changingState, setChangingState] = useState(false);
  const [noteModalVisible, setNoteModalVisible] = useState(false);
  const [submittingNote, setSubmittingNote] = useState(false);

  // "Escalate", for the person an on-call policy is paging about it.
  const passOn: PassOnControls = usePassOnAction({
    projectId,
    recordType: "alert-episode",
    recordId: episodeId,
    recordLabel: "alert episode",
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
    recordType: "alert-episode",
    recordId: episodeId,
    recordLabel: "alert episode",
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
      passOn.refetch(),
      observer.refetch(),
    ]);
  });

  const offlineQueue: UseOfflineMutationQueueResult = useOfflineMutationQueue();
  const hasQueuedChanges: boolean = offlineQueue.hasPendingForRecord(
    "alert-episode",
    episodeId,
  );

  const handleStateChange: (
    stateId: string,
    stateName: string,
  ) => Promise<void> = useCallback(
    async (stateId: string, stateName: string) => {
      if (!episode) {
        return;
      }
      const queryKey: string[] = ["alert-episode", projectId, episodeId];
      const previousData: unknown = queryClient.getQueryData(queryKey);
      const newState: AlertState | undefined = states?.find((s: AlertState) => {
        return s._id === stateId;
      });
      if (newState) {
        queryClient.setQueryData(queryKey, {
          ...episode,
          currentAlertState: {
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
            type: "alert-episode-state-change",
            projectId,
            episodeId,
            alertStateId: stateId,
            stateName,
          },
          () => {
            return changeAlertEpisodeState(projectId, episodeId, stateId);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.all([
            refetchEpisode(),
            refetchTimeline(),
            refetchFeed(),
          ]);
          await queryClient.invalidateQueries({
            queryKey: ["alert-episodes"],
          });
          await queryClient.invalidateQueries({ queryKey: ["alerts"] });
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
      episodeId,
      episode,
      states,
      refetchEpisode,
      refetchTimeline,
      refetchFeed,
      queryClient,
      successFeedback,
      errorFeedback,
    ],
  );

  // Where Acknowledge and Resolve move it: the project's own two states.
  const acknowledgeState: AlertState | undefined = getAcknowledgedState(states);
  const resolveState: AlertState | undefined = getResolvedState(states);

  const currentStateId: string | undefined = episode?.currentAlertState?._id;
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
      recordType: "alert-episode",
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
            type: "alert-episode-note",
            projectId,
            episodeId,
            note: noteText,
          },
          () => {
            return createAlertEpisodeNote(projectId, episodeId, noteText);
          },
        );
        await successFeedback();
        if (outcome.status === "completed") {
          await Promise.allSettled([refetchNotes(), refetchFeed()]);
        }
        setNoteModalVisible(false);
      } catch {
        await errorFeedback();
        Alert.alert("Error", "Failed to add note.");
      } finally {
        setSubmittingNote(false);
      }
    },
    [
      projectId,
      episodeId,
      refetchNotes,
      refetchFeed,
      successFeedback,
      errorFeedback,
    ],
  );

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

  /*
   * "We asked, and this episode does not exist" and "we could not ask" are
   * different facts, and they used to arrive at the same sentence. A responder
   * who has just been paged and taps through over a flaky connection was told
   * the episode was not found - so the page looked spurious, or already
   * cleaned up by somebody else, and there was nothing on screen to press to
   * find out otherwise. The only recovery was to back out and hope the list
   * still held the row.
   *
   * A failure gets its own screen and a retry, because the honest answer is
   * "ask again". A deleted episode falls through to the sentence below, which
   * is the one case where "not found" is the truth and a retry button would be
   * a lie. Nothing here has to guess which is which: `fetchAlertEpisodeById`
   * resolves `null` for an episode that is not there, so that miss arrives as
   * settled data and `isError` is left meaning only "the request failed".
   *
   * The `!episode` guard keeps this specific to a failure that left us with
   * nothing: react-query holds the last good payload through a failed refetch,
   * and stale episode data on screen beats an error page for somebody who is
   * mid-response.
   */
  if (isError && !episode) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={placeholderContainerStyle}
      >
        <EmptyState
          title="Something went wrong"
          subtitle="This alert episode could not be loaded, which is not the same as it no longer existing. Try again."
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
          subtitle="This alert episode no longer exists, or it is not part of this project."
          icon="episodes"
        />
      </ScrollView>
    );
  }

  const stateColor: string = episode.currentAlertState?.color
    ? rgbToHex(episode.currentAlertState.color)
    : theme.colors.textTertiary;

  const rootCauseTextRaw: string = toPlainText(episode.rootCause);
  const rootCauseText: string | undefined =
    rootCauseTextRaw.trim() || undefined;
  const descriptionText: string = toPlainText(episode.description);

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
          accessibilityLabel: "Acknowledge alert episode",
          icon: responseActionIcons.acknowledge,
          busyAccessibilityLabel:
            "Acknowledge alert episode, state change in progress",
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
          accessibilityLabel: "Resolve alert episode",
          icon: responseActionIcons.resolve,
          busyAccessibilityLabel:
            "Resolve alert episode, state change in progress",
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
      ? "This alert episode is resolved. Review the context and team notes below."
      : stage === "pagedAgain"
        ? "This alert episode is still not resolved. Acknowledge again if you're still on it, or escalate it."
        : stage === "pagedToHelp"
          ? "A responder has acknowledged this alert episode, and you're being paged to help. Acknowledge again to answer your page, or escalate it."
          : stage === "observer"
            ? getObserverPageGuidance("alert-episode")
            : stage === "acknowledged"
              ? "A responder has acknowledged this alert episode. Resolve it once recovery is confirmed."
              : "Actions on this episode apply to its grouped alerts. Acknowledge to take responsibility, or resolve when recovery is confirmed.";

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
        kind="Alert episode"
        number={episode.episodeNumberWithPrefix || `#${episode.episodeNumber}`}
        state={episode.currentAlertState?.name}
        stateColor={stateColor}
        severity={episode.alertSeverity?.name}
        severityColor={
          episode.alertSeverity?.color
            ? rgbToHex(episode.alertSeverity.color)
            : undefined
        }
        meta={describeResponseAge("Created", episode.createdAt)}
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
      {descriptionText ? (
        <ResponseSection title="Description" iconName="document-text-outline">
          <MarkdownContent content={descriptionText} />
        </ResponseSection>
      ) : null}
      <ResponseSection title="Details" iconName="information-circle-outline">
        <ResponseInfoRow
          label="Created"
          value={formatDateTime(episode.createdAt)}
        />
        <ResponseInfoRow label="Alerts" value={episode.alertCount ?? 0} />
        <RecordOwnersAndLabels
          list="alertEpisodes"
          projectId={projectId}
          recordId={episodeId}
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
      <NotesSection
        notes={notes}
        setNoteModalVisible={setNoteModalVisible}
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
      />
    </ScrollView>
  );
}
