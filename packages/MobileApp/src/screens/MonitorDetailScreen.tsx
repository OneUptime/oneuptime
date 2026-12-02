import React, { useContext, useState } from "react";
import {
  ActivityIndicator,
  Alert,
  Pressable,
  View,
  ScrollView,
  RefreshControl,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import type { NativeStackScreenProps } from "@react-navigation/native-stack";
import { QueryClientContext, type QueryClient } from "@tanstack/react-query";
import { useTheme } from "../theme";
import { radius, spacing } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import { useRefresh } from "../hooks/useRefresh";
import { useNow } from "../hooks/useNow";
import { useHaptics } from "../hooks/useHaptics";
import { AppProduct } from "../api/serverProducts";
import { useProductsOffOnServer } from "../hooks/useProductsOffOnServer";
import { useToast } from "../components/Toast";
import QueryErrorNotice from "../components/QueryErrorNotice";
import RecordOwnersAndLabels from "../components/RecordOwnersAndLabels";
import {
  useMonitorDetail,
  useMonitorStatusTimeline,
  useMonitorFeed,
  useMonitorProbes,
} from "../hooks/useMonitorDetail";
import {
  useMonitorOpenIssues,
  useMonitorUptimeSummary,
} from "../hooks/useMonitorExtras";
import { getReadableIndicatorColor, rgbToHex, withAlpha } from "../utils/color";
import { formatDateTime, formatRelativeTime } from "../utils/date";
import { formatElapsed, toTimestamp } from "../utils/duration";
import { getFriendlyErrorMessage } from "../utils/error";
import {
  getMonitorRowStatus,
  type MonitorRowStatus,
} from "../utils/monitorHealth";
import { toPlainText } from "../utils/text";
import { openRecordInWeb, shareRecord } from "../utils/webRecordLink";
import {
  getMonitorStatusColor,
  getMonitorStatusGuidance,
  type MonitorStatusGuidance,
} from "../monitors/statusGuidance";
import type {
  MainTabParamList,
  MonitorsStackParamList,
} from "../navigation/types";
import {
  setMonitorActiveMonitoringDisabled,
  type MonitorOpenIssueItem,
  type MonitorStatusTimelineItem,
} from "../api/monitors";
import AppText from "../components/AppText";
import Banner from "../components/Banner";
import Card from "../components/Card";
import CurrentlyActiveBadge from "../components/CurrentlyActiveBadge";
import FeedTimeline from "../components/FeedTimeline";
import GradientButton from "../components/GradientButton";
import LiveElapsed from "../components/LiveElapsed";
import MonitorUptimeCard from "../components/MonitorUptimeCard";
import SectionHeader from "../components/SectionHeader";
import SkeletonCard from "../components/SkeletonCard";
import {
  DetailHeaderIconButton,
  ResponseDetailHeader,
  ResponseInfoRow,
  ResponseSection,
} from "../components/ResponseDetailLayout";
import MarkdownContent from "../components/MarkdownContent";
import MonitorSummaryView from "../components/MonitorSummaryView";
import EmptyState from "../components/EmptyState";

type Props = NativeStackScreenProps<MonitorsStackParamList, "MonitorDetail">;

/*
 * A type's readable name, by its name as the server stores it: most are
 * readable already ("SSL Certificate", "Incoming Request").
 */
function getMonitorTypeLabel(monitorType?: string): string {
  if (!monitorType) {
    return "Monitor";
  }
  const labels: Record<string, string> = {
    Database: "Database Health",
    "Custom JavaScript Code": "Custom JavaScript",
  };
  return labels[monitorType] ?? monitorType;
}

/*
 * When a change began, in epoch milliseconds: its start, or - for a row
 * written before starts were recorded - when it was created.
 */
function getEntryStart(entry: MonitorStatusTimelineItem): number | null {
  return toTimestamp(entry.startsAt ?? entry.createdAt);
}

/*
 * When a change ended, or null for the status in effect now. Only the newest
 * change can still be in effect: an older one the server never closed was
 * superseded all the same, and lasted until the change after it began.
 */
function getEntryEnd(
  entries: MonitorStatusTimelineItem[],
  index: number,
): number | null {
  const entry: MonitorStatusTimelineItem | undefined = entries[index];
  const endsAt: number | null = toTimestamp(entry?.endsAt);

  if (endsAt !== null || index === 0) {
    return endsAt;
  }

  const newer: MonitorStatusTimelineItem | undefined = entries[index - 1];

  return newer ? getEntryStart(newer) : null;
}

/*
 * Status changes as a vertical timeline on one card: a dot in the status
 * colour, a rail joining it to the next change, then the status, when it
 * began, how long it lasted and why. The rail is drawn inside each row, so
 * there are no hairline separators for it to cross.
 *
 * The status in effect now - the newest change, with no end - is marked
 * Currently Active, and its duration counts up every second.
 */
function StatusHistory({
  entries,
}: {
  entries: MonitorStatusTimelineItem[];
}): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <Card testID="monitor-status-history">
      {entries.map((entry: MonitorStatusTimelineItem, index: number) => {
        const entryColor: string = entry.monitorStatus?.color
          ? rgbToHex(entry.monitorStatus.color)
          : theme.colors.textTertiary;
        const isLast: boolean = index === entries.length - 1;
        const startedAt: number | null = getEntryStart(entry);
        const endedAt: number | null = getEntryEnd(entries, index);
        const isCurrent: boolean =
          index === 0 && toTimestamp(entry.endsAt) === null;
        return (
          <View
            key={entry._id}
            testID="monitor-status-history-entry"
            style={{ flexDirection: "row", gap: spacing.md }}
          >
            <View style={{ alignItems: "center", width: 16 }}>
              <View
                testID="monitor-status-history-halo"
                style={{
                  width: 16,
                  height: 16,
                  borderRadius: 8,
                  marginTop: 3,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: withAlpha(
                    entryColor,
                    theme.dark ? 0.3 : 0.2,
                  ),
                }}
              >
                <View
                  testID="monitor-status-history-dot"
                  style={{
                    width: 8,
                    height: 8,
                    borderRadius: 4,
                    backgroundColor: entryColor,
                  }}
                />
              </View>
              {!isLast ? (
                <View
                  testID="monitor-status-history-rail"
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
                gap: spacing.xxs,
                paddingBottom: isLast ? 0 : spacing.lg,
              }}
            >
              <View
                testID="monitor-status-history-title"
                style={{
                  flexDirection: "row",
                  flexWrap: "wrap",
                  alignItems: "center",
                  gap: spacing.sm,
                }}
              >
                <AppText variant="headline">
                  {entry.monitorStatus?.name ?? "Unknown"}
                </AppText>
                {isCurrent ? <CurrentlyActiveBadge /> : null}
              </View>
              <AppText
                variant="footnote"
                tone="secondary"
                testID="monitor-status-history-timing"
              >
                {formatRelativeTime(entry.startsAt ?? entry.createdAt)}
                {isCurrent && startedAt !== null ? (
                  <>
                    {" · for "}
                    <LiveElapsed
                      since={startedAt}
                      testID="monitor-status-history-live-duration"
                    />
                  </>
                ) : null}
                {!isCurrent && startedAt !== null && endedAt !== null
                  ? ` · for ${formatElapsed(endedAt - startedAt)}`
                  : null}
              </AppText>
              {entry.rootCause ? (
                <View style={{ marginTop: spacing.xs }}>
                  <MarkdownContent
                    content={entry.rootCause}
                    variant="secondary"
                  />
                </View>
              ) : null}
            </View>
          </View>
        );
      })}
    </Card>
  );
}

