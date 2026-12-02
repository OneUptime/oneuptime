import React, {
  useState,
  useCallback,
  useMemo,
  useEffect,
  useRef,
} from "react";
import {
  View,
  SectionList,
  RefreshControl,
  Text,
  Alert,
  SectionListRenderItemInfo,
  DefaultSectionT,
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
import { spacing, typography } from "../theme/tokens";
import ListFilters from "../components/ListFilters";
import QueryErrorNotice from "../components/QueryErrorNotice";
import { useScreenPadding } from "../hooks/useScreenPadding";
import { useContentGutters } from "../layout/WindowLayoutProvider";
import type { ContentGutters } from "../layout/windowLayout";
import {
  useListPane,
  usePaneScrollRestoration,
  usePaneState,
  type ListPaneState,
  type PaneScrollRestoration,
} from "../navigation/paneState";
import ScreenIntro from "../components/ScreenIntro";
import GradientButton from "../components/GradientButton";
import SearchFilterRow from "../components/filters/SearchFilterRow";
import ActiveFilterBar from "../components/filters/ActiveFilterBar";
import FilterSheet from "../components/filters/FilterSheet";
import {
  useRecordFilterControls,
  type RecordFilterControls,
} from "../hooks/useRecordFilterControls";
import type {
  FilterFacet,
  FilterableList,
  RecordFilters,
} from "../filters/recordFilters";
import ListStatusScroll from "../components/ListStatusScroll";
import { matchesSearch } from "../utils/search";
import { getResolvedStateIds } from "../utils/resolvedState";
import {
  getAcknowledgedState,
  isAcknowledgedById,
} from "../utils/acknowledgedState";
import { useAllProjectIncidents } from "../hooks/useAllProjectIncidents";
import { useAllProjectIncidentEpisodes } from "../hooks/useAllProjectIncidentEpisodes";
import { useAllProjectIncidentStates } from "../hooks/useAllProjectIncidentStates";
import { changeIncidentState } from "../api/incidents";
import {
  executeOrQueueMutation,
  type ExecuteOrQueueResult,
} from "../api/offlineMutationQueue";
import { useHaptics } from "../hooks/useHaptics";
import { useToast } from "../components/Toast";
import IncidentCard from "../components/IncidentCard";
import EpisodeCard from "../components/EpisodeCard";
import SwipeableCard from "../components/SwipeableCard";
import SkeletonCard from "../components/SkeletonCard";
import EmptyState from "../components/EmptyState";
import type { IncidentsStackParamList } from "../navigation/types";
import type {
  IncidentState,
  ProjectIncidentItem,
  ProjectIncidentEpisodeItem,
} from "../api/types";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import {
  ListSectionHeader,
  ViewSwitch,
  type ViewOption,
} from "../components/ResponseListControls";

const PAGE_SIZE: number = 20;

type Segment = "incidents" | "episodes";
type StateFilter = "all" | "active" | "resolved";

type NavProp = NativeStackNavigationProp<
  IncidentsStackParamList,
  "IncidentsList"
>;

interface IncidentSection {
  title: string;
  isActive: boolean;
  count: number;
  data: ProjectIncidentItem[];
}

interface EpisodeSection {
  title: string;
  isActive: boolean;
  count: number;
  data: ProjectIncidentEpisodeItem[];
}

const VIEW_OPTIONS: Array<ViewOption<Segment>> = [
  {
    key: "incidents",
    label: "Incidents",
    icon: "list-outline",
    accessibilityHint: "Show individual incidents",
  },
  {
    key: "episodes",
    label: "Episodes",
    icon: "layers-outline",
    accessibilityHint: "Show related incidents grouped into episodes",
  },
];

const INCIDENTS_DESCRIPTION: string = "Each incident, listed on its own.";
const EPISODES_DESCRIPTION: string =
  "Related incidents, grouped into episodes.";

interface IncidentsScreenProps {
  embedded?: boolean;
}

export default function IncidentsScreen({
  embedded = false,
}: IncidentsScreenProps = {}): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const listPane: ListPaneState = useListPane();
  /*
   * The list's view state lives in the navigator (paneState.tsx), so a fold
   * or an unfold - which draws this list afresh in another pane - brings back
   * the same search, filter, segment and scroll position.
   */
  const [search, setSearch] = usePaneState<string>("incidents.search", "");
  const [stateFilter, setStateFilter] = usePaneState<StateFilter>(
    "incidents.filter",
    "all",
  );
  const [refreshing, setRefreshing] = useState(false);
  const navigation: NavProp = useNavigation<NavProp>();
  const route: RouteProp<IncidentsStackParamList, "IncidentsList"> =
    useRoute<RouteProp<IncidentsStackParamList, "IncidentsList">>();

  const [segment, setSegment] = usePaneState<Segment>(
    "incidents.segment",
    "incidents",
  );
  const [visibleCount, setVisibleCount] = usePaneState<number>(
    "incidents.visible",
    PAGE_SIZE,
  );
  const [visibleEpisodeCount, setVisibleEpisodeCount] = usePaneState<number>(
    "incidents.visibleEpisodes",
    PAGE_SIZE,
  );
  /*
   * Owner, state, severity, labels and monitors, as the Dashboard filters
   * incidents: asked of the server, so they reach every incident of the project.
   * One set for the screen, so "Owner: You" stays on from incidents to episodes.
   */
  const filterList: FilterableList =
    segment === "incidents" ? "incidents" : "incidentEpisodes";
  const recordFilters: RecordFilterControls = useRecordFilterControls(
    filterList,
    "incidents.recordFilters",
    (): void => {
      setVisibleCount(PAGE_SIZE);
      setVisibleEpisodeCount(PAGE_SIZE);
    },
  );
  /*
   * The params this list last applied. Drawn afresh after a fold, the list
   * sees the same params again; they were applied already, and applying them
   * twice would wipe the search typed since.
   */
  const [appliedParams, setAppliedParams] = usePaneState<
    IncidentsStackParamList["IncidentsList"] | null
  >("incidents.appliedParams", null);
  const incidentListRef: React.RefObject<SectionList<
    ProjectIncidentItem,
    IncidentSection
  > | null> = useRef<SectionList<ProjectIncidentItem, IncidentSection>>(null);
  const episodeListRef: React.RefObject<SectionList<
    ProjectIncidentEpisodeItem,
    EpisodeSection
  > | null> =
    useRef<SectionList<ProjectIncidentEpisodeItem, EpisodeSection>>(null);
  const incidentScroll: PaneScrollRestoration = usePaneScrollRestoration(
    "incidents.scroll.incidents",
    (offsetY: number): void => {
      incidentListRef.current
        ?.getScrollResponder()
        ?.scrollTo({ x: 0, y: offsetY, animated: false });
    },
    { headerTop: spacing.xl },
  );
  const episodeScroll: PaneScrollRestoration = usePaneScrollRestoration(
    "incidents.scroll.episodes",
    (offsetY: number): void => {
      episodeListRef.current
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
    if (route.params?.initialSegment || route.params?.initialFilter) {
      setSearch("");
      // A count on Home opens every record it counted, not a filtered few.
      recordFilters.clear();
    }
    if (
      route.params?.initialSegment === "incidents" ||
      route.params?.initialSegment === "episodes"
    ) {
      setSegment(route.params.initialSegment);
      setVisibleCount(PAGE_SIZE);
      setVisibleEpisodeCount(PAGE_SIZE);
    }
    if (route.params?.initialFilter) {
      setStateFilter(route.params.initialFilter);
      setVisibleCount(PAGE_SIZE);
      setVisibleEpisodeCount(PAGE_SIZE);
    }
  }, [route.params]);

  const {
    items: allIncidents,
    isLoading,
    isError,
    refetch,
  } = useAllProjectIncidents(recordFilters.filters);
  const {
    statesMap,
    isLoading: statesLoading,
    isError: statesError,
  } = useAllProjectIncidentStates();
  const {
    items: allEpisodes,
    isLoading: episodesLoading,
    isError: episodesError,
    refetch: refetchEpisodes,
  } = useAllProjectIncidentEpisodes(recordFilters.filters);
  const { successFeedback, errorFeedback, lightImpact } = useHaptics();
  const { showToast } = useToast();
  const queryClient: QueryClient = useQueryClient();

  /*
   * Per project, the states a record counts as resolved in: the project's
   * resolved state and any state placed after it (utils/resolvedState).
   */
  const resolvedStateIds: Set<string> = useMemo(() => {
    const ids: Set<string> = new Set();
    statesMap.forEach((states: IncidentState[]) => {
      getResolvedStateIds(states).forEach((stateId: string) => {
        ids.add(stateId);
      });
    });
    return ids;
  }, [statesMap]);

  const filteredIncidents: ProjectIncidentItem[] = useMemo(() => {
    return allIncidents.filter((wrapped: ProjectIncidentItem) => {
      return matchesSearch(search, [
        wrapped.item.title,
        wrapped.item._id,
        wrapped.item.incidentNumber,
        wrapped.item.incidentNumberWithPrefix,
        wrapped.projectName,
      ]);
    });
  }, [allIncidents, search]);

  const filteredEpisodes: ProjectIncidentEpisodeItem[] = useMemo(() => {
    return allEpisodes.filter((wrapped: ProjectIncidentEpisodeItem) => {
      return matchesSearch(search, [
        wrapped.item.title,
        wrapped.item._id,
        wrapped.item.episodeNumber,
        wrapped.item.episodeNumberWithPrefix,
        wrapped.projectName,
      ]);
    });
  }, [allEpisodes, search]);

  const incidentSections: IncidentSection[] = useMemo(() => {
    const active: ProjectIncidentItem[] = [];
    const resolved: ProjectIncidentItem[] = [];
    for (const wrapped of filteredIncidents) {
      const stateId: string | undefined =
        wrapped.item.currentIncidentState?._id;
      if (stateId && resolvedStateIds.has(stateId)) {
        resolved.push(wrapped);
      } else {
        active.push(wrapped);
      }
    }
    const sections: IncidentSection[] = [];
    if (active.length > 0 && stateFilter !== "resolved") {
      sections.push({
        title: "Active",
        isActive: true,
        count: active.length,
        data: active.slice(0, visibleCount),
      });
    }
    if (resolved.length > 0 && stateFilter !== "active") {
      sections.push({
        title: "Resolved",
        isActive: false,
        count: resolved.length,
        data: resolved.slice(0, visibleCount),
      });
    }
    return sections;
  }, [filteredIncidents, resolvedStateIds, visibleCount, stateFilter]);

  const episodeSections: EpisodeSection[] = useMemo(() => {
    const active: ProjectIncidentEpisodeItem[] = [];
    const resolved: ProjectIncidentEpisodeItem[] = [];
    for (const wrapped of filteredEpisodes) {
      const stateId: string | undefined =
        wrapped.item.currentIncidentState?._id;
      if (stateId && resolvedStateIds.has(stateId)) {
        resolved.push(wrapped);
      } else {
        active.push(wrapped);
      }
    }
    const sections: EpisodeSection[] = [];
    if (active.length > 0 && stateFilter !== "resolved") {
      sections.push({
        title: "Active",
        isActive: true,
        count: active.length,
        data: active.slice(0, visibleEpisodeCount),
      });
    }
    if (resolved.length > 0 && stateFilter !== "active") {
      sections.push({
        title: "Resolved",
        isActive: false,
        count: resolved.length,
        data: resolved.slice(0, visibleEpisodeCount),
      });
    }
    return sections;
  }, [filteredEpisodes, resolvedStateIds, visibleEpisodeCount, stateFilter]);

  const totalIncidentCount: number = filteredIncidents.length;
  const totalEpisodeCount: number = filteredEpisodes.length;

  const onRefresh: () => Promise<void> = useCallback(async () => {
    lightImpact();
    setRefreshing(true);
    try {
      if (segment === "incidents") {
        setVisibleCount(PAGE_SIZE);
        await Promise.all([
          refetch(),
          queryClient.refetchQueries({
            queryKey: ["incident-states"],
            type: "active",
          }),
        ]);
      } else {
        setVisibleEpisodeCount(PAGE_SIZE);
        await Promise.all([
          refetchEpisodes(),
          queryClient.refetchQueries({
            queryKey: ["incident-states"],
            type: "active",
          }),
        ]);
      }
    } finally {
      setRefreshing(false);
    }
  }, [refetch, refetchEpisodes, lightImpact, segment, queryClient]);

  const loadMore: () => void = useCallback(() => {
    if (segment === "incidents") {
      if (visibleCount < totalIncidentCount) {
        setVisibleCount((prev: number) => {
          return prev + PAGE_SIZE;
        });
      }
    } else if (visibleEpisodeCount < totalEpisodeCount) {
      setVisibleEpisodeCount((prev: number) => {
        return prev + PAGE_SIZE;
      });
    }
  }, [
    segment,
    visibleCount,
    totalIncidentCount,
    visibleEpisodeCount,
    totalEpisodeCount,
  ]);

  const handlePress: (wrapped: ProjectIncidentItem) => void = useCallback(
    (wrapped: ProjectIncidentItem) => {
      navigation.navigate("IncidentDetail", {
        incidentId: wrapped.item._id,
        projectId: wrapped.projectId,
      });
    },
    [navigation],
  );

  const handleEpisodePress: (wrapped: ProjectIncidentEpisodeItem) => void =
    useCallback(
      (wrapped: ProjectIncidentEpisodeItem) => {
        navigation.navigate("IncidentEpisodeDetail", {
          episodeId: wrapped.item._id,
          projectId: wrapped.projectId,
        });
      },
      [navigation],
    );

  const handleAcknowledge: (wrapped: ProjectIncidentItem) => Promise<void> =
    useCallback(
      async (wrapped: ProjectIncidentItem) => {
        const projectStates: IncidentState[] | undefined = statesMap.get(
          wrapped.projectId,
        );
        // Where Acknowledge moves it: the project's acknowledged state.
        const acknowledgeState: IncidentState | undefined =
          getAcknowledgedState(projectStates);
        if (!acknowledgeState) {
          return;
        }
        try {
          const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
            {
              type: "incident-state-change",
              projectId: wrapped.projectId,
              incidentId: wrapped.item._id,
              incidentStateId: acknowledgeState._id,
              stateName: acknowledgeState.name,
            },
            () => {
              return changeIncidentState(
                wrapped.projectId,
                wrapped.item._id,
                acknowledgeState._id,
              );
            },
          );
          await successFeedback();
          if (outcome.status === "completed") {
            await refetch();
            await queryClient.invalidateQueries({ queryKey: ["incidents"] });
            showToast({
              message: "Incident acknowledged",
              tone: "success",
            });
          } else {
            showToast({
              message: "Queued — will sync when online",
              tone: "warning",
            });
          }
        } catch {
          await errorFeedback();
          /*
           * A buzz is not a report. The swipe leaves no trace once the row
           * springs back, so a responder who acknowledged from a pocket, or
           * who simply did not register the haptic, cannot tell an
           * acknowledge that reached the server from one that never left the
           * handset - and the escalation policy goes on paging somebody who
           * believes they have already taken it. The detail screens say so out
           * loud for exactly this failure; the list has to as well. The haptic
           * stays: it is the faster of the two signals for anyone who does
           * feel it.
           */
          Alert.alert(
            "Error",
            "Failed to acknowledge this incident. It is still unacknowledged.",
          );
        }
      },
      [
        statesMap,
        successFeedback,
        errorFeedback,
        refetch,
        queryClient,
        showToast,
      ],
    );

  const showLoading: boolean =
    statesLoading ||
    (segment === "incidents"
      ? isLoading && allIncidents.length === 0
      : episodesLoading && allEpisodes.length === 0);

  const hasStateMetadata: boolean =
    statesMap.size > 0 &&
    (segment === "incidents" ? allIncidents : allEpisodes).every(
      (wrapped: { projectId: string }) => {
        return statesMap.has(wrapped.projectId);
      },
    );
  const showError: boolean =
    (statesError && !hasStateMetadata) ||
    (segment === "incidents" ? isError : episodesError);

  const hasFilters: boolean =
    search.trim().length > 0 ||
    stateFilter !== "all" ||
    recordFilters.hasActive;
  const resetFilters: () => void = () => {
    setSearch("");
    setStateFilter("all");
    recordFilters.clear();
    setVisibleCount(PAGE_SIZE);
    setVisibleEpisodeCount(PAGE_SIZE);
  };
  const viewDescription: string =
    segment === "incidents" ? INCIDENTS_DESCRIPTION : EPISODES_DESCRIPTION;
  const listHeader: React.JSX.Element = (
    <View style={{ marginBottom: spacing.xs }}>
      {!embedded ? (
        <ScreenIntro
          title="Incidents"
          description="One place to understand what needs your response."
          action={
            <GradientButton
              testID="declare-incident-button"
              label="Declare"
              accessibilityLabel="Declare incident"
              icon="add"
              variant="tonal"
              size="sm"
              onPress={(): void => {
                navigation.navigate("CreateIncident");
              }}
            />
          }
        />
      ) : null}
      <ViewSwitch<Segment>
        options={VIEW_OPTIONS}
        selected={segment}
        onSelect={(next: Segment) => {
          setSegment(next);
          setVisibleCount(PAGE_SIZE);
          setVisibleEpisodeCount(PAGE_SIZE);
        }}
      />
      <Text
        style={{
          ...typography.footnote,
          marginTop: spacing.sm,
          paddingHorizontal: spacing.xs,
          color: theme.colors.textSecondary,
        }}
      >
        {viewDescription}
      </Text>
      <View style={{ marginTop: spacing.md }}>
        <SearchFilterRow
          search={search}
          onSearch={(value: string) => {
            setSearch(value);
            setVisibleCount(PAGE_SIZE);
            setVisibleEpisodeCount(PAGE_SIZE);
          }}
          placeholder="Search title or ID"
          searchAccessibilityLabel="Search incidents and episodes"
          noun={segment === "incidents" ? "incidents" : "episodes"}
          filterCount={recordFilters.activeCount}
          onOpenFilters={(): void => {
            recordFilters.open();
          }}
        />
        {(segment === "incidents" ? allIncidents.length : allEpisodes.length) >=
        100 ? (
          <View
            style={{
              flexDirection: "row",
              alignItems: "flex-start",
              gap: spacing.xs + 2,
              marginTop: spacing.sm,
              paddingHorizontal: spacing.xs,
            }}
          >
            <Ionicons
              name="information-circle-outline"
              size={16}
              color={theme.colors.textTertiary}
              style={{ marginTop: 1 }}
            />
            <Text
              style={{
                ...typography.footnote,
                flex: 1,
                color: theme.colors.textSecondary,
              }}
            >
              {recordFilters.hasActive
                ? `Showing the 100 newest ${segment === "incidents" ? "incidents" : "episodes"} that match your filters.`
                : `Search covers the 100 most recent ${segment === "incidents" ? "incidents" : "episodes"}.`}
            </Text>
          </View>
        ) : null}
      </View>
      {statesError && hasStateMetadata ? (
        <View style={{ marginTop: spacing.md }}>
          <QueryErrorNotice
            message="Could not refresh incident states. Showing last loaded states."
            retryLabel="Retry incident states"
            onRetry={onRefresh}
          />
        </View>
      ) : null}
      <ListFilters
        options={[
          { key: "all", label: "All", accessibilityLabel: "All states" },
          { key: "active", label: "Active", accessibilityLabel: "Active only" },
          {
            key: "resolved",
            label: "Resolved",
            accessibilityLabel: "Resolved only",
          },
        ]}
        selected={stateFilter}
        onSelect={(value: StateFilter) => {
          setStateFilter(value);
          setVisibleCount(PAGE_SIZE);
          setVisibleEpisodeCount(PAGE_SIZE);
        }}
        resultCount={
          showLoading || showError
            ? undefined
            : (segment === "incidents"
                ? incidentSections
                : episodeSections
              ).reduce((total: number, section: { count: number }) => {
                return total + section.count;
              }, 0)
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
    </View>
  );

  const filterSheet: React.JSX.Element = (
    <FilterSheet
      visible={recordFilters.sheetVisible}
      list={filterList}
      noun={segment === "incidents" ? "incidents" : "episodes"}
      value={recordFilters.filters}
      options={recordFilters.options}
      canFilterByMe
      focusFacet={recordFilters.focusFacet}
      onApply={(next: RecordFilters): void => {
        /*
         * Picking states in the sheet is the more exact question: the
         * Active / Resolved chip goes back to All, so the two never
         * contradict each other into an empty list.
         */
        if (recordFilters.apply(next).picksStates) {
          setStateFilter("all");
        }
      }}
      onClose={recordFilters.close}
    />
  );

  const refreshControl: React.JSX.Element = (
    <RefreshControl
      refreshing={refreshing}
      onRefresh={onRefresh}
      tintColor={theme.colors.textSecondary}
      colors={[theme.colors.actionPrimary]}
      progressBackgroundColor={theme.colors.backgroundElevated}
    />
  );
  const contentContainerStyle: ViewStyle = {
    padding: spacing.xl,
    paddingBottom: bottomPadding,
    ...gutters,
    flexGrow: 1,
  };

  if (showLoading) {
    return (
      <View
        testID="response-screen"
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      >
        <ListStatusScroll
          scrollKey="incidents.scroll.status"
          header={listHeader}
          testID="response-list-status"
          refreshControl={refreshControl}
          contentContainerStyle={contentContainerStyle}
        >
          <View
            testID="response-list-loading"
            style={{ marginTop: spacing.xs }}
          >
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
        testID="response-screen"
        style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
      >
        <ListStatusScroll
          scrollKey="incidents.scroll.status"
          header={listHeader}
          testID="response-list-status"
          refreshControl={refreshControl}
          contentContainerStyle={contentContainerStyle}
        >
          <EmptyState
            title="Something went wrong"
            subtitle={
              statesError
                ? "Could not load incident states. Retry to see which incidents are active or resolved."
                : segment === "incidents"
                  ? "Failed to load incidents. Pull to refresh or try again."
                  : "Failed to load incident episodes. Pull to refresh or try again."
            }
            icon="error"
            actionLabel="Retry"
            onAction={onRefresh}
          />
        </ListStatusScroll>
        {filterSheet}
      </View>
    );
  }

  return (
    <View
      testID="response-screen"
      style={{ flex: 1, backgroundColor: theme.colors.backgroundPrimary }}
    >
      {segment === "incidents" ? (
        <SectionList
          ref={incidentListRef}
          sections={incidentSections}
          style={{ flex: 1 }}
          onScroll={incidentScroll.onScroll}
          onContentSizeChange={incidentScroll.onContentSizeChange}
          scrollEventThrottle={incidentScroll.scrollEventThrottle}
          contentInsetAdjustmentBehavior="automatic"
          keyboardShouldPersistTaps="handled"
          keyboardDismissMode="on-drag"
          testID="response-list"
          ListHeaderComponent={
            <View onLayout={incidentScroll.onHeaderLayout}>{listHeader}</View>
          }
          keyExtractor={(wrapped: ProjectIncidentItem) => {
            return `${wrapped.projectId}-${wrapped.item._id}`;
          }}
          contentContainerStyle={contentContainerStyle}
          renderSectionHeader={(params: {
            section: DefaultSectionT & IncidentSection;
          }) => {
            return (
              <ListSectionHeader
                title={params.section.title}
                count={params.section.count}
                isActive={params.section.isActive}
              />
            );
          }}
          renderItem={({
            item: wrapped,
            section,
          }: SectionListRenderItemInfo<
            ProjectIncidentItem,
            DefaultSectionT & IncidentSection
          >) => {
            const isResolved: boolean = !section.isActive;
            const projectStates: IncidentState[] | undefined = statesMap.get(
              wrapped.projectId,
            );
            /*
             * Swiping acknowledges an incident nobody has acknowledged yet:
             * not one in the acknowledged state or in a state placed after
             * it (utils/acknowledgedState), where it would be a move back up
             * the list.
             */
            const canAcknowledge: boolean =
              !isResolved &&
              Boolean(getAcknowledgedState(projectStates)) &&
              !isAcknowledgedById(
                projectStates,
                wrapped.item.currentIncidentState?._id,
              );
            return (
              <SwipeableCard
                actionInsetBottom={spacing.md}
                rightAction={
                  canAcknowledge
                    ? {
                        label: "Acknowledge",
                        icon: "checkmark-circle",
                        color: theme.colors.statusSuccess,
                        onAction: () => {
                          return handleAcknowledge(wrapped);
                        },
                      }
                    : undefined
                }
              >
                <IncidentCard
                  incident={wrapped.item}
                  muted={isResolved}
                  selected={listPane.isOpen("IncidentDetail", {
                    incidentId: wrapped.item._id,
                    projectId: wrapped.projectId,
                  })}
                  showChevron={!listPane.besideDetail}
                  onQuickAcknowledge={
                    canAcknowledge
                      ? () => {
                          void handleAcknowledge(wrapped);
                        }
                      : undefined
                  }
                  onPress={() => {
                    return handlePress(wrapped);
                  }}
                />
              </SwipeableCard>
            );
          }}
          ListEmptyComponent={
            <EmptyState
              title={hasFilters ? "No matching incidents" : "No incidents"}
              subtitle={
                hasFilters
                  ? "Try another search or clear your filters to see more."
                  : "Incidents in this project will appear here."
              }
              actionLabel={hasFilters ? "Clear filters" : undefined}
              onAction={hasFilters ? resetFilters : undefined}
              icon={hasFilters ? "incidents" : "success"}
            />
          }
          stickySectionHeadersEnabled={false}
          refreshControl={refreshControl}
          onEndReached={loadMore}
          onEndReachedThreshold={0.5}
        />
      ) : (
        <SectionList
          ref={episodeListRef}
          sections={episodeSections}
          style={{ flex: 1 }}
          onScroll={episodeScroll.onScroll}
          onContentSizeChange={episodeScroll.onContentSizeChange}
          scrollEventThrottle={episodeScroll.scrollEventThrottle}
          contentInsetAdjustmentBehavior="automatic"
          keyboardShouldPersistTaps="handled"
          keyboardDismissMode="on-drag"
          testID="response-list"
          ListHeaderComponent={
            <View onLayout={episodeScroll.onHeaderLayout}>{listHeader}</View>
          }
          keyExtractor={(wrapped: ProjectIncidentEpisodeItem) => {
            return `${wrapped.projectId}-${wrapped.item._id}`;
          }}
          contentContainerStyle={contentContainerStyle}
          renderSectionHeader={(params: {
            section: DefaultSectionT & EpisodeSection;
          }) => {
            return (
              <ListSectionHeader
                title={params.section.title}
                count={params.section.count}
                isActive={params.section.isActive}
              />
            );
          }}
          renderItem={({
            item: wrapped,
            section,
          }: SectionListRenderItemInfo<
            ProjectIncidentEpisodeItem,
            DefaultSectionT & EpisodeSection
          >) => {
            const isResolved: boolean = !section.isActive;
            return (
              <EpisodeCard
                episode={wrapped.item}
                type="incident"
                muted={isResolved}
                selected={listPane.isOpen("IncidentEpisodeDetail", {
                  episodeId: wrapped.item._id,
                  projectId: wrapped.projectId,
                })}
                showChevron={!listPane.besideDetail}
                onPress={() => {
                  return handleEpisodePress(wrapped);
                }}
              />
            );
          }}
          ListEmptyComponent={
            <EmptyState
              title={
                hasFilters ? "No matching episodes" : "No incident episodes"
              }
              subtitle={
                hasFilters
                  ? "Try another search or clear your filters to see more."
                  : "Incident episodes will appear here."
              }
              actionLabel={hasFilters ? "Clear filters" : undefined}
              onAction={hasFilters ? resetFilters : undefined}
              icon="episodes"
            />
          }
          stickySectionHeadersEnabled={false}
          refreshControl={refreshControl}
          onEndReached={loadMore}
          onEndReachedThreshold={0.5}
        />
      )}
      {filterSheet}
    </View>
  );
}
