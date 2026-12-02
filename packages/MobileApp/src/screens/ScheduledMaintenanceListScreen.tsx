import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  Pressable,
  RefreshControl,
  SectionList,
  View,
  type SectionListRenderItemInfo,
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
import { getReadableIndicatorColor, rgbToHex, withAlpha } from "../utils/color";
import { matchesSearch } from "../utils/search";
import { toTimestamp } from "../utils/duration";
import {
  describeMaintenanceTiming,
  formatMaintenanceNumber,
  formatMaintenanceWindow,
  getScheduledMaintenancePhase,
  type ProjectScheduledMaintenanceItem,
  type ScheduledMaintenancePhase,
  type ScheduledMaintenanceStateItem,
} from "../api/scheduledMaintenance";
import { useAllProjectScheduledMaintenances } from "../hooks/useScheduledMaintenance";
import { useActiveProject } from "../hooks/useProject";
import { useHaptics } from "../hooks/useHaptics";
import { useNow } from "../hooks/useNow";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import type { MonitorsStackParamList } from "../navigation/types";
import AppText from "../components/AppText";
import EmptyState from "../components/EmptyState";
import ListFilters from "../components/ListFilters";
import ListStatusScroll from "../components/ListStatusScroll";
import QueryErrorNotice from "../components/QueryErrorNotice";
import ScreenIntro from "../components/ScreenIntro";
import SearchField from "../components/SearchField";
import SkeletonCard from "../components/SkeletonCard";
import StatusPill, {
  getToneColors,
  type StatusTone,
} from "../components/StatusPill";

export type MaintenanceListFilter = "all" | "ongoing" | "scheduled" | "ended";

type NavProp = NativeStackNavigationProp<
  MonitorsStackParamList,
  "ScheduledMaintenanceList"
>;

interface MaintenanceSection {
  title: string;
  phase: ScheduledMaintenancePhase;
  count: number;
  data: ProjectScheduledMaintenanceItem[];
}

const PHASE_SECTION_META: Record<
  ScheduledMaintenancePhase,
  { title: string; tone: StatusTone; icon: keyof typeof Ionicons.glyphMap }
> = {
  ongoing: {
    title: "Ongoing",
    tone: "info",
    icon: "construct",
  },
  scheduled: {
    title: "Upcoming",
    tone: "warning",
    icon: "calendar",
  },
  ended: {
    title: "Completed",
    tone: "success",
    icon: "checkmark-circle",
  },
};

