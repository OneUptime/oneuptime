import React, {
  useState,
  useCallback,
  useMemo,
  useEffect,
  useRef,
} from "react";
import {
  View,
  Pressable,
  SectionList,
  RefreshControl,
  SectionListRenderItemInfo,
  DefaultSectionT,
  useWindowDimensions,
  type ViewStyle,
} from "react-native";
import { Ionicons } from "@expo/vector-icons";
import {
  useNavigation,
  useRoute,
  type RouteProp,
} from "@react-navigation/native";
import type { NativeStackNavigationProp } from "@react-navigation/native-stack";
import { useTheme } from "../theme";
import { elevation, radius, spacing } from "../theme/tokens";
import { withAlpha } from "../utils/color";
import AppText from "../components/AppText";
import IconBadge from "../components/IconBadge";
import ListFilters from "../components/ListFilters";
import ListSortButton, { type SortOption } from "../components/ListSortButton";
import ListLoadMoreFooter from "../components/ListLoadMoreFooter";
import QueryErrorNotice from "../components/QueryErrorNotice";
import { getToneColors, type StatusTone } from "../components/StatusPill";
import { useScreenPadding } from "../hooks/useScreenPadding";
import {
  useContentGutters,
  usePane,
  type ResolvedPaneLayout,
} from "../layout/WindowLayoutProvider";
import { getHeightClass, type ContentGutters } from "../layout/windowLayout";
import {
  useListPane,
  usePaneScrollRestoration,
  usePaneState,
  type ListPaneState,
  type PaneScrollRestoration,
} from "../navigation/paneState";
import ScreenIntro from "../components/ScreenIntro";
import SearchFilterRow from "../components/filters/SearchFilterRow";
import ActiveFilterBar from "../components/filters/ActiveFilterBar";
import FilterSheet from "../components/filters/FilterSheet";
import {
  useRecordFilterControls,
  type RecordFilterControls,
} from "../hooks/useRecordFilterControls";
import type { FilterFacet, RecordFilters } from "../filters/recordFilters";
import ListStatusScroll from "../components/ListStatusScroll";
import { matchesSearch } from "../utils/search";
import { getMonitorHealth, type MonitorHealth } from "../utils/monitorHealth";
import { DEFAULT_LIST_FETCH_LIMIT } from "../hooks/useAllProjectIncidents";
import { useAllProjectMonitors } from "../hooks/useAllProjectMonitors";
import {
  useScheduledMaintenanceSummary,
  type UseScheduledMaintenanceSummaryResult,
} from "../hooks/useScheduledMaintenance";
import { useHaptics } from "../hooks/useHaptics";
import { useNow } from "../hooks/useNow";
import MonitorCard from "../components/MonitorCard";
import SkeletonCard from "../components/SkeletonCard";
import EmptyState from "../components/EmptyState";
import type { MonitorsStackParamList } from "../navigation/types";
import type { ProjectMonitorItem } from "../api/types";

const PAGE_SIZE: number = 20;
type MonitorFilter = "all" | "issues" | "operational" | "disabled";
type MonitorSort = "issues" | "name";

const MONITOR_SORT_OPTIONS: Array<SortOption<MonitorSort>> = [
  { key: "issues", label: "Issues first" },
  { key: "name", label: "Name A–Z" },
];

type NavProp = NativeStackNavigationProp<
  MonitorsStackParamList,
  "MonitorsList"
>;

interface MonitorSection {
  title: string;
  kind: "issues" | "operational" | "disabled" | "unknown" | "notChecked";
  count: number;
  data: ProjectMonitorItem[];
}

interface MonitorCounts {
  total: number;
  operational: number;
  inoperational: number;
  disabled: number;
  notChecked: number;
}

interface HealthTileProps {
  label: string;
  count: number;
  iconName: keyof typeof Ionicons.glyphMap;
  color: string;
  /** Draw a non-zero count in `color`, for the tile that needs attention. */
  emphasize?: boolean;
  selected?: boolean;
  stacked: boolean;
  onPress: () => void;
}

/*
 * One figure of the fleet summary. Each tile doubles as a direct filter toggle
 * while remaining a single accessibility element ("Has issues: 3") so screen
 * readers hear the count and label together.
 */
