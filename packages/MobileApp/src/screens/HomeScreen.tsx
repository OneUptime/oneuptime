import React, { useState, useEffect, useCallback, useMemo } from "react";
import {
  View,
  ScrollView,
  RefreshControl,
  Pressable,
  StyleSheet,
  useWindowDimensions,
  type ViewStyle,
} from "react-native";
import { LinearGradient } from "expo-linear-gradient";
import { Ionicons } from "@expo/vector-icons";
import { useFocusEffect, useNavigation } from "@react-navigation/native";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { elevation, radius, spacing } from "../theme/tokens";
import { useScreenPadding } from "../hooks/useScreenPadding";
import {
  useContentGutters,
  usePane,
  type PaneLayout,
} from "../layout/WindowLayoutProvider";
import {
  READABLE_CONTENT_WIDTH,
  TWO_COLUMN_READABLE_WIDTH,
  hasRoomForTwoColumns,
  type ContentGutters,
} from "../layout/windowLayout";
import type { FoldSplit } from "../layout/foldSplit";
import {
  FoldPaneScrollView,
  FoldSplitView,
  useFoldSplit,
} from "../layout/FoldSplitView";
import { useAllProjectCounts } from "../hooks/useAllProjectCounts";
import { useSecurityCaseCounts } from "../hooks/useSecurityCases";
import {
  useScheduledMaintenanceSummary,
  type UseScheduledMaintenanceSummaryResult,
} from "../hooks/useScheduledMaintenance";
import {
  useHomeUrgentItems,
  type HomeUrgentItem,
} from "../hooks/useHomeUrgentItems";
import {
  useProductsOffOnServer,
  type ProductsOffOnServer,
} from "../hooks/useProductsOffOnServer";
import { AppProduct } from "../api/serverProducts";
import { useActiveProject } from "../hooks/useProject";
import { useHaptics } from "../hooks/useHaptics";
import { useOnCallDuty } from "../hooks/useOnCallDuty";
import { useNow } from "../hooks/useNow";
import type { MainTabParamList } from "../navigation/types";
import type { ProjectItem } from "../api/types";
import AppText from "../components/AppText";
import Banner from "../components/Banner";
import Card from "../components/Card";
import EmptyState from "../components/EmptyState";
import IconBadge from "../components/IconBadge";
import { ListGroup, ListItem } from "../components/ListGroup";
import QueryErrorNotice from "../components/QueryErrorNotice";
import ScreenIntro from "../components/ScreenIntro";
import SectionHeader from "../components/SectionHeader";
import SkeletonCard from "../components/SkeletonCard";
import StatusPill, { type StatusTone } from "../components/StatusPill";
import { formatDuration, millisecondsUntil } from "../utils/duration";
import { formatRelativeTime } from "../utils/date";
import { getReadableIndicatorColor, withAlpha } from "../utils/color";
import { getGlobalSsoToken, getSsoTokens } from "../storage/ssoTokens";
import { isProjectSsoDenied } from "../sso/ssoDenials";

type HomeNavProp = BottomTabNavigationProp<MainTabParamList, "Home">;

/*
 * Every count on Home is either a number the server reported or "--". The
 * placeholder is not decoration: a count that is still loading, or whose
 * request failed, arrives from useAllProjectCounts as a fallback 0, and on
 * this screen a 0 reads as "nothing needs you".
 */
function formatCount(count: number | undefined, known: boolean): string {
  return known ? String(count ?? 0) : "--";
}

function countAccessibilityLabel(
  label: string,
  count: number | undefined,
  known: boolean,
  subtitle?: string,
): string {
  if (!known) {
    return `${label}, not available yet. Tap to view.`;
  }
  const detail: string = subtitle ? ` ${subtitle}.` : "";
  return `${count ?? 0} ${label}.${detail} Tap to view.`;
}

interface AttentionTileProps {
  label: string;
  count: number | undefined;
  known: boolean;
  /** Still waiting for the counts, as opposed to having failed to get them. */
  checking: boolean;
  accentColor: string;
  iconName: keyof typeof Ionicons.glyphMap;
  stacked: boolean;
  accessibilityHint: string;
  testID: string;
  onPress: () => void;
}

