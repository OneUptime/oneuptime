import React, { useState, useEffect, useCallback, useMemo } from "react";
import {
  View,
  ScrollView,
  RefreshControl,
  Pressable,
  useWindowDimensions,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import { useFocusEffect, useNavigation } from "@react-navigation/native";
import type { BottomTabNavigationProp } from "@react-navigation/bottom-tabs";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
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
import GradientButton from "../components/GradientButton";
import IconBadge from "../components/IconBadge";
import {
  LIST_SEPARATOR_INSET_WITH_ICON,
  ListGroup,
  ListItem,
} from "../components/ListGroup";
import GlobalSearchResults, {
  describeSearchKinds,
  type SearchKind,
} from "../components/GlobalSearchResults";
import QueryErrorNotice from "../components/QueryErrorNotice";
import ScreenIntro from "../components/ScreenIntro";
import SearchField from "../components/SearchField";
import SectionHeader from "../components/SectionHeader";
import SkeletonCard from "../components/SkeletonCard";
import StatusPill, { type StatusTone } from "../components/StatusPill";
import { formatDuration, millisecondsUntil } from "../utils/duration";
import { formatRelativeTime } from "../utils/date";
import { getReadableIndicatorColor } from "../utils/color";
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
  stacked: boolean;
  accessibilityHint: string;
  testID: string;
  onPress: () => void;
}

/**
 * One of the two large "Needs attention" tiles: a count first, then what it
 * counts, then whether it needs somebody.
 *
 * The tile is an ordinary card. Colour is spent on the two things that
 * carry the verdict - the count and the dot beside "Needs response" - and on
 * nothing else, so a quiet night and a bad one look different at a glance
 * without either looking like an alarm panel.
 */