function HealthTile({
  label,
  count,
  iconName,
  color,
  emphasize = false,
  selected = false,
  stacked,
  onPress,
}: HealthTileProps): React.JSX.Element {
  const { theme } = useTheme();
  const countColor: string =
    emphasize && count > 0 ? color : theme.colors.textPrimary;

  const countText: React.JSX.Element = (
    <AppText
      variant="title2"
      color={countColor}
      style={{ fontVariant: ["tabular-nums"] }}
    >
      {String(count)}
    </AppText>
  );
  const labelText: React.JSX.Element = (
    <AppText
      variant="footnote"
      tone="secondary"
      numberOfLines={stacked ? undefined : 1}
      style={stacked ? { flex: 1 } : undefined}
    >
      {label}
    </AppText>
  );

  const isEmphasized: boolean = emphasize && count > 0;

  return (
    <Pressable
      testID={`monitor-summary-${label}`}
      accessibilityRole="button"
      accessibilityLabel={`${label}: ${count}`}
      accessibilityHint={
        selected
          ? `Showing ${label.toLowerCase()} monitors. Tap to show all monitors.`
          : `Filter list to ${label.toLowerCase()} monitors`
      }
      accessibilityState={{ selected }}
      aria-pressed={selected}
      onPress={onPress}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          flex: stacked ? undefined : 1,
          flexDirection: stacked ? "row" : "column",
          alignItems: stacked ? "center" : "flex-start",
          gap: stacked ? spacing.md : spacing.xs + 2,
          padding: spacing.md,
          borderRadius: radius.lg,
          overflow: "hidden",
          borderWidth: selected ? 2 : 1,
          borderColor: selected ? color : theme.colors.borderSubtle,
          backgroundColor: selected
            ? withAlpha(color, theme.dark ? 0.16 : 0.08)
            : pressed
              ? theme.colors.backgroundTertiary
              : theme.colors.backgroundElevated,
          ...elevation("card", theme.dark),
        };
      }}
    >
      {selected || isEmphasized ? (
        <View
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            left: 0,
            right: 0,
            height: 2.5,
            backgroundColor: color,
          }}
        />
      ) : null}
      {stacked ? (
        <>
          <IconBadge name={iconName} color={color} size="sm" />
          {labelText}
          {countText}
        </>
      ) : (
        <>
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              width: "100%",
              gap: spacing.xs,
            }}
          >
            <IconBadge name={iconName} color={color} size="sm" />
            {countText}
          </View>
          {labelText}
        </>
      )}
    </Pressable>
  );
}

function MonitorSummary({
  counts,
  selectedFilter,
  onToggleFilter,
}: {
  counts: MonitorCounts;
  selectedFilter: MonitorFilter;
  onToggleFilter: (next: MonitorFilter) => void;
}): React.JSX.Element {
  const { theme } = useTheme();
  const { fontScale } = useWindowDimensions();
  const stacked: boolean = fontScale > 1.3;
  const toggle: (target: Exclude<MonitorFilter, "all">) => void = (
    target: Exclude<MonitorFilter, "all">,
  ): void => {
    onToggleFilter(selectedFilter === target ? "all" : target);
  };
  return (
    <View
      testID="monitor-summary"
      style={{
        flexDirection: stacked ? "column" : "row",
        gap: spacing.sm,
        marginBottom: spacing.md,
      }}
    >
      <HealthTile
        label="Healthy"
        count={counts.operational}
        iconName="checkmark-circle"
        color={theme.colors.statusSuccess}
        selected={selectedFilter === "operational"}
        stacked={stacked}
        onPress={() => {
          toggle("operational");
        }}
      />
      <HealthTile
        label="Has issues"
        count={counts.inoperational}
        iconName="alert-circle"
        color={theme.colors.statusError}
        emphasize
        selected={selectedFilter === "issues"}
        stacked={stacked}
        onPress={() => {
          toggle("issues");
        }}
      />
      <HealthTile
        label="Disabled"
        count={counts.disabled}
        iconName="pause-circle"
        color={theme.colors.textSecondary}
        selected={selectedFilter === "disabled"}
        stacked={stacked}
        onPress={() => {
          toggle("disabled");
        }}
      />
    </View>
  );
}