/** One of the two large "Needs attention" tiles: a count first, then what it counts. */
function AttentionTile({
  label,
  count,
  known,
  checking,
  accentColor,
  iconName,
  stacked,
  accessibilityHint,
  testID,
  onPress,
}: AttentionTileProps): React.JSX.Element {
  const { theme } = useTheme();
  const { lightImpact } = useHaptics();
  const active: boolean = known && (count ?? 0) > 0;

  /*
   * The word carries the verdict and the dot only repeats it. "All clear" is
   * only ever said about a count the server actually reported.
   */
  const statusLine: string = !known
    ? checking
      ? "Checking…"
      : "Unavailable"
    : active
      ? "Needs response"
      : "All clear";
  const statusDotColor: string = !known
    ? theme.colors.textTertiary
    : active
      ? accentColor
      : theme.colors.statusSuccess;

  return (
    <Card
      testID={testID}
      onPress={() => {
        lightImpact();
        onPress();
      }}
      accessibilityLabel={countAccessibilityLabel(label, count, known)}
      accessibilityHint={accessibilityHint}
      style={[
        {
          flex: stacked ? undefined : 1,
          minHeight: 126,
          gap: spacing.xs,
          overflow: "hidden",
        },
        active
          ? { borderColor: withAlpha(accentColor, theme.dark ? 0.5 : 0.32) }
          : null,
      ]}
    >
      {active ? (
        <>
          <LinearGradient
            pointerEvents="none"
            colors={[
              withAlpha(accentColor, theme.dark ? 0.14 : 0.08),
              "transparent",
            ]}
            start={{ x: 0.5, y: 0 }}
            end={{ x: 0.5, y: 0.85 }}
            style={StyleSheet.absoluteFill}
          />
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              height: 3,
              backgroundColor: accentColor,
            }}
          />
        </>
      ) : null}
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          marginBottom: spacing.xs,
        }}
      >
        <IconBadge name={iconName} color={accentColor} size="sm" />
        <Ionicons
          name="chevron-forward"
          size={16}
          color={theme.colors.textTertiary}
        />
      </View>
      <AppText
        testID={`${testID}-count`}
        variant="largeTitle"
        color={active ? accentColor : theme.colors.textPrimary}
        style={{
          fontVariant: ["tabular-nums"],
          fontSize: 32,
          lineHeight: 36,
          letterSpacing: -0.8,
        }}
      >
        {formatCount(count, known)}
      </AppText>
      <AppText variant="subhead" weight="700">
        {label}
      </AppText>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.xs + 2,
          marginTop: 1,
        }}
      >
        <View
          testID={`${testID}-status-dot`}
          style={{
            width: 7,
            height: 7,
            borderRadius: 4,
            backgroundColor: statusDotColor,
          }}
        />
        <AppText variant="caption" tone="secondary" weight="600">
          {statusLine}
        </AppText>
      </View>
    </Card>
  );
}

interface CountRowProps {
  label: string;
  // A short second line, e.g. how many of them wait for a decision.
  subtitle?: string;
  count: number | undefined;
  known: boolean;
  iconName: keyof typeof Ionicons.glyphMap;
  iconColor: string;
  /** Colour for a non-zero count that deserves a second look. */
  highlightColor?: string;
  accessibilityHint: string;
  testID: string;
  onPress: () => void;
}

/** A grouped-list row that opens a filtered list and shows how many it holds. */
function CountRow({
  label,
  subtitle,
  count,
  known,
  iconName,
  iconColor,
  highlightColor,
  accessibilityHint,
  testID,
  onPress,
}: CountRowProps): React.JSX.Element {
  const { theme } = useTheme();
  const { lightImpact } = useHaptics();
  const highlighted: boolean =
    Boolean(highlightColor) && known && (count ?? 0) > 0;

  return (
    <ListItem
      testID={testID}
      title={label}
      subtitle={subtitle}
      icon={iconName}
      iconColor={iconColor}
      showChevron
      accessibilityLabel={countAccessibilityLabel(
        label,
        count,
        known,
        subtitle,
      )}
      accessibilityHint={accessibilityHint}
      onPress={() => {
        lightImpact();
        onPress();
      }}
      trailing={
        <AppText
          testID={`${testID}-count`}
          variant="title3"
          weight="700"
          color={
            highlighted
              ? highlightColor
              : known
                ? theme.colors.textPrimary
                : theme.colors.textTertiary
          }
          style={{ fontVariant: ["tabular-nums"] }}
        >
          {formatCount(count, known)}
        </AppText>
      }
    />
  );
}

// The scroll a pull to refresh came from: Home's one, or a half of a tabletop fold.
type HomePullSource = "screen" | "above" | "below";

function getGreeting(): string {
  const hour: number = new Date().getHours();
  if (hour < 12) {
    return "Good morning";
  }
  if (hour < 17) {
    return "Good afternoon";
  }
  return "Good evening";
}