export default function MonitorDetailScreen({
  route,
  navigation,
}: Props): React.JSX.Element {
  const { monitorId, projectId } = route.params;
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  // Optional: MonitorDetailScreen tests render without a QueryClientProvider.
  const queryClient: QueryClient | undefined = useContext(QueryClientContext);
  const { successFeedback, errorFeedback } = useHaptics();
  const { showToast } = useToast();
  const productsOff: ReturnType<typeof useProductsOffOnServer> =
    useProductsOffOnServer();
  const [togglingMonitoring, setTogglingMonitoring] = useState(false);
  // When a first result turns overdue, the screen says so without a reload.
  const now: number = useNow();

  const {
    data: monitor,
    isLoading,
    isError,
    refetch: refetchMonitor,
  } = useMonitorDetail(projectId, monitorId);
  const {
    data: statusTimeline,
    isError: timelineError,
    refetch: refetchTimeline,
  } = useMonitorStatusTimeline(projectId, monitorId);
  const {
    data: probeItems,
    isLoading: probesLoading,
    isError: probesError,
    refetch: refetchProbes,
  } = useMonitorProbes(projectId, monitorId);
  const {
    data: feed,
    isError: feedError,
    refetch: refetchFeed,
  } = useMonitorFeed(projectId, monitorId);
  const { data: uptimeSummary, refetch: refetchUptime } =
    useMonitorUptimeSummary(projectId, monitorId);
  const { data: openIssues, refetch: refetchOpenIssues } = useMonitorOpenIssues(
    projectId,
    monitorId,
  );

  const { refreshing, onRefresh } = useRefresh(async () => {
    const tasks: Array<Promise<unknown>> = [
      refetchMonitor(),
      refetchTimeline(),
      refetchProbes(),
      refetchFeed(),
    ];
    if (queryClient) {
      tasks.push(
        refetchUptime(),
        refetchOpenIssues(),
        queryClient.invalidateQueries({
          queryKey: ["record-owners", "monitors", projectId, monitorId],
        }),
        queryClient.invalidateQueries({
          queryKey: ["record-labels", "monitors", projectId, monitorId],
        }),
      );
    }
    await Promise.allSettled(tasks);
  });

  if (isLoading) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          // SkeletonCard carries spacing.xl padding; gutters align it on tablets.
          ...gutters,
          paddingBottom: bottomPadding,
          flexGrow: 1,
        }}
      >
        <SkeletonCard variant="detail" />
      </ScrollView>
    );
  }

  if (!monitor) {
    return (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
          flexGrow: 1,
        }}
      >
        <EmptyState
          title={isError ? "Something went wrong" : "Monitor not found."}
          subtitle={
            isError
              ? "We could not load this monitor. Check your connection and try again."
              : "This monitor no longer exists, or it is not part of this project."
          }
          icon={isError ? "error" : "monitors"}
          actionLabel={isError ? "Retry" : undefined}
          onAction={
            isError
              ? () => {
                  return refetchMonitor();
                }
              : undefined
          }
        />
      </ScrollView>
    );
  }

  /*
   * What the web says of the monitor (utils/monitorHealth): its status, or
   * why no check stands behind it - Disabled, No Probe Enabled, Probes
   * Disconnected, or for a monitor nothing has checked yet Paused, No
   * results yet or Waiting for data - with a banner that says what next.
   */
  const rowStatus: MonitorRowStatus = getMonitorRowStatus(
    monitor,
    new Date(now),
  );
  const statusColor: string = getMonitorStatusColor(
    theme.colors,
    rowStatus,
    monitor.currentMonitorStatus?.color,
  );
  const guidance: MonitorStatusGuidance | null = getMonitorStatusGuidance({
    monitor,
    rowStatus,
  });
  const descriptionText: string = toPlainText(monitor.description);
  const isMonitoringPaused: boolean = Boolean(monitor.disableActiveMonitoring);
  const isArchivedMonitor: boolean = Boolean(monitor.isArchived);
  const isManualMonitor: boolean = monitor.monitorType === "Manual";
  const showPauseControl: boolean = !isManualMonitor && !isArchivedMonitor;
  const showDeclareIncident: boolean =
    !isArchivedMonitor && !productsOff.isOff(AppProduct.Incidents);

  const activeTimelineEntry: MonitorStatusTimelineItem | undefined =
    statusTimeline?.[0];
  const activeStartMs: number | null =
    activeTimelineEntry && toTimestamp(activeTimelineEntry.endsAt) === null
      ? getEntryStart(activeTimelineEntry)
      : null;
  const statusDurationMeta: string | undefined =
    !isMonitoringPaused && !isArchivedMonitor && activeStartMs !== null
      ? `In this status for ${formatElapsed(Math.max(0, now - activeStartMs))}`
      : undefined;

  const applyMonitoringToggle: (
    nextDisabled: boolean,
  ) => Promise<void> = async (nextDisabled: boolean): Promise<void> => {
    if (togglingMonitoring) {
      return;
    }
    const queryKey: string[] = ["monitor", projectId, monitorId];
    const previousData: unknown = queryClient?.getQueryData(queryKey);
    if (queryClient) {
      queryClient.setQueryData(queryKey, {
        ...monitor,
        disableActiveMonitoring: nextDisabled,
      });
    }
    setTogglingMonitoring(true);
    try {
      await setMonitorActiveMonitoringDisabled(
        projectId,
        monitorId,
        nextDisabled,
      );
      await successFeedback();
      await Promise.allSettled([refetchMonitor(), refetchFeed()]);
      await queryClient?.invalidateQueries({ queryKey: ["monitors"] });
      showToast({
        message: nextDisabled ? "Monitoring paused" : "Monitoring resumed",
        tone: "success",
      });
    } catch (err: unknown) {
      if (queryClient && previousData !== undefined) {
        queryClient.setQueryData(queryKey, previousData);
      }
      await errorFeedback();
      Alert.alert(
        nextDisabled
          ? "Could not pause monitoring"
          : "Could not resume monitoring",
        getFriendlyErrorMessage(err),
      );
    } finally {
      setTogglingMonitoring(false);
    }
  };

  const handleToggleMonitoringPress: () => void = (): void => {
    if (isMonitoringPaused) {
      void applyMonitoringToggle(false);
      return;
    }

    Alert.alert(
      "Pause monitoring?",
      "Active checks will stop for this monitor until you resume them.",
      [
        { text: "Cancel", style: "cancel" },
        {
          text: "Pause Monitoring",
          onPress: (): void => {
            void applyMonitoringToggle(true);
          },
        },
      ],
    );
  };

  const handleDeclareIncident: () => void = (): void => {
    const parent: BottomTabNavigationProp<MainTabParamList> | undefined =
      navigation?.getParent?.<BottomTabNavigationProp<MainTabParamList>>();
    if (!parent) {
      return;
    }
    parent.navigate("Inbox", {
      screen: "CreateIncident",
      initial: false,
      params: {
        projectId,
        prefillTitle: `${monitor.name} issue`,
        prefillMonitorIds: [monitorId],
      },
    });
  };

  const handleOpenIssue: (issue: MonitorOpenIssueItem) => void = (
    issue: MonitorOpenIssueItem,
  ): void => {
    const parent: BottomTabNavigationProp<MainTabParamList> | undefined =
      navigation?.getParent?.<BottomTabNavigationProp<MainTabParamList>>();
    if (!parent) {
      return;
    }
    if (issue.kind === "incident") {
      parent.navigate("Inbox", {
        screen: "IncidentDetail",
        initial: false,
        params: {
          incidentId: issue._id,
          projectId,
        },
      });
    } else {
      parent.navigate("Inbox", {
        screen: "AlertDetail",
        initial: false,
        params: {
          alertId: issue._id,
          projectId,
        },
      });
    }
  };

  const hasUptimeContent: boolean = Boolean(
    uptimeSummary &&
      ((uptimeSummary.buckets?.length ?? 0) > 0 ||
        (uptimeSummary.windows?.length ?? 0) > 0),
  );
  const activeIssuesList: MonitorOpenIssueItem[] = openIssues ?? [];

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
        title={monitor.name}
        kind={getMonitorTypeLabel(monitor.monitorType)}
        state={rowStatus.text}
        stateColor={statusColor}
        meta={statusDurationMeta}
        headerActions={
          <>
            <DetailHeaderIconButton
              testID="monitor-open-web-button"
              icon="open-outline"
              accessibilityLabel="Open monitor in web browser"
              onPress={() => {
                void openRecordInWeb({
                  kind: "monitor",
                  projectId,
                  recordId: monitorId,
                });
              }}
            />
            <DetailHeaderIconButton
              testID="monitor-share-button"
              icon="share-outline"
              accessibilityLabel="Share monitor link"
              onPress={() => {
                void shareRecord({
                  kind: "monitor",
                  projectId,
                  recordId: monitorId,
                  title: monitor.name,
                });
              }}
            />
          </>
        }
      />
      {showPauseControl || showDeclareIncident ? (
        <View
          testID="monitor-monitoring-controls"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            gap: spacing.sm,
            marginBottom: spacing.lg,
          }}
        >
          {showPauseControl ? (
            <GradientButton
              testID="monitor-toggle-active-monitoring"
              label={
                isMonitoringPaused ? "Resume Monitoring" : "Pause Monitoring"
              }
              accessibilityLabel={
                isMonitoringPaused
                  ? "Resume active monitoring"
                  : "Pause active monitoring"
              }
              icon={
                isMonitoringPaused
                  ? "play-circle-outline"
                  : "pause-circle-outline"
              }
              variant={isMonitoringPaused ? "tonal" : "secondary"}
              size="sm"
              loading={togglingMonitoring}
              disabled={togglingMonitoring}
              onPress={handleToggleMonitoringPress}
            />
          ) : null}
          {showDeclareIncident ? (
            <GradientButton
              testID="monitor-declare-incident-button"
              label="Declare Incident"
              accessibilityLabel={`Declare incident for ${monitor.name}`}
              icon="warning-outline"
              variant="tonal"
              size="sm"
              onPress={handleDeclareIncident}
            />
          ) : null}
        </View>
      ) : null}
      {guidance ? (
        <Banner
          testID={guidance.testID}
          tone={guidance.tone}
          icon={guidance.icon}
          title={guidance.title}
          message={guidance.message}
          style={{ marginBottom: spacing.xxl }}
        />
      ) : null}
      {activeIssuesList.length > 0 ? (
        <ResponseSection
          title="Open Issues"
          iconName="alert-circle-outline"
          count={activeIssuesList.length}
          testID="monitor-open-issues-section"
        >
          {activeIssuesList.map(
            (issue: MonitorOpenIssueItem): React.JSX.Element => {
              const rawColor: string = issue.stateColor
                ? rgbToHex(issue.stateColor)
                : theme.colors.statusWarning;
              const dotColor: string = getReadableIndicatorColor(
                rawColor,
                theme.colors.backgroundElevated,
                theme.dark,
              );
              const kindLabel: string =
                issue.kind === "incident" ? "Incident" : "Alert";
              const subtitleParts: string[] = [kindLabel];
              if (issue.number) {
                subtitleParts.push(issue.number);
              }
              if (issue.stateName) {
                subtitleParts.push(issue.stateName);
              }

              return (
                <Pressable
                  key={`${issue.kind}-${issue._id}`}
                  testID={`monitor-open-issue-${issue._id}`}
                  accessibilityRole="button"
                  accessibilityLabel={`${kindLabel}: ${issue.title}`}
                  onPress={() => {
                    handleOpenIssue(issue);
                  }}
                  style={({ pressed }: { pressed: boolean }): ViewStyle => {
                    return {
                      flexDirection: "row",
                      alignItems: "center",
                      gap: spacing.md,
                      minHeight: 52,
                      paddingVertical: spacing.sm + 2,
                      opacity: pressed ? 0.65 : 1,
                    };
                  }}
                >
                  <View
                    style={{
                      width: 10,
                      height: 10,
                      borderRadius: 5,
                      backgroundColor: dotColor,
                      borderWidth: 1,
                      borderColor: withAlpha(
                        theme.colors.textPrimary,
                        theme.dark ? 0.16 : 0.1,
                      ),
                    }}
                  />
                  <View style={{ flex: 1, gap: 2 }}>
                    <AppText variant="subhead" weight="600" numberOfLines={2}>
                      {issue.title}
                    </AppText>
                    <View
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        gap: spacing.xs,
                      }}
                    >
                      <View
                        style={{
                          paddingHorizontal: spacing.xs + 2,
                          paddingVertical: 1,
                          borderRadius: radius.pill,
                          backgroundColor:
                            issue.kind === "incident"
                              ? theme.colors.statusErrorBg
                              : theme.colors.statusWarningBg,
                        }}
                      >
                        <AppText
                          variant="caption"
                          weight="700"
                          color={
                            issue.kind === "incident"
                              ? theme.colors.statusError
                              : theme.colors.statusWarning
                          }
                        >
                          {kindLabel}
                        </AppText>
                      </View>
                      <AppText variant="caption" tone="secondary">
                        {subtitleParts.slice(1).join(" · ")}
                      </AppText>
                    </View>
                  </View>
                  <Ionicons
                    name="chevron-forward"
                    size={16}
                    color={theme.colors.textTertiary}
                  />
                </Pressable>
              );
            },
          )}
        </ResponseSection>
      ) : null}
      {hasUptimeContent && uptimeSummary ? (
        <View
          testID="monitor-uptime-section"
          style={{ marginBottom: spacing.xxl }}
        >
          <SectionHeader title="Uptime" iconName="bar-chart-outline" />
          <MonitorUptimeCard summary={uptimeSummary} />
        </View>
      ) : null}
      {/*
       * The summary is its own card, so it sits under a plain header rather
       * than inside a ResponseSection card - a card within a card.
       */}
      <View
        testID="monitor-summary-section"
        style={{ marginBottom: spacing.xxl }}
      >
        <SectionHeader title="Monitor Summary" iconName="pulse-outline" />
        {probesError ? (
          <QueryErrorNotice
            message="Unable to load the latest monitor measurements."
            retryLabel="Retry monitor summary"
            onRetry={refetchProbes}
          />
        ) : null}
        {probesLoading ? (
          <Card
            testID="monitor-summary-loading"
            style={probeItems ? { marginBottom: spacing.md } : undefined}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.md,
              }}
            >
              <ActivityIndicator
                size="small"
                color={theme.colors.actionPrimary}
              />
              <AppText
                variant="subhead"
                tone="secondary"
                accessibilityLiveRegion="polite"
                style={{ flex: 1 }}
              >
                Loading monitor measurements…
              </AppText>
            </View>
          </Card>
        ) : null}
        {probeItems || (!probesError && !probesLoading) ? (
          <MonitorSummaryView
            monitorType={monitor.monitorType}
            probeItems={probeItems ?? []}
          />
        ) : null}
      </View>
      {descriptionText ? (
        <ResponseSection title="Description" iconName="document-text-outline">
          <MarkdownContent content={descriptionText} />
        </ResponseSection>
      ) : null}
      <ResponseSection title="Details" iconName="information-circle-outline">
        <ResponseInfoRow
          label="Type"
          value={getMonitorTypeLabel(monitor.monitorType)}
        />
        <ResponseInfoRow label="Status" value={rowStatus.text} />
        <ResponseInfoRow
          label="Created"
          value={formatDateTime(monitor.createdAt)}
        />
        <RecordOwnersAndLabels
          list="monitors"
          projectId={projectId}
          recordId={monitorId}
        />
      </ResponseSection>
      {timelineError ? (
        <QueryErrorNotice
          message="Unable to load the latest status history."
          retryLabel="Retry status history"
          onRetry={refetchTimeline}
        />
      ) : null}
      {statusTimeline && statusTimeline.length > 0 ? (
        <View style={{ marginBottom: spacing.xxl }}>
          <SectionHeader title="Status History" iconName="time-outline" />
          <StatusHistory entries={statusTimeline} />
        </View>
      ) : null}
      {feedError ? (
        <QueryErrorNotice
          message="Unable to load the latest activity."
          retryLabel="Retry activity"
          onRetry={refetchFeed}
        />
      ) : null}
      {feed && feed.length > 0 ? (
        <ResponseSection
          title="Activity Feed"
          iconName="list-outline"
          count={feed.length}
        >
          <FeedTimeline feed={feed} maxInitialItems={5} />
        </ResponseSection>
      ) : null}
    </ScrollView>
  );
}