const sectionTones: Record<MonitorSection["kind"], StatusTone> = {
  issues: "danger",
  unknown: "warning",
  notChecked: "info",
  disabled: "neutral",
  operational: "success",
};

const sectionIcons: Record<
  MonitorSection["kind"],
  keyof typeof Ionicons.glyphMap
> = {
  issues: "alert-circle",
  unknown: "help-circle",
  notChecked: "hourglass",
  disabled: "pause-circle",
  operational: "checkmark-circle",
};

function MonitorSectionHeader({
  title,
  count,
  kind,
}: {
  title: string;
  count: number;
  kind: MonitorSection["kind"];
}): React.JSX.Element {
  const { theme } = useTheme();
  const tone: { text: string; background: string } = getToneColors(
    theme,
    sectionTones[kind],
  );
  /*
   * Sections that need someone keep full-strength titles; the ones that are
   * fine or switched off step back, so the eye lands on trouble first. A
   * monitor nothing checks is neither fine nor switched off.
   */
  const needsAttention: boolean =
    kind === "issues" || kind === "unknown" || kind === "notChecked";
  return (
    <View
      testID={`monitor-section-${kind}`}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: spacing.sm,
        paddingTop: spacing.sm,
        paddingBottom: spacing.md,
        backgroundColor: theme.colors.backgroundPrimary,
      }}
    >
      <Ionicons
        name={sectionIcons[kind]}
        size={18}
        color={kind === "disabled" ? theme.colors.textTertiary : tone.text}
      />
      <AppText
        accessibilityRole="header"
        variant="headline"
        color={
          needsAttention ? theme.colors.textPrimary : theme.colors.textSecondary
        }
        style={{ flexShrink: 1 }}
      >
        {title}
      </AppText>
      <View
        testID={`monitor-section-${kind}-count`}
        style={{
          minWidth: 24,
          alignItems: "center",
          paddingHorizontal: spacing.sm,
          paddingVertical: spacing.xxs,
          borderRadius: radius.pill,
          backgroundColor: tone.background,
        }}
      >
        <AppText
          variant="caption"
          weight="700"
          color={tone.text}
          style={{ fontVariant: ["tabular-nums"] }}
        >
          {String(count)}
        </AppText>
      </View>
    </View>
  );
}

/** A short line of context under a control, with an info glyph beside it. */
function HelperNote({
  children,
  testID,
}: {
  children: string;
  testID?: string;
}): React.JSX.Element {
  const { theme } = useTheme();
  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        alignItems: "flex-start",
        gap: spacing.xs + 2,
        marginTop: spacing.sm,
      }}
    >
      <Ionicons
        name="information-circle-outline"
        size={16}
        color={theme.colors.textTertiary}
        style={{ marginTop: 2 }}
      />
      <AppText variant="footnote" tone="secondary" style={{ flex: 1 }}>
        {children}
      </AppText>
    </View>
  );
}