export default function HomeScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const { fontScale } = useWindowDimensions();
  const bottomPadding: number = useScreenPadding();
  /*
   * On a wide window - an unfolded foldable on its side, a tablet - the
   * response queue and service health sit side by side, rather than one
   * long column of cards stretched across the screen.
   */
  const pane: PaneLayout = usePane();
  const twoColumns: boolean = hasRoomForTwoColumns(pane);
  const readableWidth: number = twoColumns
    ? TWO_COLUMN_READABLE_WIDTH
    : READABLE_CONTENT_WIDTH;
  const gutters: ContentGutters = useContentGutters(readableWidth);
  // Half open on a table: where the fold splits Home, or null for one scroll.
  const foldSplit: FoldSplit | null = useFoldSplit();
  // Which scroll the reader pulled to refresh: a tabletop fold makes two.
  const [pulledFrom, setPulledFrom] = useState<HomePullSource | null>(null);
  const { projectList, isLoadingProjects, projectLoadError, refreshProjects } =
    useActiveProject();
  const navigation: HomeNavProp = useNavigation<HomeNavProp>();

  const {
    incidentCount,
    alertCount,
    incidentEpisodeCount,
    alertEpisodeCount,
    monitorCount,
    disabledMonitorCount,
    inoperationalMonitorCount,
    isLoading: anyLoading,
    isError: countsError,
    refetch,
  } = useAllProjectCounts();

  const now: number = useNow();

  /*
   * A product the server's admin switched off has nothing on Home (#7478):
   * no count, row or card of it, as it has no tab.
   */
  const productsOff: ProductsOffOnServer = useProductsOffOnServer();
  const showIncidents: boolean = !productsOff.isOff(AppProduct.Incidents);
  const showAlerts: boolean = !productsOff.isOff(AppProduct.Alerts);
  const showOnCall: boolean = !productsOff.isOff(AppProduct.OnCall);
  const showMonitors: boolean = !productsOff.isOff(AppProduct.Monitors);

  /*
   * Security cases, for the people the Inbox shows them to: those who can see
   * the project's cases, in a project that has had one. A row of its own, so
   * its requests failing - or being refused - never retire the counts above.
   */
  const securityCounts: ReturnType<typeof useSecurityCaseCounts> =
    useSecurityCaseCounts();
  const securityKnown: boolean =
    !securityCounts.isLoading &&
    !securityCounts.isError &&
    securityCounts.openCount !== undefined;
  const awaitingApproval: number = securityCounts.awaitingApprovalCount ?? 0;

  /*
   * Active and upcoming scheduled maintenance windows: calm info row under
   * Service health, hidden when the product is switched off or inaccessible.
   */
  const maintenanceSummary: UseScheduledMaintenanceSummaryResult =
    useScheduledMaintenanceSummary();
  const maintenanceKnown: boolean =
    !maintenanceSummary.isLoading && !maintenanceSummary.isError;
  const maintenanceSubtitle: string | undefined = useMemo(():
    | string
    | undefined => {
    if (!maintenanceKnown) {
      return undefined;
    }
    const { ongoingCount, upcomingCount } = maintenanceSummary;
    if (ongoingCount > 0 && upcomingCount > 0) {
      return `${ongoingCount} ongoing · ${upcomingCount} upcoming`;
    }
    if (ongoingCount > 0) {
      return `${ongoingCount} ongoing`;
    }
    if (upcomingCount > 0) {
      return `${upcomingCount} upcoming`;
    }
    return "None active or upcoming";
  }, [maintenanceKnown, maintenanceSummary]);

  /*
   * The Home card used to count assignments. A count is not what somebody
   * checking their phone at 7am wants to know - whether they are on, and for
   * how much longer, is - so the card leads with the duty state and the
   * countdown and keeps the count as a secondary detail.
   */
  const {
    summary: onCallSummary,
    isLoading: onCallLoading,
    isError: onCallError,
    refetch: refetchOnCall,
  } = useOnCallDuty();

  const totalAssignments: number =
    onCallSummary.standingAssignmentCount +
    onCallSummary.scheduleAssignmentCount;

  /*
   * Same precedence as the on-call tab's status card: a real handoff time
   * beats everything, then a next-shift time, and only then the assignment
   * count. The card never invents a handoff for a standing assignment, which
   * has none.
   */
  const onCallSummaryLine: string = useMemo((): string => {
    const handoffIn: number | null = millisecondsUntil(
      onCallSummary.nextHandoffAt,
      now,
    );

    if (onCallSummary.isOnCall && handoffIn !== null) {
      return `Handoff in ${formatDuration(handoffIn)}`;
    }

    if (onCallSummary.isOnCall) {
      return totalAssignments === 1
        ? "1 active assignment · no scheduled handoff"
        : `${totalAssignments} active assignments · no scheduled handoff`;
    }

    const nextShiftIn: number | null = millisecondsUntil(
      onCallSummary.nextShiftStartsAt,
      now,
    );

    if (nextShiftIn !== null) {
      return `Next shift starts in ${formatDuration(nextShiftIn)}`;
    }

    return "No active on-call assignments";
  }, [onCallSummary, now, totalAssignments]);

  /*
   * Whether Home is allowed to print a count at all.
   *
   * Every count out of useAllProjectCounts falls back to 0 when its query has
   * no data, so a request that FAILED arrives here as the same number as a
   * genuinely quiet night. On this screen that 0 is not a datum, it is a
   * verdict - "there is nothing to respond to" - and it is the one verdict the
   * app must never reach by accident. isError is the hook's only way of saying
   * otherwise, and it is deliberately coarse (any of the seven requests), so
   * it retires the whole set of numbers rather than pretending we know which
   * of them is real.
   */
  const countIsKnown: boolean = !anyLoading && !countsError;
  const countsChecking: boolean = anyLoading && !countsError;

  const { items: urgentItems, refetch: refetchUrgentItems } =
    useHomeUrgentItems({
      showIncidents,
      showAlerts,
      hasActiveIncidents: countIsKnown && (incidentCount ?? 0) > 0,
      hasActiveAlerts: countIsKnown && (alertCount ?? 0) > 0,
    });

  const [lastRefreshedAt, setLastRefreshedAt] = useState<string | null>(null);
  useEffect((): void => {
    if (countIsKnown) {
      setLastRefreshedAt(new Date(now).toISOString());
    }
  }, [countIsKnown, incidentCount, alertCount, monitorCount]);

  const freshnessText: string | null = useMemo((): string | null => {
    if (!lastRefreshedAt || countsError) {
      return null;
    }
    const elapsedMs: number = Math.max(0, now - Date.parse(lastRefreshedAt));
    if (elapsedMs < 60 * 1000) {
      return "Updated just now";
    }
    const relative: string = formatRelativeTime(lastRefreshedAt);
    return relative !== "—" ? `Updated ${relative}` : null;
  }, [lastRefreshedAt, now, countsError]);

  const { lightImpact } = useHaptics();

  const [unauthenticatedSsoProjects, setUnauthenticatedSsoProjects] = useState<
    ProjectItem[]
  >([]);

  const checkSsoStatus: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const ssoTokens: Record<string, string> = await getSsoTokens();
      // A global SSO token satisfies enforcement for every project.
      const globalSsoToken: string | null = await getGlobalSsoToken();
      const unauthenticated: ProjectItem[] = projectList.filter(
        (p: ProjectItem) => {
          if (!p.requireSsoForLogin) {
            return false;
          }

          /*
           * A denial recorded by the API client outranks anything in storage:
           * the server has already refused this project, so a stored token
           * (expired, or issued by a provider that has since been disabled or
           * restricted) does not make it authenticated.
           */
          if (isProjectSsoDenied(p._id)) {
            return true;
          }

          return !ssoTokens[p._id] && !globalSsoToken;
        },
      );
      setUnauthenticatedSsoProjects(unauthenticated);
    }, [projectList]);

  useEffect((): void => {
    checkSsoStatus();
  }, [checkSsoStatus]);

  /*
   * The Home tab stays mounted while the user goes off to Settings to complete
   * an SSO login, so a plain effect keyed on projectList never re-runs and the
   * banner keeps demanding SSO for a project that is now authenticated. Re-check
   * whenever the tab regains focus - which is exactly when the user comes back
   * from the login they just finished.
   */
  useFocusEffect(
    useCallback((): void => {
      checkSsoStatus();
    }, [checkSsoStatus]),
  );

  const onRefresh: (source: HomePullSource) => Promise<void> = async (
    source: HomePullSource,
  ): Promise<void> => {
    lightImpact();
    setPulledFrom(source);
    try {
      await Promise.all([
        refetch(),
        refreshProjects(),
        refetchOnCall(),
        checkSsoStatus(),
        securityCounts.refetch(),
        maintenanceSummary.refetch(),
        refetchUrgentItems(),
      ]);
      setLastRefreshedAt(new Date().toISOString());
    } finally {
      setPulledFrom(null);
    }
  };

  /*
   * Either half of a tabletop fold refreshes all of Home, and only the half
   * that was pulled shows the spinner.
   */
  const refreshControlFor: (source: HomePullSource) => React.JSX.Element = (
    source: HomePullSource,
  ): React.JSX.Element => {
    return (
      <RefreshControl
        refreshing={pulledFrom === source}
        onRefresh={() => {
          return onRefresh(source);
        }}
        tintColor={theme.colors.actionPrimary}
        colors={[theme.colors.actionPrimary]}
        progressBackgroundColor={theme.colors.backgroundElevated}
      />
    );
  };
  const refreshControl: React.JSX.Element = refreshControlFor("screen");

  if (!isLoadingProjects && projectList.length === 0) {
    const noProjects: React.JSX.Element = (
      <NoProjectsScroll
        refreshControl={refreshControl}
        loadFailed={Boolean(projectLoadError)}
        onRetry={refreshProjects}
      />
    );
    /*
     * Half open on a table, the message stands above the fold, off the
     * crease, and the half below stays empty.
     */
    return foldSplit ? (
      <FoldSplitView split={foldSplit} testID="home-fold" above={noProjects} />
    ) : (
      noProjects
    );
  }
  if (isLoadingProjects) {
    const loading: React.JSX.Element = (
      <ScrollView
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
        contentContainerStyle={{
          padding: spacing.xl,
          ...gutters,
          paddingBottom: bottomPadding,
        }}
      >
        <View
          testID="home-loading-skeleton"
          accessible
          accessibilityLabel="Loading your projects"
        >
          <SkeletonCard variant="compact" lines={2} />
          <SkeletonCard variant="card" lines={3} />
          <SkeletonCard variant="card" lines={2} />
        </View>
      </ScrollView>
    );
    return foldSplit ? (
      <FoldSplitView split={foldSplit} testID="home-fold" above={loading} />
    ) : (
      loading
    );
  }
  const dutyKnown: boolean = !onCallLoading && !onCallError;
  const dutyActive: boolean = dutyKnown && onCallSummary.isOnCall;
  const onCallHeadline: string = onCallLoading
    ? "On-Call"
    : onCallError
      ? "Could not load your on-call status"
      : dutyActive
        ? "You're on call"
        : "You're not on call";
  const onCallSpokenStatus: string = onCallLoading
    ? "Checking whether you are on call"
    : onCallError
      ? "Your on-call status could not be loaded"
      : dutyActive
        ? "You are on call"
        : "You are not on call";
  const onCallDetailLine: string = onCallLoading
    ? "Checking your duty status..."
    : onCallError
      ? "Pull to refresh or try again."
      : onCallSummaryLine;
  const onCallBadgeLabel: string = !dutyKnown
    ? "--"
    : dutyActive
      ? "ON CALL"
      : "OFF CALL";
  const onCallTone: StatusTone = onCallError
    ? "warning"
    : dutyActive
      ? "success"
      : "neutral";
  const onCallIconColor: string = onCallError
    ? theme.colors.statusWarning
    : dutyActive
      ? theme.colors.oncallActive
      : theme.colors.actionPrimary;
  const stackTiles: boolean = fontScale > 1.3;

  const ssoBanner: React.JSX.Element | null =
    unauthenticatedSsoProjects.length > 0 ? (
      <Banner
        testID="home-sso-banner"
        tone="warning"
        icon="key-outline"
        title="SSO Authentication Required"
        message={`Sign in with SSO to see activity from ${unauthenticatedSsoProjects
          .map((project: ProjectItem) => {
            return project.name;
          })
          .join(", ")}.`}
        accessibilityLabel="Some projects require SSO authentication. Tap to authenticate."
        onPress={() => {
          lightImpact();
          navigation.navigate("Settings", {
            screen: "ProjectsList",
            initial: false,
          });
        }}
      />
    ) : null;

  const needsAttention: React.JSX.Element | null =
    showIncidents || showAlerts || securityCounts.isAvailable ? (
      <View>
        <SectionHeader title="Needs attention" iconName="flash-outline" />
        {countsError ? (
          <QueryErrorNotice
            message="Counts are unavailable. Open a list or retry to check the latest status."
            retryLabel="Retry counts"
            onRetry={refetch}
          />
        ) : null}
        {showIncidents || showAlerts ? (
          <View
            style={{
              flexDirection: stackTiles ? "column" : "row",
              gap: spacing.md,
            }}
          >
            {showIncidents ? (
              <AttentionTile
                testID="home-tile-incidents"
                count={incidentCount}
                label="Active Incidents"
                accentColor={theme.colors.severityCritical}
                iconName="warning-outline"
                known={countIsKnown}
                checking={countsChecking}
                stacked={stackTiles}
                accessibilityHint="Opens active incidents in the inbox"
                onPress={() => {
                  return navigation.navigate("Inbox", {
                    screen: "InboxList",
                    params: {
                      initialView: "incidents",
                      initialSegment: "incidents",
                      initialFilter: "active",
                    },
                  });
                }}
              />
            ) : null}
            {showAlerts ? (
              <AttentionTile
                testID="home-tile-alerts"
                count={alertCount}
                label="Active Alerts"
                accentColor={theme.colors.severityMajor}
                iconName="notifications-outline"
                known={countIsKnown}
                checking={countsChecking}
                stacked={stackTiles}
                accessibilityHint="Opens active alerts in the inbox"
                onPress={() => {
                  return navigation.navigate("Inbox", {
                    screen: "InboxList",
                    params: {
                      initialView: "alerts",
                      initialSegment: "alerts",
                      initialFilter: "active",
                    },
                  });
                }}
              />
            ) : null}
          </View>
        ) : null}
        {urgentItems.length > 0 ? (
          <View
            testID="home-urgent-section"
            style={{ marginTop: spacing.md, gap: spacing.xs }}
          >
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                paddingHorizontal: spacing.xxs,
              }}
            >
              <AppText variant="overline" tone="secondary">
                Needs response now
              </AppText>
              <Pressable
                testID="home-urgent-view-all"
                accessibilityRole="button"
                accessibilityLabel="View all active incidents and alerts in inbox"
                onPress={() => {
                  lightImpact();
                  navigation.navigate("Inbox", {
                    screen: "InboxList",
                    params: {
                      initialView: showIncidents ? "incidents" : "alerts",
                      initialSegment: showIncidents ? "incidents" : "alerts",
                      initialFilter: "active",
                    },
                  });
                }}
                hitSlop={8}
              >
                <AppText variant="footnote" weight="600" tone="accent">
                  View all
                </AppText>
              </Pressable>
            </View>
            <ListGroup testID="home-urgent-list">
              {urgentItems.map((urgent: HomeUrgentItem) => {
                const age: string = urgent.createdAt
                  ? formatRelativeTime(urgent.createdAt)
                  : "";
                const subtitleParts: string[] = [
                  urgent.number,
                  urgent.severityName,
                  urgent.stateName,
                  age && age !== "—" ? age : undefined,
                ].filter((part: string | undefined): part is string => {
                  return Boolean(part);
                });
                const dotColor: string = getReadableIndicatorColor(
                  urgent.severityColor ?? urgent.stateColor,
                  theme.colors.backgroundElevated,
                  theme.dark,
                );
                return (
                  <ListItem
                    key={`${urgent.kind}-${urgent.id}`}
                    testID={`home-urgent-${urgent.kind}-${urgent.id}`}
                    title={urgent.title}
                    subtitle={subtitleParts.join(" · ")}
                    showChevron
                    leading={
                      <View
                        style={{
                          width: 4,
                          alignSelf: "stretch",
                          minHeight: 34,
                          borderRadius: 2,
                          backgroundColor: dotColor,
                        }}
                      />
                    }
                    accessibilityLabel={`${urgent.kind === "incident" ? "Incident" : "Alert"}: ${urgent.title}. ${subtitleParts.join(", ")}. Tap to open.`}
                    onPress={() => {
                      lightImpact();
                      if (urgent.kind === "incident") {
                        navigation.navigate("Inbox", {
                          screen: "IncidentDetail",
                          params: {
                            incidentId: urgent.id,
                            projectId: urgent.projectId,
                          },
                        });
                      } else {
                        navigation.navigate("Inbox", {
                          screen: "AlertDetail",
                          params: {
                            alertId: urgent.id,
                            projectId: urgent.projectId,
                          },
                        });
                      }
                    }}
                  />
                );
              })}
            </ListGroup>
          </View>
        ) : null}
        {securityCounts.isAvailable ? (
          <ListGroup testID="home-security" style={{ marginTop: spacing.md }}>
            <CountRow
              testID="home-row-security-cases"
              count={securityCounts.openCount}
              label="Open security cases"
              subtitle={
                securityKnown && awaitingApproval > 0
                  ? awaitingApproval === 1
                    ? "Approval needed on 1 case"
                    : `Approval needed on ${awaitingApproval} cases`
                  : undefined
              }
              iconColor={theme.colors.statusWarning}
              highlightColor={theme.colors.statusWarning}
              iconName="shield-outline"
              known={securityKnown}
              accessibilityHint="Opens the open security cases in the inbox"
              onPress={() => {
                return navigation.navigate("Inbox", {
                  screen: "InboxList",
                  params: {
                    initialView: "security",
                    initialCaseFilter: "open",
                  },
                });
              }}
            />
          </ListGroup>
        ) : null}
      </View>
    ) : null;

  const onCallCard: React.JSX.Element | null = showOnCall ? (
    <Card
      testID="home-oncall-card"
      accessibilityLabel={`${onCallSpokenStatus}. ${onCallDetailLine}. Tap to open the on-call tab.`}
      onPress={() => {
        lightImpact();
        navigation.navigate("OnCall");
      }}
      style={[
        { overflow: "hidden" },
        dutyActive
          ? {
              borderColor: withAlpha(
                theme.colors.oncallActive,
                theme.dark ? 0.4 : 0.28,
              ),
            }
          : null,
      ]}
    >
      {dutyActive ? (
        <>
          <LinearGradient
            pointerEvents="none"
            colors={[
              withAlpha(theme.colors.oncallActive, theme.dark ? 0.12 : 0.07),
              "transparent",
            ]}
            start={{ x: 0, y: 0.5 }}
            end={{ x: 0.85, y: 0.5 }}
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
              backgroundColor: theme.colors.oncallActive,
            }}
          />
        </>
      ) : null}
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.md,
        }}
      >
        <IconBadge
          testID="home-oncall-icon"
          name={dutyActive ? "call" : "call-outline"}
          color={onCallIconColor}
          size="md"
          shape="circle"
        />
        <View style={{ flex: 1, gap: spacing.xs }}>
          <StatusPill
            testID="home-oncall-status"
            label={onCallBadgeLabel}
            tone={onCallTone}
            dotColor={dutyActive ? theme.colors.oncallActive : undefined}
            size="sm"
          />
          <AppText variant="headline">{onCallHeadline}</AppText>
          <AppText variant="footnote" tone="secondary">
            {onCallDetailLine}
          </AppText>
        </View>
        <Ionicons
          name="chevron-forward"
          size={18}
          color={theme.colors.textTertiary}
        />
      </View>
    </Card>
  ) : null;

  const serviceHealth: React.JSX.Element | null = showMonitors ? (
    <View>
      <SectionHeader title="Service health" iconName="pulse-outline" />
      <ListGroup testID="home-service-health">
        <CountRow
          testID="home-row-monitor-issues"
          count={inoperationalMonitorCount}
          label="Monitor issues"
          iconColor={theme.colors.statusError}
          highlightColor={theme.colors.statusError}
          iconName="alert-circle-outline"
          known={countIsKnown}
          accessibilityHint="Opens monitors that report a problem"
          onPress={() => {
            return navigation.navigate("Monitors", {
              screen: "MonitorsList",
              params: { initialFilter: "issues" },
            });
          }}
        />
        <CountRow
          testID="home-row-all-monitors"
          count={monitorCount}
          label="All monitors"
          iconColor={theme.colors.statusSuccess}
          iconName="pulse-outline"
          known={countIsKnown}
          accessibilityHint="Opens every monitor"
          onPress={() => {
            return navigation.navigate("Monitors", {
              screen: "MonitorsList",
              params: { initialFilter: "all" },
            });
          }}
        />
        <CountRow
          testID="home-row-disabled-monitors"
          count={disabledMonitorCount}
          label="Disabled monitors"
          iconColor={theme.colors.textSecondary}
          iconName="pause-circle-outline"
          known={countIsKnown}
          accessibilityHint="Opens monitors whose checks are switched off"
          onPress={() => {
            return navigation.navigate("Monitors", {
              screen: "MonitorsList",
              params: { initialFilter: "disabled" },
            });
          }}
        />
        {maintenanceSummary.isAvailable ? (
          <CountRow
            testID="home-row-scheduled-maintenance"
            count={maintenanceSummary.totalActiveCount}
            label="Active & upcoming maintenance"
            subtitle={maintenanceSubtitle}
            iconColor={theme.colors.statusInfo}
            highlightColor={
              maintenanceSummary.ongoingCount > 0
                ? theme.colors.statusInfo
                : undefined
            }
            iconName="calendar-outline"
            known={maintenanceKnown}
            accessibilityHint="Opens scheduled maintenance windows"
            onPress={() => {
              return navigation.navigate("Monitors", {
                screen: "ScheduledMaintenanceList",
                initial: false,
                params: { initialFilter: "all" },
              });
            }}
          />
        ) : null}
      </ListGroup>
    </View>
  ) : null;

  const groupedEvents: React.JSX.Element | null =
    showIncidents || showAlerts ? (
      <View>
        <SectionHeader title="Grouped events" iconName="layers-outline" />
        <AppText
          variant="subhead"
          tone="secondary"
          style={{ marginTop: -spacing.xs, marginBottom: spacing.md }}
        >
          Episodes bring related incidents or alerts together.
        </AppText>
        <ListGroup testID="home-grouped-events">
          {showIncidents ? (
            <CountRow
              testID="home-row-incident-episodes"
              count={incidentEpisodeCount}
              label="Incident Episodes"
              iconColor={theme.colors.severityCritical}
              iconName="layers-outline"
              known={countIsKnown}
              accessibilityHint="Opens active incident episodes in the inbox"
              onPress={() => {
                return navigation.navigate("Inbox", {
                  screen: "InboxList",
                  params: {
                    initialView: "incidents",
                    initialSegment: "episodes",
                    initialFilter: "active",
                  },
                });
              }}
            />
          ) : null}
          {showAlerts ? (
            <CountRow
              testID="home-row-alert-episodes"
              count={alertEpisodeCount}
              label="Alert Episodes"
              iconColor={theme.colors.severityMajor}
              iconName="layers-outline"
              known={countIsKnown}
              accessibilityHint="Opens active alert episodes in the inbox"
              onPress={() => {
                return navigation.navigate("Inbox", {
                  screen: "InboxList",
                  params: {
                    initialView: "alerts",
                    initialSegment: "episodes",
                    initialFilter: "active",
                  },
                });
              }}
            />
          ) : null}
        </ListGroup>
      </View>
    ) : null;

  /*
   * Half open on a table: what needs the reader - the two counts and whether
   * they are on call - stands above the fold, readable from across the
   * table; the rows that open lists lie below it, under the hand. Each half
   * scrolls on its own, so no card or row ever sits in the crease. Half a
   * screen has no room for the greeting: the bar names the project, and the
   * tab says this is Home. Each half sets its two sections side by side when
   * it is wide enough, as Home does on a wide window.
   */
  if (foldSplit) {
    return (
      <FoldSplitView
        split={foldSplit}
        testID="home-fold"
        above={
          <FoldPaneScrollView
            testID="home-above-fold"
            readableWidth={readableWidth}
            gap={spacing.xxl}
            refreshControl={refreshControlFor("above")}
          >
            {ssoBanner}
            <HomeSections testID="home-response" twoColumns={twoColumns}>
              {needsAttention}
              {!onCallCard ? null : twoColumns ? (
                /*
                 * Beside the counts, the card heads its column the way they
                 * do, so the two start on one line.
                 */
                <View testID="home-oncall-section">
                  <SectionHeader title="On-Call" iconName="call-outline" />
                  {onCallCard}
                </View>
              ) : (
                onCallCard
              )}
            </HomeSections>
          </FoldPaneScrollView>
        }
        below={
          <FoldPaneScrollView
            testID="home-below-fold"
            readableWidth={readableWidth}
            gap={spacing.xxl}
            refreshControl={refreshControlFor("below")}
          >
            <HomeSections testID="home-health" twoColumns={twoColumns}>
              {serviceHealth}
              {groupedEvents}
            </HomeSections>
          </FoldPaneScrollView>
        }
      />
    );
  }

  const declareAction: React.JSX.Element | null = showIncidents ? (
    <Pressable
      testID="home-declare-incident"
      accessibilityRole="button"
      accessibilityLabel="Declare incident"
      accessibilityHint="Opens the form to declare a new incident"
      onPress={() => {
        lightImpact();
        navigation.navigate("Inbox", {
          screen: "CreateIncident",
        });
      }}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.xs + 2,
          minHeight: 44,
          paddingHorizontal: spacing.md + 4,
          paddingVertical: spacing.sm,
          borderRadius: radius.pill,
          overflow: "hidden",
          backgroundColor: pressed
            ? theme.colors.actionPrimaryPressed
            : theme.colors.actionPrimary,
          transform: pressed ? [{ scale: 0.97 }] : undefined,
          ...elevation("card", theme.dark),
          boxShadow: theme.dark
            ? "0px 4px 14px rgba(142, 149, 251, 0.22)"
            : "0px 4px 14px rgba(79, 70, 229, 0.28), 0px 1px 2px rgba(79, 70, 229, 0.16)",
        };
      }}
    >
      <LinearGradient
        pointerEvents="none"
        colors={["rgba(255, 255, 255, 0.18)", "rgba(0, 0, 0, 0.08)"]}
        start={{ x: 0.5, y: 0 }}
        end={{ x: 0.5, y: 1 }}
        style={StyleSheet.absoluteFill}
      />
      <Ionicons
        name="add-circle-outline"
        size={18}
        color={theme.colors.textInverse}
      />
      <AppText variant="subhead" weight="700" color={theme.colors.textInverse}>
        Declare
      </AppText>
    </Pressable>
  ) : null;

  const totalActiveIssues: number =
    (showIncidents ? incidentCount ?? 0 : 0) +
    (showAlerts ? alertCount ?? 0 : 0);
  const pulseState: "attention" | "healthy" | "neutral" = !countIsKnown
    ? "neutral"
    : totalActiveIssues > 0 || (inoperationalMonitorCount ?? 0) > 0
      ? "attention"
      : "healthy";
  const pulseAccent: string =
    pulseState === "attention"
      ? (incidentCount ?? 0) > 0
        ? theme.colors.statusError
        : theme.colors.statusWarning
      : pulseState === "healthy"
        ? theme.colors.statusSuccess
        : theme.colors.textTertiary;
  const pulseBg: string =
    pulseState === "attention"
      ? (incidentCount ?? 0) > 0
        ? theme.colors.statusErrorBg
        : theme.colors.statusWarningBg
      : pulseState === "healthy"
        ? theme.colors.statusSuccessBg
        : theme.colors.backgroundElevated;
  const pulseLabel: string =
    pulseState === "attention"
      ? `${[
          showIncidents && (incidentCount ?? 0) > 0
            ? `${incidentCount} ${incidentCount === 1 ? "incident" : "incidents"}`
            : null,
          showAlerts && (alertCount ?? 0) > 0
            ? `${alertCount} ${alertCount === 1 ? "alert" : "alerts"}`
            : null,
          (inoperationalMonitorCount ?? 0) > 0 && totalActiveIssues === 0
            ? `${inoperationalMonitorCount} monitor ${inoperationalMonitorCount === 1 ? "issue" : "issues"}`
            : null,
        ]
          .filter(Boolean)
          .join(" · ")} active`
      : pulseState === "healthy"
        ? "All systems operational"
        : "Your response queue & service health";

  const hasResponseColumn: boolean = Boolean(needsAttention || onCallCard);
  const hasHealthColumn: boolean = Boolean(serviceHealth || groupedEvents);
  const useTwoColumnsLayout: boolean =
    twoColumns && hasResponseColumn && hasHealthColumn;

  return (
    <ScrollView
      testID="home-scroll"
      style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      contentContainerStyle={{
        padding: spacing.xl,
        paddingTop: spacing.md,
        ...gutters,
        paddingBottom: bottomPadding,
        gap: spacing.xxl,
      }}
      refreshControl={refreshControl}
    >
      <LinearGradient
        pointerEvents="none"
        colors={[theme.colors.headerGradient, "transparent"]}
        start={{ x: 0.5, y: 0 }}
        end={{ x: 0.5, y: 1 }}
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          height: 170,
        }}
      />
      <View style={{ gap: spacing.sm + 2 }}>
        <ScreenIntro
          eyebrow={getGreeting()}
          title="Overview"
          action={declareAction}
          style={{ marginBottom: 0 }}
        />
        <View
          testID="home-status-pulse"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: spacing.sm,
            paddingHorizontal: spacing.md,
            paddingVertical: spacing.sm,
            borderRadius: radius.md,
            backgroundColor: pulseBg,
            borderWidth: 1,
            borderColor:
              pulseState === "neutral"
                ? theme.colors.borderSubtle
                : withAlpha(pulseAccent, theme.dark ? 0.3 : 0.2),
          }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.sm,
              flexShrink: 1,
            }}
          >
            <View
              style={{
                width: 8,
                height: 8,
                borderRadius: 4,
                backgroundColor: pulseAccent,
              }}
            />
            <AppText
              variant="footnote"
              weight="700"
              color={
                pulseState === "neutral"
                  ? theme.colors.textSecondary
                  : pulseAccent
              }
            >
              {pulseLabel}
            </AppText>
          </View>
          {freshnessText ? (
            <AppText
              testID="home-freshness"
              variant="caption"
              tone="tertiary"
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {freshnessText}
            </AppText>
          ) : null}
        </View>
      </View>
      {ssoBanner}
      <View
        testID="home-columns"
        style={{
          flexDirection: useTwoColumnsLayout ? "row" : "column",
          alignItems: useTwoColumnsLayout ? "flex-start" : "stretch",
          gap: spacing.xl,
        }}
      >
        {hasResponseColumn ? (
          <View
            testID="home-column-response"
            style={{
              flex: useTwoColumnsLayout ? 1 : undefined,
              gap: spacing.xl,
            }}
          >
            {needsAttention}
            {onCallCard ? (
              <View>
                <SectionHeader title="On-Call" iconName="call-outline" />
                {onCallCard}
              </View>
            ) : null}
          </View>
        ) : null}
        {hasHealthColumn ? (
          <View
            testID="home-column-health"
            style={{
              flex: useTwoColumnsLayout ? 1 : undefined,
              gap: spacing.xl,
            }}
          >
            {serviceHealth}
            {groupedEvents}
          </View>
        ) : null}
      </View>
    </ScrollView>
  );
}