function AttentionTile({
  label,
  count,
  known,
  checking,
  accentColor,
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
      style={{
        flex: stacked ? undefined : 1,
        minHeight: 120,
        gap: spacing.xxs,
      }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "flex-start",
          justifyContent: "space-between",
        }}
      >
        <AppText
          testID={`${testID}-count`}
          variant="largeTitle"
          color={active ? accentColor : theme.colors.textPrimary}
          style={{
            fontVariant: ["tabular-nums"],
            fontSize: 34,
            lineHeight: 40,
            letterSpacing: -0.8,
          }}
        >
          {formatCount(count, known)}
        </AppText>
        <Ionicons
          name="chevron-forward"
          size={16}
          color={theme.colors.textTertiary}
          style={{ marginTop: spacing.xs }}
        />
      </View>
      <AppText variant="callout" weight="600">
        {label}
      </AppText>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: spacing.xs + 2,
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
        <AppText variant="footnote" tone="secondary">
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
  /**
   * Colour for a non-zero count that deserves a second look. The row's icon
   * takes it too while the count does; otherwise the icon is the list's
   * quiet grey, so a row is only coloured when something in it is wrong.
   */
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
      iconColor={highlighted ? highlightColor : undefined}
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
        /*
         * A row's count sits where the system's lists put a value: quiet
         * grey, unless it is a number that deserves a second look.
         */
        <AppText
          testID={`${testID}-count`}
          variant="body"
          weight={highlighted ? "600" : "400"}
          color={
            highlighted
              ? highlightColor
              : known
                ? theme.colors.textSecondary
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

  /*
   * A search typed on Home: while there is one, the page is its results -
   * incidents, alerts and monitors - and the overview comes back when it
   * is cleared.
   */
  const [searchQuery, setSearchQuery] = useState<string>("");
  const searchKinds: SearchKind[] = [
    ...(showIncidents ? (["incidents"] as SearchKind[]) : []),
    ...(showAlerts ? (["alerts"] as SearchKind[]) : []),
    ...(showMonitors ? (["monitors"] as SearchKind[]) : []),
  ];
  const searchActive: boolean =
    searchKinds.length > 0 && searchQuery.trim().length > 0;
  const openIncidentFromSearch: (
    incidentId: string,
    projectId: string,
  ) => void = useCallback(
    (incidentId: string, projectId: string): void => {
      lightImpact();
      navigation.navigate("Inbox", {
        screen: "IncidentDetail",
        params: { incidentId, projectId },
      });
    },
    [lightImpact, navigation],
  );
  const openAlertFromSearch: (alertId: string, projectId: string) => void =
    useCallback(
      (alertId: string, projectId: string): void => {
        lightImpact();
        navigation.navigate("Inbox", {
          screen: "AlertDetail",
          params: { alertId, projectId },
        });
      },
      [lightImpact, navigation],
    );
  const openMonitorFromSearch: (monitorId: string, projectId: string) => void =
    useCallback(
      (monitorId: string, projectId: string): void => {
        lightImpact();
        navigation.navigate("Monitors", {
          screen: "MonitorDetail",
          // The Monitors list stays under the monitor, so Back leads to it.
          initial: false,
          params: { monitorId, projectId },
        });
      },
      [lightImpact, navigation],
    );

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
      ? "On call"
      : "Off call";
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

  /*
   * Needs response now: the incidents and alerts to open first. Under the
   * counts as a rule; half open on a table, rows to tap belong in the half
   * under the hand, so they lead it, and the half above the fold keeps the
   * counts and the on-call card in view.
   */
  const urgentBelowFold: boolean = foldSplit !== null;
  const urgentSection: React.JSX.Element | null =
    urgentItems.length > 0 ? (
      <View
        testID="home-urgent-section"
        style={{
          marginTop: urgentBelowFold ? 0 : spacing.lg,
          gap: spacing.sm,
        }}
      >
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            paddingHorizontal: spacing.lg,
            minHeight: 24,
          }}
        >
          <AppText
            accessibilityRole="header"
            variant="footnote"
            weight="600"
            tone="secondary"
          >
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
            hitSlop={12}
          >
            <AppText variant="footnote" weight="600" tone="accent">
              View all
            </AppText>
          </Pressable>
        </View>
        <ListGroup
          testID="home-urgent-list"
          separatorInset={LIST_SEPARATOR_INSET_WITH_ICON}
        >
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
                  /*
                   * Severity as a dot in the icon column, lined up with
                   * the first line of the title.
                   */
                  <View
                    style={{
                      width: 24,
                      alignSelf: "flex-start",
                      alignItems: "center",
                      paddingTop: 8,
                    }}
                  >
                    <View
                      testID={`home-urgent-${urgent.kind}-${urgent.id}-dot`}
                      style={{
                        width: 9,
                        height: 9,
                        borderRadius: 5,
                        backgroundColor: dotColor,
                      }}
                    />
                  </View>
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
    ) : null;

  const needsAttention: React.JSX.Element | null =
    showIncidents || showAlerts || securityCounts.isAvailable ? (
      <View>
        <SectionHeader title="Needs attention" />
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
        {urgentBelowFold ? null : urgentSection}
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
    >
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
        <View style={{ flex: 1, gap: spacing.xxs }}>
          <AppText variant="headline">{onCallHeadline}</AppText>
          <AppText variant="footnote" tone="secondary">
            {onCallDetailLine}
          </AppText>
        </View>
        <StatusPill
          testID="home-oncall-status"
          label={onCallBadgeLabel}
          tone={onCallTone}
          dotColor={dutyActive ? theme.colors.oncallActive : undefined}
          size="sm"
        />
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
      <SectionHeader title="Service health" />
      <ListGroup testID="home-service-health">
        <CountRow
          testID="home-row-monitor-issues"
          count={inoperationalMonitorCount}
          label="Monitor issues"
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
        <SectionHeader title="Grouped events" />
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
   * table; the rows that open lists and records - Needs response now
   * first - lie below it, under the hand. Each half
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
                  <SectionHeader title="On-Call" />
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
            {urgentSection}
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
    <GradientButton
      testID="home-declare-incident"
      label="Declare"
      icon="add"
      variant="tonal"
      size="sm"
      accessibilityLabel="Declare incident"
      accessibilityHint="Opens the form to declare a new incident"
      onPress={() => {
        lightImpact();
        navigation.navigate("Inbox", {
          screen: "CreateIncident",
        });
      }}
    />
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
      // A result tapped while the keyboard is up opens on the first tap.
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="on-drag"
    >
      <View style={{ gap: spacing.xs }}>
        <ScreenIntro
          eyebrow={getGreeting()}
          title="Overview"
          action={declareAction}
          style={{ marginBottom: 0 }}
        />
        {/*
         * One line of state under the title, the way a status page opens:
         * a dot in the verdict's colour, what is going on in words, and how
         * fresh that is.
         */}
        <View
          testID="home-status-pulse"
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            columnGap: spacing.sm,
            rowGap: spacing.xxs,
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
              testID="home-status-pulse-dot"
              style={{
                width: 8,
                height: 8,
                borderRadius: 4,
                backgroundColor: pulseAccent,
              }}
            />
            <AppText
              variant="subhead"
              weight="500"
              color={
                pulseState === "neutral"
                  ? theme.colors.textSecondary
                  : theme.colors.textPrimary
              }
            >
              {pulseLabel}
            </AppText>
          </View>
          {freshnessText ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.sm,
              }}
            >
              <AppText
                variant="subhead"
                tone="tertiary"
                accessibilityElementsHidden
                importantForAccessibility="no"
              >
                ·
              </AppText>
              <AppText
                testID="home-freshness"
                variant="subhead"
                tone="tertiary"
                style={{ fontVariant: ["tabular-nums"] }}
              >
                {freshnessText}
              </AppText>
            </View>
          ) : null}
        </View>
        {searchKinds.length > 0 ? (
          <View style={{ marginTop: spacing.md }}>
            <SearchField
              testID="home-search"
              value={searchQuery}
              onChangeText={setSearchQuery}
              placeholder={`Search ${describeSearchKinds(searchKinds)}`}
              accessibilityLabel={`Search ${describeSearchKinds(searchKinds)}`}
            />
          </View>
        ) : null}
      </View>
      {searchActive ? (
        <GlobalSearchResults
          query={searchQuery}
          showIncidents={showIncidents}
          showAlerts={showAlerts}
          showMonitors={showMonitors}
          onOpenIncident={openIncidentFromSearch}
          onOpenAlert={openAlertFromSearch}
          onOpenMonitor={openMonitorFromSearch}
        />
      ) : null}
      {searchActive ? null : ssoBanner}
      <View
        testID="home-columns"
        style={{
          /*
           * Hidden, not unmounted, while a search is up: clearing it brings
           * the overview straight back, scrolled where it was.
           */
          display: searchActive ? "none" : "flex",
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
                <SectionHeader title="On-Call" />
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