export default function MonitorsScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const pane: ResolvedPaneLayout = usePane();
  const showTitle: boolean = getHeightClass(pane.height) !== "compact";
  const listPane: ListPaneState = useListPane();
  // Kept in the navigator so a fold or an unfold brings the list back as it was.
  const [search, setSearch] = usePaneState<string>("monitors.search", "");
  const [filter, setFilter] = usePaneState<MonitorFilter>(
    "monitors.filter",
    "all",
  );
  const [sortOrder, setSortOrder] = usePaneState<MonitorSort>(
    "monitors.sort",
    "issues",
  );
  const [serverLimit, setServerLimit] = useState<number>(
    DEFAULT_LIST_FETCH_LIMIT,
  );
  const [refreshing, setRefreshing] = useState(false);
  const navigation: NavProp = useNavigation<NavProp>();
  const route: RouteProp<MonitorsStackParamList, "MonitorsList"> =
    useRoute<RouteProp<MonitorsStackParamList, "MonitorsList">>();

  const [visibleCount, setVisibleCount] = usePaneState<number>(
    "monitors.visible",
    PAGE_SIZE,
  );
  /*
   * Owner, status, type and labels, as the Dashboard filters monitors:
   * asked of the server, so they reach every monitor of the project.
   */
  const recordFilters: RecordFilterControls = useRecordFilterControls(
    "monitors",
    "monitors.recordFilters",
    (): void => {
      setVisibleCount(PAGE_SIZE);
    },
  );
  // The params already applied: seen again after a fold, they must not wipe the search.
  const [appliedParams, setAppliedParams] = usePaneState<
    MonitorsStackParamList["MonitorsList"] | null
  >("monitors.appliedParams", null);
  const listRef: React.RefObject<SectionList<
    ProjectMonitorItem,
    MonitorSection
  > | null> = useRef<SectionList<ProjectMonitorItem, MonitorSection>>(null);
  const scroll: PaneScrollRestoration = usePaneScrollRestoration(
    "monitors.scroll",
    (offsetY: number): void => {
      listRef.current
        ?.getScrollResponder()
        ?.scrollTo({ x: 0, y: offsetY, animated: false });
    },
    { headerTop: spacing.xl },
  );

  useEffect(() => {
    if (route.params === appliedParams || route.params === undefined) {
      return;
    }
    setAppliedParams(route.params);
    if (route.params?.initialFilter) {
      setSearch("");
      // A count on Home opens every monitor it counted, not a filtered few.
      recordFilters.clear();
      setFilter(route.params.initialFilter);
      setVisibleCount(PAGE_SIZE);
    }
  }, [route.params]);

  const {
    items: allMonitors,
    totalCount: serverMonitorTotal,
    hasMore: hasMoreOnServer = false,
    isFetching = false,
    isLoading,
    isError,
    refetch,
  } = useAllProjectMonitors(recordFilters.filters, {
    healthFilter: filter,
    limit: serverLimit,
  });
  const { lightImpact } = useHaptics();
  const maintenanceSummary: UseScheduledMaintenanceSummaryResult =
    useScheduledMaintenanceSummary();
  // When a first result turns overdue, its row says so without a reload.
  const now: number = useNow();
  const lastAllCountsRef: React.MutableRefObject<MonitorCounts | null> =
    useRef<MonitorCounts | null>(null);

  const { monitorSections, counts } = useMemo(() => {
    const issues: ProjectMonitorItem[] = [];
    const operational: ProjectMonitorItem[] = [];
    const disabled: ProjectMonitorItem[] = [];
    const unknown: ProjectMonitorItem[] = [];
    const notChecked: ProjectMonitorItem[] = [];
    let disabledCount: number = 0;
    let inoperationalCount: number = 0;
    let operationalCount: number = 0;
    let notCheckedCount: number = 0;

    for (const wrapped of allMonitors) {
      /*
       * Status names are editable. Only the server's semantic flag
       * establishes health, and a monitor whose monitoring is off is
       * Disabled, never an issue: the status it holds is what its last check
       * saw (utils/monitorHealth, the web's rule). Home's Monitor issues
       * count asks the server for the same monitors. An operational status
       * no check stands behind - nothing has checked the monitor yet, or no
       * probe checks it - is Not checked, never Healthy, as the web's
       * Operational filter leaves it out (issue #8961).
       */
      const health: MonitorHealth = getMonitorHealth(wrapped.item);
      const isDisabled: boolean = health === "disabled";
      const hasIssue: boolean = health === "issue";
      const isHealthy: boolean = health === "healthy";
      const isNotChecked: boolean = health === "notChecked";
      if (isDisabled) {
        disabledCount++;
      }
      if (hasIssue) {
        inoperationalCount++;
      }
      if (isHealthy) {
        operationalCount++;
      }
      if (isNotChecked) {
        notCheckedCount++;
      }

      if (
        !matchesSearch(search, [
          wrapped.item.name,
          wrapped.item._id,
          wrapped.item.monitorType,
          wrapped.item.description,
          wrapped.item.currentMonitorStatus?.name,
          wrapped.projectName,
        ])
      ) {
        continue;
      }
      if (
        (filter === "issues" && !hasIssue) ||
        (filter === "operational" && !isHealthy) ||
        (filter === "disabled" && !isDisabled)
      ) {
        continue;
      }

      if (isDisabled) {
        disabled.push(wrapped);
      } else if (hasIssue) {
        issues.push(wrapped);
      } else if (isHealthy) {
        operational.push(wrapped);
      } else if (isNotChecked) {
        notChecked.push(wrapped);
      } else {
        unknown.push(wrapped);
      }
    }

    const sortItems: (list: ProjectMonitorItem[]) => ProjectMonitorItem[] = (
      list: ProjectMonitorItem[],
    ): ProjectMonitorItem[] => {
      if (sortOrder !== "name") {
        return list;
      }
      return [...list].sort(
        (a: ProjectMonitorItem, b: ProjectMonitorItem): number => {
          return a.item.name.localeCompare(b.item.name);
        },
      );
    };

    const sections: MonitorSection[] = [];
    if (issues.length > 0) {
      sections.push({
        title: "Issues",
        kind: "issues",
        count: issues.length,
        data: sortItems(issues).slice(0, visibleCount),
      });
    }
    if (unknown.length > 0) {
      sections.push({
        title: "Status unknown",
        kind: "unknown",
        count: unknown.length,
        data: sortItems(unknown).slice(0, visibleCount),
      });
    }
    if (notChecked.length > 0) {
      sections.push({
        title: "Not checked",
        kind: "notChecked",
        count: notChecked.length,
        data: sortItems(notChecked).slice(0, visibleCount),
      });
    }
    if (disabled.length > 0) {
      sections.push({
        title: "Disabled monitors",
        kind: "disabled",
        count: disabled.length,
        data: sortItems(disabled).slice(0, visibleCount),
      });
    }
    if (operational.length > 0) {
      sections.push({
        title: "Healthy",
        kind: "operational",
        count: operational.length,
        data: sortItems(operational).slice(0, visibleCount),
      });
    }
    return {
      monitorSections: sections,
      counts: {
        total: allMonitors.length,
        operational: operationalCount,
        inoperational: inoperationalCount,
        disabled: disabledCount,
        notChecked: notCheckedCount,
      },
    };
  }, [allMonitors, visibleCount, search, filter, sortOrder]);

  useEffect((): void => {
    if (filter === "all" && !isLoading && !isError && allMonitors.length > 0) {
      lastAllCountsRef.current = counts;
    }
  }, [filter, isLoading, isError, allMonitors.length, counts]);

  const summaryCounts: MonitorCounts = useMemo((): MonitorCounts => {
    if (filter === "all" || !lastAllCountsRef.current) {
      return counts;
    }
    return {
      ...lastAllCountsRef.current,
      ...(filter === "issues" ? { inoperational: counts.inoperational } : {}),
      ...(filter === "operational" ? { operational: counts.operational } : {}),
      ...(filter === "disabled" ? { disabled: counts.disabled } : {}),
    };
  }, [filter, counts]);

  const totalCount: number = allMonitors.length;

  const onRefresh: () => Promise<void> = useCallback(async () => {
    lightImpact();
    setVisibleCount(PAGE_SIZE);
    setRefreshing(true);
    try {
      await Promise.all([refetch(), maintenanceSummary.refetch()]);
    } finally {
      setRefreshing(false);
    }
  }, [refetch, maintenanceSummary, lightImpact]);

  const loadMore: () => void = useCallback(() => {
    if (visibleCount < totalCount) {
      setVisibleCount((prev: number) => {
        return prev + PAGE_SIZE;
      });
    }
  }, [visibleCount, totalCount]);

  const handlePress: (wrapped: ProjectMonitorItem) => void = useCallback(
    (wrapped: ProjectMonitorItem) => {
      navigation.navigate("MonitorDetail", {
        monitorId: wrapped.item._id,
        projectId: wrapped.projectId,
      });
    },
    [navigation],
  );

  const hasFilters: boolean =
    search.trim().length > 0 || filter !== "all" || recordFilters.hasActive;
  const resetFilters: () => void = () => {
    setSearch("");
    setFilter("all");
    recordFilters.clear();
    setVisibleCount(PAGE_SIZE);
    setServerLimit(DEFAULT_LIST_FETCH_LIMIT);
  };

  const showError: boolean = isError && allMonitors.length === 0;
  const showRefreshErrorNotice: boolean = isError && allMonitors.length > 0;
  const effectiveServerTotal: number = serverMonitorTotal ?? allMonitors.length;
  const visibleResultCount: number = monitorSections.reduce(
    (total: number, section: MonitorSection) => {
      return total + section.count;
    },
    0,
  );
  const resultCountLabel: string | undefined =
    isLoading || showError
      ? undefined
      : search.trim().length === 0 && hasMoreOnServer
        ? `Showing ${visibleResultCount} of ${effectiveServerTotal}`
        : undefined;

  const refreshControl: React.JSX.Element = (
    <RefreshControl
      refreshing={refreshing}
      onRefresh={onRefresh}
      tintColor={theme.colors.actionPrimary}
      colors={[theme.colors.actionPrimary]}
      progressBackgroundColor={theme.colors.backgroundElevated}
    />
  );

  const maintenanceButton: React.JSX.Element | null =
    maintenanceSummary.isAvailable ? (
      <Pressable
        testID="monitors-maintenance-button"
        accessibilityRole="button"
        accessibilityLabel={
          maintenanceSummary.totalActiveCount > 0
            ? `Scheduled Maintenance, ${maintenanceSummary.totalActiveCount} active or upcoming`
            : "Scheduled Maintenance"
        }
        accessibilityHint="Opens ongoing and upcoming maintenance windows"
        onPress={() => {
          lightImpact();
          navigation.navigate("ScheduledMaintenanceList", {
            initialFilter: "all",
          });
        }}
        style={({ pressed }: { pressed: boolean }): ViewStyle => {
          return {
            flexDirection: "row",
            alignItems: "center",
            gap: spacing.xs + 2,
            minHeight: 44,
            paddingHorizontal: spacing.md,
            paddingVertical: spacing.xs + 2,
            borderRadius: radius.pill,
            borderWidth: 1,
            borderColor:
              maintenanceSummary.ongoingCount > 0
                ? withAlpha(theme.colors.statusInfo, theme.dark ? 0.55 : 0.4)
                : theme.colors.borderSubtle,
            backgroundColor: pressed
              ? theme.colors.backgroundTertiary
              : maintenanceSummary.ongoingCount > 0
                ? withAlpha(theme.colors.statusInfo, theme.dark ? 0.16 : 0.08)
                : theme.colors.backgroundElevated,
          };
        }}
      >
        <Ionicons
          name="calendar-outline"
          size={16}
          color={theme.colors.statusInfo}
        />
        <AppText variant="subhead" weight="600">
          Maintenance
        </AppText>
        {maintenanceSummary.totalActiveCount > 0 ? (
          <View
            testID="monitors-maintenance-badge"
            style={{
              minWidth: 20,
              paddingHorizontal: 6,
              paddingVertical: 1,
              borderRadius: radius.pill,
              backgroundColor: theme.colors.statusInfo,
              alignItems: "center",
            }}
          >
            <AppText
              variant="caption"
              weight="700"
              color={theme.colors.textInverse}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {String(maintenanceSummary.totalActiveCount)}
            </AppText>
          </View>
        ) : null}
      </Pressable>
    ) : null;

  const listHeader: React.JSX.Element = (
    <View style={{ marginBottom: spacing.sm }}>
      {showTitle ? (
        <ScreenIntro
          compact
          title="Monitors"
          action={maintenanceButton}
          style={{ marginBottom: spacing.md }}
        />
      ) : maintenanceButton ? (
        <View
          style={{
            flexDirection: "row",
            justifyContent: "flex-end",
            marginBottom: spacing.sm,
          }}
        >
          {maintenanceButton}
        </View>
      ) : null}
      {(totalCount > 0 || Boolean(lastAllCountsRef.current)) &&
      !isLoading &&
      !isError ? (
        <MonitorSummary
          counts={summaryCounts}
          selectedFilter={filter}
          onToggleFilter={(next: MonitorFilter) => {
            lightImpact();
            setFilter(next);
            setVisibleCount(PAGE_SIZE);
            setServerLimit(DEFAULT_LIST_FETCH_LIMIT);
          }}
        />
      ) : null}
      <SearchFilterRow
        search={search}
        onSearch={(value: string) => {
          setSearch(value);
          setVisibleCount(PAGE_SIZE);
        }}
        placeholder="Search name or ID"
        searchAccessibilityLabel="Search monitors"
        noun="monitors"
        filterCount={recordFilters.activeCount}
        onOpenFilters={(): void => {
          recordFilters.open();
        }}
      />
      {hasMoreOnServer || allMonitors.length >= 100 ? (
        <HelperNote testID="monitor-search-cap">
          {hasMoreOnServer
            ? recordFilters.hasActive
              ? `Showing ${allMonitors.length} of ${effectiveServerTotal} monitors that match your filters.`
              : `Showing ${allMonitors.length} of ${effectiveServerTotal} monitors.`
            : recordFilters.hasActive
              ? "Showing the 100 newest monitors that match your filters."
              : "Search covers the 100 most recent monitors."}
        </HelperNote>
      ) : null}
      {showRefreshErrorNotice ? (
        <View style={{ marginTop: spacing.md }}>
          <QueryErrorNotice
            message="Could not refresh monitors. Showing last loaded results."
            retryLabel="Retry"
            onRetry={onRefresh}
          />
        </View>
      ) : null}
      <ListFilters
        options={[
          { key: "all", label: "All", accessibilityLabel: "All monitors" },
          { key: "issues", label: "Issues", accessibilityLabel: "Has issues" },
          {
            key: "operational",
            label: "Healthy",
            accessibilityLabel: "Healthy",
          },
          {
            key: "disabled",
            label: "Disabled",
            accessibilityLabel: "Disabled only",
          },
        ]}
        selected={filter}
        onSelect={(value: MonitorFilter) => {
          setFilter(value);
          setVisibleCount(PAGE_SIZE);
          setServerLimit(DEFAULT_LIST_FETCH_LIMIT);
        }}
        resultCount={isLoading || isError ? undefined : visibleResultCount}
        resultCountLabel={isLoading || isError ? undefined : resultCountLabel}
        trailing={
          !isLoading && !showError ? (
            <ListSortButton<MonitorSort>
              options={MONITOR_SORT_OPTIONS}
              selected={sortOrder}
              onSelect={setSortOrder}
            />
          ) : undefined
        }
        onReset={hasFilters ? resetFilters : undefined}
      >
        <ActiveFilterBar
          items={recordFilters.items}
          onOpen={(facet: FilterFacet): void => {
            recordFilters.open(facet);
          }}
          onRemove={(facet: FilterFacet): void => {
            recordFilters.remove(facet);
          }}
        />
      </ListFilters>
      {/*
       * Where a disabled monitor went, said only when there is one: its
       * last status may have been Offline, and it is no issue now.
       */}
      {filter === "issues" && summaryCounts.disabled > 0 ? (
        <HelperNote testID="monitor-issues-note">
          Monitors with monitoring turned off are listed under Disabled.
        </HelperNote>
      ) : null}
      {/*
       * Where a monitor nothing has checked yet went, said only when there
       * is one: its status reads Operational, and no check stands behind it.
       */}
      {filter === "operational" && summaryCounts.notChecked > 0 ? (
        <HelperNote testID="monitor-healthy-note">
          Monitors that are not checked are listed under All.
        </HelperNote>
      ) : null}
    </View>
  );

  const filterSheet: React.JSX.Element = (
    <FilterSheet
      visible={recordFilters.sheetVisible}
      list="monitors"
      noun="monitors"
      value={recordFilters.filters}
      options={recordFilters.options}
      canFilterByMe={recordFilters.canFilterByMe}
      focusFacet={recordFilters.focusFacet}
      onApply={(next: RecordFilters): void => {
        /*
         * Picking statuses in the sheet is the more exact question: the
         * health chip goes back to All, so the two never contradict each
         * other into an empty list.
         */
        if (recordFilters.apply(next).picksStates) {
          setFilter("all");
        }
      }}
      onClose={recordFilters.close}
    />
  );

  const scrollContentStyle: {
    padding: number;
    paddingBottom: number;
    paddingLeft: number;
    paddingRight: number;
    flexGrow: number;
  } = {
    padding: spacing.xl,
    paddingBottom: bottomPadding,
    ...gutters,
    flexGrow: 1,
  };

  if (isLoading && allMonitors.length === 0) {
    return (
      <View
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      >
        <ListStatusScroll
          scrollKey="monitors.scroll.status"
          header={listHeader}
          testID="monitor-list-loading"
          contentContainerStyle={scrollContentStyle}
          refreshControl={refreshControl}
        >
          <View style={{ marginTop: spacing.sm }}>
            <SkeletonCard />
            <SkeletonCard />
            <SkeletonCard />
          </View>
        </ListStatusScroll>
        {filterSheet}
      </View>
    );
  }

  if (showError) {
    return (
      <View
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      >
        <ListStatusScroll
          scrollKey="monitors.scroll.status"
          header={listHeader}
          testID="monitor-list-error"
          contentContainerStyle={scrollContentStyle}
          refreshControl={refreshControl}
        >
          <EmptyState
            title="Something went wrong"
            subtitle="Failed to load monitors. Pull to refresh or try again."
            icon="error"
            actionLabel="Retry"
            onAction={() => {
              return refetch();
            }}
          />
        </ListStatusScroll>
        {filterSheet}
      </View>
    );
  }

  return (
    <View style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}>
      <SectionList
        ref={listRef}
        sections={monitorSections}
        style={{ flex: 1 }}
        onScroll={scroll.onScroll}
        onContentSizeChange={scroll.onContentSizeChange}
        scrollEventThrottle={scroll.scrollEventThrottle}
        contentInsetAdjustmentBehavior="automatic"
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="on-drag"
        testID="monitor-list"
        keyExtractor={(wrapped: ProjectMonitorItem) => {
          return `${wrapped.projectId}-${wrapped.item._id}`;
        }}
        contentContainerStyle={scrollContentStyle}
        ListHeaderComponent={
          <View onLayout={scroll.onHeaderLayout}>{listHeader}</View>
        }
        renderSectionHeader={(params: {
          section: DefaultSectionT & MonitorSection;
        }) => {
          return (
            <MonitorSectionHeader
              title={params.section.title}
              count={params.section.count}
              kind={params.section.kind}
            />
          );
        }}
        renderSectionFooter={() => {
          return <View style={{ height: spacing.md }} />;
        }}
        renderItem={({
          item: wrapped,
          section,
        }: SectionListRenderItemInfo<
          ProjectMonitorItem,
          DefaultSectionT & MonitorSection
        >) => {
          const isOperational: boolean = section.kind === "operational";
          return (
            <MonitorCard
              monitor={wrapped.item}
              now={new Date(now)}
              muted={isOperational}
              selected={listPane.isOpen("MonitorDetail", {
                monitorId: wrapped.item._id,
                projectId: wrapped.projectId,
              })}
              showChevron={!listPane.besideDetail}
              onPress={() => {
                return handlePress(wrapped);
              }}
            />
          );
        }}
        ListEmptyComponent={
          <EmptyState
            title={hasFilters ? "No matching monitors" : "No monitors"}
            subtitle={
              hasFilters
                ? "Try another search or clear your filters to see more."
                : "Monitors in this project will appear here."
            }
            actionLabel={hasFilters ? "Clear filters" : undefined}
            onAction={hasFilters ? resetFilters : undefined}
            icon="monitors"
          />
        }
        ListFooterComponent={
          hasMoreOnServer ? (
            <ListLoadMoreFooter
              loadedCount={allMonitors.length}
              totalCount={effectiveServerTotal}
              isLoadingMore={isFetching}
              noun="monitors"
              onLoadMore={() => {
                setServerLimit((prev: number) => {
                  return prev + DEFAULT_LIST_FETCH_LIMIT;
                });
                setVisibleCount((prev: number) => {
                  return prev + DEFAULT_LIST_FETCH_LIMIT;
                });
              }}
            />
          ) : null
        }
        stickySectionHeadersEnabled={false}
        refreshControl={refreshControl}
        onEndReached={loadMore}
        onEndReachedThreshold={0.5}
      />
      {filterSheet}
    </View>
  );
}