function MaintenanceSectionHeader({
  title,
  count,
  phase,
}: {
  title: string;
  count: number;
  phase: ScheduledMaintenancePhase;
}): React.JSX.Element {
  const { theme } = useTheme();
  const meta: {
    title: string;
    tone: StatusTone;
    icon: keyof typeof Ionicons.glyphMap;
  } = PHASE_SECTION_META[phase];
  const tone: { text: string; background: string } = getToneColors(
    theme,
    meta.tone,
  );
  const emphasize: boolean = phase !== "ended";

  return (
    <View
      testID={`maintenance-section-${phase}`}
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
        name={meta.icon}
        size={18}
        color={phase === "ended" ? theme.colors.textTertiary : tone.text}
      />
      <AppText
        accessibilityRole="header"
        variant="headline"
        color={
          emphasize ? theme.colors.textPrimary : theme.colors.textSecondary
        }
        style={{ flexShrink: 1 }}
      >
        {title}
      </AppText>
      <View
        testID={`maintenance-section-${phase}-count`}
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

interface MaintenanceCardProps {
  wrapped: ProjectScheduledMaintenanceItem;
  phase: ScheduledMaintenancePhase;
  showProjectName: boolean;
  now: number;
  onPress: (wrapped: ProjectScheduledMaintenanceItem) => void;
}

function MaintenanceCard({
  wrapped,
  phase,
  showProjectName,
  now,
  onPress,
}: MaintenanceCardProps): React.JSX.Element {
  const { theme } = useTheme();
  const { item, projectName } = wrapped;
  const stateName: string =
    item.currentScheduledMaintenanceState?.name ??
    (phase === "ongoing"
      ? "Ongoing"
      : phase === "ended"
        ? "Completed"
        : "Scheduled");
  const rawStateColor: string = item.currentScheduledMaintenanceState?.color
    ? rgbToHex(item.currentScheduledMaintenanceState.color)
    : phase === "ongoing"
      ? theme.colors.statusInfo
      : phase === "ended"
        ? theme.colors.statusSuccess
        : theme.colors.statusWarning;
  const dotColor: string = getReadableIndicatorColor(
    rawStateColor,
    theme.colors.backgroundElevated,
    theme.dark,
  );
  const numberLabel: string | undefined = formatMaintenanceNumber(item);
  const windowLabel: string | null = formatMaintenanceWindow(
    item.startsAt,
    item.endsAt,
    now,
  );
  const timingLabel: string | undefined = describeMaintenanceTiming(
    phase,
    item.startsAt,
    item.endsAt,
    now,
  );
  const monitors: Array<{ _id: string; name: string }> = item.monitors ?? [];
  const visibleMonitors: Array<{ _id: string; name: string }> = monitors.slice(
    0,
    3,
  );
  const hiddenMonitorCount: number = Math.max(
    0,
    monitors.length - visibleMonitors.length,
  );
  const timingTone: StatusTone =
    phase === "ongoing"
      ? "info"
      : phase === "scheduled"
        ? "neutral"
        : "success";

  const accessibilitySummary: string = [
    `${stateName} maintenance`,
    numberLabel,
    item.title,
    windowLabel,
    timingLabel,
    monitors.length > 0
      ? `${monitors.length} ${monitors.length === 1 ? "monitor" : "monitors"} affected`
      : undefined,
  ]
    .filter(Boolean)
    .join(". ");

  return (
    <Pressable
      testID={`maintenance-card-${item._id}`}
      accessibilityRole="button"
      accessibilityLabel={`${accessibilitySummary}. Tap to view details.`}
      onPress={() => {
        onPress(wrapped);
      }}
      style={({ pressed }: { pressed: boolean }): ViewStyle => {
        return {
          padding: spacing.lg,
          marginBottom: spacing.md,
          borderRadius: radius.lg,
          borderWidth: 1,
          borderColor:
            phase === "ongoing"
              ? withAlpha(theme.colors.statusInfo, theme.dark ? 0.45 : 0.32)
              : theme.colors.borderSubtle,
          backgroundColor: pressed
            ? theme.colors.backgroundTertiary
            : theme.colors.backgroundElevated,
          gap: spacing.sm,
          ...elevation("card", theme.dark),
        };
      }}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: spacing.sm,
        }}
      >
        <View
          style={{
            flex: 1,
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: spacing.xs + 2,
          }}
        >
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: spacing.xs + 1,
              paddingHorizontal: spacing.sm + 2,
              paddingVertical: 3,
              borderRadius: radius.pill,
              backgroundColor: theme.colors.backgroundTertiary,
            }}
          >
            <View
              style={{
                width: 8,
                height: 8,
                borderRadius: 4,
                backgroundColor: dotColor,
                borderWidth: 1,
                borderColor: withAlpha(
                  theme.colors.textPrimary,
                  theme.dark ? 0.16 : 0.1,
                ),
              }}
            />
            <AppText variant="caption" weight="700">
              {stateName}
            </AppText>
          </View>
          {numberLabel ? (
            <AppText
              variant="caption"
              weight="600"
              tone="secondary"
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {numberLabel}
            </AppText>
          ) : null}
          {showProjectName && projectName ? (
            <AppText variant="caption" tone="tertiary" numberOfLines={1}>
              · {projectName}
            </AppText>
          ) : null}
        </View>
        <Ionicons
          name="chevron-forward"
          size={16}
          color={theme.colors.textTertiary}
        />
      </View>

      <AppText variant="headline" numberOfLines={2}>
        {item.title}
      </AppText>

      {windowLabel || timingLabel ? (
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: spacing.xs + 2,
          }}
        >
          {windowLabel ? (
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: spacing.xs + 1,
                flexShrink: 1,
              }}
            >
              <Ionicons
                name="calendar-outline"
                size={14}
                color={theme.colors.textSecondary}
              />
              <AppText
                variant="footnote"
                tone="secondary"
                style={{ flexShrink: 1, fontVariant: ["tabular-nums"] }}
              >
                {windowLabel}
              </AppText>
            </View>
          ) : null}
          {timingLabel ? (
            <StatusPill label={timingLabel} tone={timingTone} size="sm" />
          ) : null}
        </View>
      ) : null}

      {monitors.length > 0 ? (
        <View
          style={{
            flexDirection: "row",
            flexWrap: "wrap",
            alignItems: "center",
            gap: spacing.xs,
            paddingTop: spacing.xs,
            borderTopWidth: 1,
            borderTopColor: theme.colors.borderSubtle,
          }}
        >
          <Ionicons
            name="pulse-outline"
            size={13}
            color={theme.colors.textTertiary}
          />
          {visibleMonitors.map((monitor: { _id: string; name: string }) => {
            return (
              <View
                key={monitor._id}
                style={{
                  paddingHorizontal: spacing.sm,
                  paddingVertical: 2,
                  borderRadius: radius.sm,
                  backgroundColor: theme.colors.backgroundTertiary,
                }}
              >
                <AppText variant="caption" tone="secondary" numberOfLines={1}>
                  {monitor.name}
                </AppText>
              </View>
            );
          })}
          {hiddenMonitorCount > 0 ? (
            <AppText variant="caption" tone="tertiary">
              +{hiddenMonitorCount} more
            </AppText>
          ) : null}
        </View>
      ) : null}
    </Pressable>
  );
}