/*
 * No project to show: the projects could not be loaded, or there are none.
 * Its own component so its end padding is the pane's it is drawn in - above
 * a tabletop fold there is no tab bar to clear.
 */
function NoProjectsScroll({
  refreshControl,
  loadFailed,
  onRetry,
}: {
  refreshControl: React.JSX.Element;
  loadFailed: boolean;
  onRetry: () => void;
}): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();

  return (
    <ScrollView
      style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      contentContainerStyle={{ flexGrow: 1, paddingBottom: bottomPadding }}
      refreshControl={refreshControl}
    >
      <EmptyState
        icon={loadFailed ? "error" : "default"}
        title={loadFailed ? "Could Not Load Projects" : "No Projects Found"}
        subtitle={
          loadFailed
            ? "We could not reach OneUptime to load your projects, which is not the same as you having none. Pull to refresh or retry."
            : "You don't have access to any projects. Contact your administrator or pull to refresh."
        }
        actionLabel="Retry"
        onAction={onRetry}
      />
    </ScrollView>
  );
}

/*
 * Two of Home's sections in one half of a tabletop fold: side by side when
 * the half is wide enough for two columns, one above the other otherwise.
 */
function HomeSections({
  testID,
  twoColumns,
  children,
}: {
  testID: string;
  twoColumns: boolean;
  children: React.ReactNode;
}): React.JSX.Element {
  return (
    <View
      testID={testID}
      style={{
        flexDirection: twoColumns ? "row" : "column",
        alignItems: twoColumns ? "flex-start" : "stretch",
        gap: spacing.xxl,
      }}
    >
      {/*
       * A section of a product switched off on the server is no column
       * (#7478): toArray leaves out what is null.
       */}
      {React.Children.toArray(children).map(
        (child: React.ReactNode, index: number): React.JSX.Element => {
          return (
            <View key={index} style={{ flex: twoColumns ? 1 : undefined }}>
              {child}
            </View>
          );
        },
      )}
    </View>
  );
}