export default function ScheduledMaintenanceListScreen(): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const navigation: NavProp = useNavigation<NavProp>();
  const route: RouteProp<MonitorsStackParamList, "ScheduledMaintenanceList"> =
    useRoute<RouteProp<MonitorsStackParamList, "ScheduledMaintenanceList">>();
  const { activeProject, projectList } = useActiveProject();
  const { lightImpact } = useHaptics();
  const now: number = useNow();

  const [filter, setFilter] = useState<MaintenanceListFilter>(
    route.params?.initialFilter ?? "all",
  );
  const [search, setSearch] = useState<string>("");
  const [refreshing, setRefreshing] = useState<boolean>(false);

  useEffect((): void => {
    if (route.params?.initialFilter) {
      setFilter(route.params.initialFilter);
      setSearch("");
    }
  }, [route.params?.initialFilter]);

  const {
    items,
    statesByProject,
    isLoading,
    isError,
    isDenied,
    error,
    refetch,
  } = useAllProjectScheduledMaintenances();

  const showProjectName: boolean = !activeProject && projectList.length > 1;

  const { sections, totalVisible } = useMemo(() => {
    const ongoing: ProjectScheduledMaintenanceItem[] = [];
    const scheduled: ProjectScheduledMaintenanceItem[] = [];
    const ended: ProjectScheduledMaintenanceItem[] = [];

    for (const wrapped of items) {
      const states: ScheduledMaintenanceStateItem[] =
        statesByProject[wrapped.projectId] ?? [];
      const phase: ScheduledMaintenancePhase = getScheduledMaintenancePhase(
        wrapped.item,
        states,
        now,
      );

      if (filter !== "all" && phase !== filter) {
        continue;
      }

      const monitorNames: string[] = (wrapped.item.monitors ?? []).map(
        (m: { _id: string; name: string }) => {
          return m.name;
        },
      );
      if (
        !matchesSearch(search, [
          wrapped.item.title,
          wrapped.item._id,
          formatMaintenanceNumber(wrapped.item),
          wrapped.item.currentScheduledMaintenanceState?.name,
          wrapped.projectName,
          ...monitorNames,
        ])
      ) {
        continue;
      }

      if (phase === "ongoing") {
        ongoing.push(wrapped);
      } else if (phase === "scheduled") {
        scheduled.push(wrapped);
      } else {
        ended.push(wrapped);
      }
    }

    // Ongoing: soonest ending first; Upcoming: soonest starting first; Ended: most recent first.
    ongoing.sort(
      (
        a: ProjectScheduledMaintenanceItem,
        b: ProjectScheduledMaintenanceItem,
      ) => {
        return (
          (toTimestamp(a.item.endsAt) ?? Number.MAX_SAFE_INTEGER) -
          (toTimestamp(b.item.endsAt) ?? Number.MAX_SAFE_INTEGER)
        );
      },
    );
    scheduled.sort(
      (
        a: ProjectScheduledMaintenanceItem,
        b: ProjectScheduledMaintenanceItem,
      ) => {
        return (
          (toTimestamp(a.item.startsAt) ?? Number.MAX_SAFE_INTEGER) -
          (toTimestamp(b.item.startsAt) ?? Number.MAX_SAFE_INTEGER)
        );
      },
    );
    ended.sort(
      (
        a: ProjectScheduledMaintenanceItem,
        b: ProjectScheduledMaintenanceItem,
      ) => {
        return (
          (toTimestamp(b.item.endsAt ?? b.item.startsAt) ?? 0) -
          (toTimestamp(a.item.endsAt ?? a.item.startsAt) ?? 0)
        );
      },
    );

    const built: MaintenanceSection[] = [];
    if (ongoing.length > 0) {
      built.push({
        title: PHASE_SECTION_META.ongoing.title,
        phase: "ongoing",
        count: ongoing.length,
        data: ongoing,
      });
    }
    if (scheduled.length > 0) {
      built.push({
        title: PHASE_SECTION_META.scheduled.title,
        phase: "scheduled",
        count: scheduled.length,
        data: scheduled,
      });
    }
    if (ended.length > 0) {
      built.push({
        title: PHASE_SECTION_META.ended.title,
        phase: "ended",
        count: ended.length,
        data: ended,
      });
    }

    return {
      sections: built,
      totalVisible: ongoing.length + scheduled.length + ended.length,
    };
  }, [items, statesByProject, filter, search, now]);

  const onRefresh: () => Promise<void> = useCallback(async () => {
    lightImpact();
    setRefreshing(true);
    try {
      await refetch();
    } finally {
      setRefreshing(false);
    }
  }, [lightImpact, refetch]);

  const handleOpenDetail: (wrapped: ProjectScheduledMaintenanceItem) => void =
    useCallback(
      (wrapped: ProjectScheduledMaintenanceItem) => {
        lightImpact();
        navigation.navigate("ScheduledMaintenanceDetail", {
          maintenanceId: wrapped.item._id,
          projectId: wrapped.projectId,
        });
      },
      [lightImpact, navigation],
    );

  const hasFilters: boolean = search.trim().length > 0 || filter !== "all";
  const resetFilters: () => void = (): void => {
    setSearch("");
    setFilter("all");
  };

  const refreshControl: React.JSX.Element = (
    <RefreshControl
      refreshing={refreshing}
      onRefresh={() => {
        void onRefresh();
      }}
      tintColor={theme.colors.actionPrimary}
      colors={[theme.colors.actionPrimary]}
      progressBackgroundColor={theme.colors.backgroundElevated}
    />
  );

  const listHeader: React.JSX.Element = (
    <View style={{ marginBottom: spacing.sm }}>
      <ScreenIntro
        compact
        title="Scheduled Maintenance"
        description="Ongoing and upcoming maintenance windows."
        style={{ marginBottom: spacing.md }}
      />
      <SearchField
        value={search}
        onChangeText={setSearch}
        placeholder="Search title, monitor, or ID"
        accessibilityLabel="Search scheduled maintenance"
      />
      {isError && items.length > 0 ? (
        <View style={{ marginTop: spacing.md }}>
          <QueryErrorNotice
            message="Could not refresh scheduled maintenance. Showing last loaded results."
            retryLabel="Retry"
            onRetry={onRefresh}
            error={error}
          />
        </View>
      ) : null}
      <ListFilters<MaintenanceListFilter>
        options={[
          {
            key: "all",
            label: "All",
            accessibilityLabel: "All maintenance events",
          },
          {
            key: "ongoing",
            label: "Ongoing",
            accessibilityLabel: "Ongoing maintenance",
          },
          {
            key: "scheduled",
            label: "Upcoming",
            accessibilityLabel: "Upcoming maintenance",
          },
          {
            key: "ended",
            label: "Ended",
            accessibilityLabel: "Completed maintenance",
          },
        ]}
        selected={filter}
        onSelect={(next: MaintenanceListFilter) => {
          lightImpact();
          setFilter(next);
        }}
        resultCount={isLoading || isError ? undefined : totalVisible}
        onReset={hasFilters ? resetFilters : undefined}
      />
    </View>
  );

  const listContentContainerStyle: ViewStyle = {
    paddingHorizontal: spacing.xl,
    paddingTop: spacing.xl,
    ...gutters,
    paddingBottom: bottomPadding,
    flexGrow: 1,
  };

  if (isLoading && items.length === 0) {
    return (
      <ListStatusScroll
        scrollKey="scheduled-maintenance.loading"
        header={listHeader}
        contentContainerStyle={listContentContainerStyle}
        refreshControl={refreshControl}
      >
        <View style={{ gap: spacing.md }}>
          <SkeletonCard />
          <SkeletonCard />
          <SkeletonCard />
        </View>
      </ListStatusScroll>
    );
  }

  if (isDenied) {
    return (
      <ListStatusScroll
        scrollKey="scheduled-maintenance.denied"
        header={listHeader}
        contentContainerStyle={listContentContainerStyle}
        refreshControl={refreshControl}
      >
        <EmptyState
          icon="access"
          title="Maintenance Not Accessible"
          subtitle="Your role does not have permission to view scheduled maintenance events in this project."
        />
      </ListStatusScroll>
    );
  }

  if (isError && items.length === 0) {
    return (
      <ListStatusScroll
        scrollKey="scheduled-maintenance.error"
        header={listHeader}
        contentContainerStyle={listContentContainerStyle}
        refreshControl={refreshControl}
      >
        <EmptyState
          icon="error"
          title="Could Not Load Maintenance"
          subtitle="We could not reach OneUptime to load scheduled maintenance events. Pull down or retry."
          actionLabel="Retry"
          onAction={() => {
            void onRefresh();
          }}
        />
      </ListStatusScroll>
    );
  }

  return (
    <SectionList<ProjectScheduledMaintenanceItem, MaintenanceSection>
      testID="scheduled-maintenance-list"
      style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      contentContainerStyle={listContentContainerStyle}
      sections={sections}
      keyExtractor={(wrapped: ProjectScheduledMaintenanceItem) => {
        return `${wrapped.projectId}-${wrapped.item._id}`;
      }}
      stickySectionHeadersEnabled={false}
      ListHeaderComponent={listHeader}
      refreshControl={refreshControl}
      renderSectionHeader={(info: { section: MaintenanceSection }) => {
        return (
          <MaintenanceSectionHeader
            title={info.section.title}
            count={info.section.count}
            phase={info.section.phase}
          />
        );
      }}
      renderItem={({
        item: wrapped,
        section,
      }: SectionListRenderItemInfo<
        ProjectScheduledMaintenanceItem,
        MaintenanceSection
      >) => {
        return (
          <MaintenanceCard
            wrapped={wrapped}
            phase={section.phase}
            showProjectName={showProjectName}
            now={now}
            onPress={handleOpenDetail}
          />
        );
      }}
      ListEmptyComponent={
        <EmptyState
          icon={hasFilters ? "default" : "success"}
          title={
            hasFilters ? "No Matching Maintenance" : "No Scheduled Maintenance"
          }
          subtitle={
            hasFilters
              ? "No maintenance windows match your current filter or search."
              : "There are no scheduled, ongoing, or completed maintenance events for this project."
          }
          actionLabel={hasFilters ? "Reset Filters" : undefined}
          onAction={hasFilters ? resetFilters : undefined}
        />
      }
    />
  );
}
