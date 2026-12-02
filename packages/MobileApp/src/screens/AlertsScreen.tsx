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
import ListSortButton, { type SortOption } from "../components/ListSortButton";
import ListLoadMoreFooter from "../components/ListLoadMoreFooter";
import { matchesSearch } from "../utils/search";
import { getResolvedState, getResolvedStateIds } from "../utils/resolvedState";
import {
  getAcknowledgedState,
  isAcknowledgedById,
} from "../utils/acknowledgedState";
import {
  acknowledgeEach,
  confirmAcknowledgeAll,
  describeAcknowledgeAll,
  type AcknowledgeOutcome,
  type BulkAcknowledgeSummary,
  type RecordNoun,
} from "../utils/bulkAcknowledge";
import { DEFAULT_LIST_FETCH_LIMIT } from "../hooks/useAllProjectIncidents";
import { useAllProjectAlerts } from "../hooks/useAllProjectAlerts";
import { useAllProjectAlertEpisodes } from "../hooks/useAllProjectAlertEpisodes";
import { useAllProjectAlertStates } from "../hooks/useAllProjectAlertStates";
import { changeAlertState } from "../api/alerts";
import {
  executeOrQueueMutation,
  type ExecuteOrQueueResult,
} from "../api/offlineMutationQueue";
import { useHaptics } from "../hooks/useHaptics";
import { useToast } from "../components/Toast";
import AlertCard from "../components/AlertCard";
import EpisodeCard from "../components/EpisodeCard";
import SwipeableCard from "../components/SwipeableCard";
import SkeletonCard from "../components/SkeletonCard";
import EmptyState from "../components/EmptyState";
import type { AlertsStackParamList } from "../navigation/types";
import type {
  AlertState,
  ProjectAlertItem,
  ProjectAlertEpisodeItem,
} from "../api/types";
import { QueryClient, useQueryClient } from "@tanstack/react-query";
import {
  ListSectionHeader,
  ViewSwitch,
  type ViewOption,
} from "../components/ResponseListControls";

const PAGE_SIZE: number = 20;

type Segment = "alerts" | "episodes";
type StateFilter = "all" | "active" | "resolved";
type AlertSort = "newest" | "oldest" | "severity";

const SORT_OPTIONS: Array<SortOption<AlertSort>> = [
  { key: "newest", label: "Newest" },
  { key: "oldest", label: "Oldest" },
  { key: "severity", label: "Severity" },
];

function getSeveritySortRank(name: string | undefined): number {
  if (!name) {
    return 5;
  }
  const lower: string = name.trim().toLowerCase();
  if (
    lower.includes("critical") ||
    lower.includes("p0") ||
    lower.includes("sev 0") ||
    lower.includes("sev0")
  ) {
    return 0;
  }
  if (
    lower.includes("major") ||
    lower.includes("high") ||
    lower.includes("p1") ||
    lower.includes("sev 1") ||
    lower.includes("sev1")
  ) {
    return 1;
  }
  if (
    lower.includes("warning") ||
    lower.includes("medium") ||
    lower.includes("p2") ||
    lower.includes("sev 2") ||
    lower.includes("sev2")
  ) {
    return 2;
  }
  if (
    lower.includes("minor") ||
    lower.includes("low") ||
    lower.includes("p3") ||
    lower.includes("sev 3") ||
    lower.includes("sev3")
  ) {
    return 3;
  }
  if (lower.includes("info")) {
    return 4;
  }
  return 5;
}

function parseDateMs(value: string | undefined): number {
  if (!value) {
    return 0;
  }
  const parsed: number = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

type NavProp = NativeStackNavigationProp<AlertsStackParamList, "AlertsList">;

interface AlertSection {
  title: string;
  isActive: boolean;
  count: number;
  data: ProjectAlertItem[];
}

const ALERT_NOUN: RecordNoun = { one: "alert", many: "alerts" };

interface EpisodeSection {
  title: string;
  isActive: boolean;
  count: number;
  data: ProjectAlertEpisodeItem[];
}

const VIEW_OPTIONS: Array<ViewOption<Segment>> = [
  {
    key: "alerts",
    label: "Alerts",
    accessibilityHint: "Show individual alerts",
  },
  {
    key: "episodes",
    label: "Episodes",
    accessibilityHint: "Show related alerts grouped into episodes",
  },
];

interface AlertsScreenProps {
  embedded?: boolean;
}

export default function AlertsScreen({
  embedded = false,
}: AlertsScreenProps = {}): React.JSX.Element {
  const { theme } = useTheme();
  const bottomPadding: number = useScreenPadding();
  const gutters: ContentGutters = useContentGutters();
  const listPane: ListPaneState = useListPane();
  // Kept in the navigator so a fold or an unfold brings the list back as it was.
  const [search, setSearch] = usePaneState<string>("alerts.search", "");
  const [stateFilter, setStateFilter] = usePaneState<StateFilter>(
    "alerts.filter",
    "all",
  );
  const [sortOrder, setSortOrder] = usePaneState<AlertSort>(
    "alerts.sort",
    "newest",
  );
  const [serverLimit, setServerLimit] = useState<number>(
    DEFAULT_LIST_FETCH_LIMIT,
  );
  const [episodeServerLimit, setEpisodeServerLimit] = useState<number>(
    DEFAULT_LIST_FETCH_LIMIT,
  );
  const [busyActionById, setBusyActionById] = useState<
    Record<string, "ack" | "resolve">
  >({});
  const busyIdsRef: React.MutableRefObject<Set<string>> = useRef<Set<string>>(
    new Set(),
  );
  const [acknowledgingAll, setAcknowledgingAll] = useState<boolean>(false);
  const [refreshing, setRefreshing] = useState(false);
  const navigation: NavProp = useNavigation<NavProp>();
  const route: RouteProp<AlertsStackParamList, "AlertsList"> =
    useRoute<RouteProp<AlertsStackParamList, "AlertsList">>();

  const [segment, setSegment] = usePaneState<Segment>(
    "alerts.segment",
    "alerts",
  );
  const [visibleCount, setVisibleCount] = usePaneState<number>(
    "alerts.visible",
    PAGE_SIZE,
  );
  const [visibleEpisodeCount, setVisibleEpisodeCount] = usePaneState<number>(
    "alerts.visibleEpisodes",
    PAGE_SIZE,
  );
  /*
   * Owner, state, severity, labels and monitors, as the Dashboard filters
   * alerts: asked of the server, so they reach every alert of the project.
   * One set for the screen, so "Owner: You" stays on from alerts to episodes.
   */
  const filterList: FilterableList =
    segment === "alerts" ? "alerts" : "alertEpisodes";
  const recordFilters: RecordFilterControls = useRecordFilterControls(
    filterList,
    "alerts.recordFilters",
    (): void => {
      setVisibleCount(PAGE_SIZE);
      setVisibleEpisodeCount(PAGE_SIZE);
    },
  );
  // The params already applied: seen again after a fold, they must not wipe the search.
  const [appliedParams, setAppliedParams] = usePaneState<
    AlertsStackParamList["AlertsList"] | null
  >("alerts.appliedParams", null);
  const alertListRef: React.RefObject<SectionList<
    ProjectAlertItem,
    AlertSection
  > | null> = useRef<SectionList<ProjectAlertItem, AlertSection>>(null);
  const episodeListRef: React.RefObject<SectionList<
    ProjectAlertEpisodeItem,
    EpisodeSection
  > | null> =
    useRef<SectionList<ProjectAlertEpisodeItem, EpisodeSection>>(null);
  const alertScroll: PaneScrollRestoration = usePaneScrollRestoration(
    "alerts.scroll.alerts",
    (offsetY: number): void => {
      alertListRef.current
        ?.getScrollResponder()
        ?.scrollTo({ x: 0, y: offsetY, animated: false });
    },
    { headerTop: spacing.xl },
  );
  const episodeScroll: PaneScrollRestoration = usePaneScrollRestoration(
    "alerts.scroll.episodes",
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
      route.params?.initialSegment === "alerts" ||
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
    items: allAlerts,
    totalCount: serverAlertTotal,
    hasMore: hasMoreAlertsOnServer = false,
    isFetching: isFetchingAlerts = false,
    isLoading,
    isError,
    refetch,
  } = useAllProjectAlerts(recordFilters.filters, {
    stateFilter,
    limit: serverLimit,
  });
  const {
    statesMap,
    isLoading: statesLoading,
    isError: statesError,
  } = useAllProjectAlertStates();
  const {
    items: allEpisodes,
    totalCount: serverEpisodeTotal,
    hasMore: hasMoreEpisodesOnServer = false,
    isFetching: isFetchingEpisodes = false,
    isLoading: episodesLoading,
    isError: episodesError,
    refetch: refetchEpisodes,
  } = useAllProjectAlertEpisodes(recordFilters.filters, {
    stateFilter,
    limit: episodeServerLimit,
  });
  const { successFeedback, errorFeedback, lightImpact } = useHaptics();
  const { showToast } = useToast();
  const queryClient: QueryClient = useQueryClient();

  /*
   * Per project, the states a record counts as resolved in: the project's
   * resolved state and any state placed after it (utils/resolvedState).
   */
  const resolvedStateIds: Set<string> = useMemo(() => {
    const ids: Set<string> = new Set();
    statesMap.forEach((states: AlertState[]) => {
      getResolvedStateIds(states).forEach((stateId: string) => {
        ids.add(stateId);
      });
    });
    return ids;
  }, [statesMap]);

  const filteredAlerts: ProjectAlertItem[] = useMemo(() => {
    const matching: ProjectAlertItem[] = allAlerts.filter(
      (wrapped: ProjectAlertItem) => {
        return matchesSearch(search, [
          wrapped.item.title,
          wrapped.item._id,
          wrapped.item.alertNumber,
          wrapped.item.alertNumberWithPrefix,
          wrapped.item.description,
          wrapped.item.currentAlertState?.name,
          wrapped.item.alertSeverity?.name,
          wrapped.item.monitor?.name,
          wrapped.projectName,
        ]);
      },
    );
    if (sortOrder === "newest") {
      return matching;
    }
    return [...matching].sort(
      (a: ProjectAlertItem, b: ProjectAlertItem): number => {
        if (sortOrder === "oldest") {
          return parseDateMs(a.item.createdAt) - parseDateMs(b.item.createdAt);
        }
        const rankDiff: number =
          getSeveritySortRank(a.item.alertSeverity?.name) -
          getSeveritySortRank(b.item.alertSeverity?.name);
        if (rankDiff !== 0) {
          return rankDiff;
        }
        return parseDateMs(b.item.createdAt) - parseDateMs(a.item.createdAt);
      },
    );
  }, [allAlerts, search, sortOrder]);

  const filteredEpisodes: ProjectAlertEpisodeItem[] = useMemo(() => {
    const matching: ProjectAlertEpisodeItem[] = allEpisodes.filter(
      (wrapped: ProjectAlertEpisodeItem) => {
        return matchesSearch(search, [
          wrapped.item.title,
          wrapped.item._id,
          wrapped.item.episodeNumber,
          wrapped.item.episodeNumberWithPrefix,
          wrapped.item.description,
          wrapped.item.currentAlertState?.name,
          wrapped.item.alertSeverity?.name,
          wrapped.projectName,
        ]);
      },
    );
    if (sortOrder === "newest") {
      return matching;
    }
    return [...matching].sort(
      (a: ProjectAlertEpisodeItem, b: ProjectAlertEpisodeItem): number => {
        if (sortOrder === "oldest") {
          return parseDateMs(a.item.createdAt) - parseDateMs(b.item.createdAt);
        }
        const rankDiff: number =
          getSeveritySortRank(a.item.alertSeverity?.name) -
          getSeveritySortRank(b.item.alertSeverity?.name);
        if (rankDiff !== 0) {
          return rankDiff;
        }
        return parseDateMs(b.item.createdAt) - parseDateMs(a.item.createdAt);
      },
    );
  }, [allEpisodes, search, sortOrder]);

  const [activeAlerts, resolvedAlerts] = useMemo((): [
    ProjectAlertItem[],
    ProjectAlertItem[],
  ] => {
    const active: ProjectAlertItem[] = [];
    const resolved: ProjectAlertItem[] = [];
    for (const wrapped of filteredAlerts) {
      const stateId: string | undefined = wrapped.item.currentAlertState?._id;
      if (stateId && resolvedStateIds.has(stateId)) {
        resolved.push(wrapped);
      } else {
        active.push(wrapped);
      }
    }
    return [active, resolved];
  }, [filteredAlerts, resolvedStateIds]);

  const alertSections: AlertSection[] = useMemo(() => {
    const active: ProjectAlertItem[] = activeAlerts;
    const resolved: ProjectAlertItem[] = resolvedAlerts;
    const sections: AlertSection[] = [];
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
  }, [activeAlerts, resolvedAlerts, visibleCount, stateFilter]);

  /*
   * Swiping acknowledges an alert nobody has acknowledged yet: not one in
   * the acknowledged state or in a state placed after it
   * (utils/acknowledgedState), where it would be a move back up the list.
   * Acknowledge All takes the same open alerts the rows offer it on.
   */
  const canAcknowledgeAlert: (wrapped: ProjectAlertItem) => boolean =
    useCallback(
      (wrapped: ProjectAlertItem): boolean => {
        const projectStates: AlertState[] | undefined = statesMap.get(
          wrapped.projectId,
        );
        return (
          Boolean(getAcknowledgedState(projectStates)) &&
          !isAcknowledgedById(
            projectStates,
            wrapped.item.currentAlertState?._id,
          )
        );
      },
      [statesMap],
    );

  const acknowledgeableAlerts: ProjectAlertItem[] = useMemo(() => {
    return activeAlerts.filter(canAcknowledgeAlert);
  }, [activeAlerts, canAcknowledgeAlert]);
  // The latest of them, for a confirmation answered after the list moved on.
  const acknowledgeableAlertsRef: React.MutableRefObject<ProjectAlertItem[]> =
    useRef<ProjectAlertItem[]>(acknowledgeableAlerts);
  acknowledgeableAlertsRef.current = acknowledgeableAlerts;

  const episodeSections: EpisodeSection[] = useMemo(() => {
    const active: ProjectAlertEpisodeItem[] = [];
    const resolved: ProjectAlertEpisodeItem[] = [];
    for (const wrapped of filteredEpisodes) {
      const stateId: string | undefined = wrapped.item.currentAlertState?._id;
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

  const totalAlertCount: number = filteredAlerts.length;
  const totalEpisodeCount: number = filteredEpisodes.length;

  const onRefresh: () => Promise<void> = useCallback(async () => {
    lightImpact();
    setRefreshing(true);
    try {
      if (segment === "alerts") {
        setVisibleCount(PAGE_SIZE);
        await Promise.all([
          refetch(),
          queryClient.refetchQueries({
            queryKey: ["alert-states"],
            type: "active",
          }),
        ]);
      } else {
        setVisibleEpisodeCount(PAGE_SIZE);
        await Promise.all([
          refetchEpisodes(),
          queryClient.refetchQueries({
            queryKey: ["alert-states"],
            type: "active",
          }),
        ]);
      }
    } finally {
      setRefreshing(false);
    }
  }, [refetch, refetchEpisodes, lightImpact, segment, queryClient]);

  const loadMore: () => void = useCallback(() => {
    if (segment === "alerts") {
      if (visibleCount < totalAlertCount) {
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
    totalAlertCount,
    visibleEpisodeCount,
    totalEpisodeCount,
  ]);

  const handlePress: (wrapped: ProjectAlertItem) => void = useCallback(
    (wrapped: ProjectAlertItem) => {
      navigation.navigate("AlertDetail", {
        alertId: wrapped.item._id,
        projectId: wrapped.projectId,
      });
    },
    [navigation],
  );

  const handleEpisodePress: (wrapped: ProjectAlertEpisodeItem) => void =
    useCallback(
      (wrapped: ProjectAlertEpisodeItem) => {
        navigation.navigate("AlertEpisodeDetail", {
          episodeId: wrapped.item._id,
          projectId: wrapped.projectId,
        });
      },
      [navigation],
    );

  // Marks rows as acknowledging, or done acknowledging, together.
  const setAcknowledging: (ids: ReadonlyArray<string>, busy: boolean) => void =
    useCallback((ids: ReadonlyArray<string>, busy: boolean): void => {
      for (const id of ids) {
        if (busy) {
          busyIdsRef.current.add(id);
        } else {
          busyIdsRef.current.delete(id);
        }
      }
      setBusyActionById((prev: Record<string, "ack" | "resolve">) => {
        const next: Record<string, "ack" | "resolve"> = { ...prev };
        for (const id of ids) {
          if (busy) {
            next[id] = "ack";
          } else {
            delete next[id];
          }
        }
        return next;
      });
    }, []);

  /*
   * Moves an alert to its project's acknowledged state, or queues the move
   * while offline. "skipped" when the project has no such state. Throws
   * when the server refuses it.
   */
  const sendAcknowledge: (
    wrapped: ProjectAlertItem,
  ) => Promise<AcknowledgeOutcome> = useCallback(
    async (wrapped: ProjectAlertItem): Promise<AcknowledgeOutcome> => {
      const acknowledgeState: AlertState | undefined = getAcknowledgedState(
        statesMap.get(wrapped.projectId),
      );
      if (!acknowledgeState) {
        return "skipped";
      }
      const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
        {
          type: "alert-state-change",
          projectId: wrapped.projectId,
          alertId: wrapped.item._id,
          alertStateId: acknowledgeState._id,
          stateName: acknowledgeState.name,
        },
        () => {
          return changeAlertState(
            wrapped.projectId,
            wrapped.item._id,
            acknowledgeState._id,
          );
        },
      );
      return outcome.status;
    },
    [statesMap],
  );

  const handleAcknowledge: (wrapped: ProjectAlertItem) => Promise<void> =
    useCallback(
      async (wrapped: ProjectAlertItem) => {
        const alertId: string = wrapped.item._id;
        if (
          busyIdsRef.current.has(alertId) ||
          !getAcknowledgedState(statesMap.get(wrapped.projectId))
        ) {
          return;
        }
        setAcknowledging([alertId], true);
        try {
          const outcome: AcknowledgeOutcome = await sendAcknowledge(wrapped);
          if (outcome === "skipped") {
            return;
          }
          await successFeedback();
          if (outcome === "completed") {
            await refetch();
            await queryClient.invalidateQueries({ queryKey: ["alerts"] });
            showToast({
              message: "Alert acknowledged",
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
          Alert.alert(
            "Error",
            "Failed to acknowledge this alert. It is still unacknowledged.",
          );
        } finally {
          setAcknowledging([alertId], false);
        }
      },
      [
        statesMap,
        setAcknowledging,
        sendAcknowledge,
        successFeedback,
        errorFeedback,
        refetch,
        queryClient,
        showToast,
      ],
    );

  /*
   * Every open alert of the list that nobody has acknowledged yet, after
   * one confirmation: each row spins while it is sent, the list refreshes
   * once, and the responder hears once how it went.
   */
  const runAcknowledgeAll: (
    targets: ReadonlyArray<ProjectAlertItem>,
  ) => Promise<void> = useCallback(
    async (targets: ReadonlyArray<ProjectAlertItem>): Promise<void> => {
      const ids: Array<string> = targets.map((wrapped: ProjectAlertItem) => {
        return wrapped.item._id;
      });
      setAcknowledgingAll(true);
      setAcknowledging(ids, true);
      try {
        const summary: BulkAcknowledgeSummary = await acknowledgeEach(
          targets,
          sendAcknowledge,
        );
        if (summary.attempted === 0) {
          return;
        }
        if (summary.failed > 0) {
          await errorFeedback();
        } else {
          await successFeedback();
        }
        if (summary.completed > 0 || summary.failed > 0) {
          await refetch();
          await queryClient.invalidateQueries({ queryKey: ["alerts"] });
        }
        const result: ReturnType<typeof describeAcknowledgeAll> =
          describeAcknowledgeAll(summary, ALERT_NOUN);
        if (result?.kind === "toast") {
          showToast({ message: result.message, tone: result.tone });
        } else if (result?.kind === "alert") {
          Alert.alert(result.title, result.message);
        }
      } finally {
        setAcknowledging(ids, false);
        setAcknowledgingAll(false);
      }
    },
    [
      setAcknowledging,
      sendAcknowledge,
      successFeedback,
      errorFeedback,
      refetch,
      queryClient,
      showToast,
    ],
  );

  const handleAcknowledgeAll: () => void = useCallback((): void => {
    const targets: Array<ProjectAlertItem> = acknowledgeableAlerts.filter(
      (wrapped: ProjectAlertItem) => {
        return !busyIdsRef.current.has(wrapped.item._id);
      },
    );
    if (targets.length === 0 || acknowledgingAll) {
      return;
    }
    const question: ReturnType<typeof confirmAcknowledgeAll> =
      confirmAcknowledgeAll(targets.length, ALERT_NOUN);
    Alert.alert(question.title, question.message, [
      { text: "Cancel", style: "cancel" },
      {
        text: question.confirmLabel,
        onPress: () => {
          /*
           * Only what is still waiting now: the list may have refreshed
           * while the question was open, and somebody else may have
           * acknowledged one of them.
           */
          const stillWaiting: Set<string> = new Set(
            acknowledgeableAlertsRef.current.map(
              (wrapped: ProjectAlertItem) => {
                return wrapped.item._id;
              },
            ),
          );
          void runAcknowledgeAll(
            targets.filter((wrapped: ProjectAlertItem) => {
              return (
                stillWaiting.has(wrapped.item._id) &&
                !busyIdsRef.current.has(wrapped.item._id)
              );
            }),
          );
        },
      },
    ]);
  }, [acknowledgeableAlerts, acknowledgingAll, runAcknowledgeAll]);

  const handleResolve: (wrapped: ProjectAlertItem) => Promise<void> =
    useCallback(
      async (wrapped: ProjectAlertItem) => {
        const alertId: string = wrapped.item._id;
        if (busyIdsRef.current.has(alertId)) {
          return;
        }
        const projectStates: AlertState[] | undefined = statesMap.get(
          wrapped.projectId,
        );
        const resolvedState: AlertState | undefined =
          getResolvedState(projectStates);
        if (!resolvedState) {
          return;
        }
        busyIdsRef.current.add(alertId);
        setBusyActionById((prev: Record<string, "ack" | "resolve">) => {
          return { ...prev, [alertId]: "resolve" };
        });
        try {
          const outcome: ExecuteOrQueueResult = await executeOrQueueMutation(
            {
              type: "alert-state-change",
              projectId: wrapped.projectId,
              alertId,
              alertStateId: resolvedState._id,
              stateName: resolvedState.name,
            },
            () => {
              return changeAlertState(
                wrapped.projectId,
                alertId,
                resolvedState._id,
              );
            },
          );
          await successFeedback();
          if (outcome.status === "completed") {
            await refetch();
            await queryClient.invalidateQueries({ queryKey: ["alerts"] });
            showToast({
              message: "Alert resolved",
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
          Alert.alert(
            "Error",
            "Failed to resolve this alert. Please try again.",
          );
        } finally {
          busyIdsRef.current.delete(alertId);
          setBusyActionById((prev: Record<string, "ack" | "resolve">) => {
            const next: Record<string, "ack" | "resolve"> = { ...prev };
            delete next[alertId];
            return next;
          });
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
    (segment === "alerts"
      ? isLoading && allAlerts.length === 0
      : episodesLoading && allEpisodes.length === 0);

  const hasStateMetadata: boolean =
    statesMap.size > 0 &&
    (segment === "alerts" ? allAlerts : allEpisodes).every(
      (wrapped: { projectId: string }) => {
        return statesMap.has(wrapped.projectId);
      },
    );
  const currentItemsLength: number =
    segment === "alerts" ? allAlerts.length : allEpisodes.length;
  const listError: boolean = segment === "alerts" ? isError : episodesError;
  const showError: boolean =
    (statesError && !hasStateMetadata) ||
    (listError && currentItemsLength === 0);
  const showRefreshErrorNotice: boolean =
    listError && currentItemsLength > 0 && !(statesError && !hasStateMetadata);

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
    setServerLimit(DEFAULT_LIST_FETCH_LIMIT);
    setEpisodeServerLimit(DEFAULT_LIST_FETCH_LIMIT);
  };
  const currentServerTotal: number =
    segment === "alerts"
      ? serverAlertTotal ?? allAlerts.length
      : serverEpisodeTotal ?? allEpisodes.length;
  const currentHasMoreOnServer: boolean =
    segment === "alerts" ? hasMoreAlertsOnServer : hasMoreEpisodesOnServer;
  const visibleSectionResultCount: number = (
    segment === "alerts" ? alertSections : episodeSections
  ).reduce((total: number, section: { count: number }) => {
    return total + section.count;
  }, 0);
  const resultCountLabel: string | undefined =
    showLoading || showError
      ? undefined
      : search.trim().length === 0 && currentHasMoreOnServer
        ? `Showing ${visibleSectionResultCount} of ${currentServerTotal}`
        : undefined;

  const listHeader: React.JSX.Element = (
    <View style={{ marginBottom: spacing.xs }}>
      {!embedded ? (
        <ScreenIntro title="Alerts" style={{ marginBottom: spacing.md }} />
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
      <View style={{ marginTop: spacing.sm + 2 }}>
        <SearchFilterRow
          search={search}
          onSearch={(value: string) => {
            setSearch(value);
            setVisibleCount(PAGE_SIZE);
            setVisibleEpisodeCount(PAGE_SIZE);
          }}
          placeholder="Search title or ID"
          searchAccessibilityLabel="Search alerts and episodes"
          noun={segment === "alerts" ? "alerts" : "episodes"}
          filterCount={recordFilters.activeCount}
          onOpenFilters={(): void => {
            recordFilters.open();
          }}
        />
        {currentHasMoreOnServer || currentItemsLength >= 100 ? (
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
              {currentHasMoreOnServer
                ? recordFilters.hasActive
                  ? `Showing ${currentItemsLength} of ${currentServerTotal} matching ${segment === "alerts" ? "alerts" : "episodes"}.`
                  : `Showing ${currentItemsLength} of ${currentServerTotal} ${segment === "alerts" ? "alerts" : "episodes"}.`
                : recordFilters.hasActive
                  ? `Showing the 100 newest ${segment === "alerts" ? "alerts" : "episodes"} that match your filters.`
                  : `Search covers the 100 most recent ${segment === "alerts" ? "alerts" : "episodes"}.`}
            </Text>
          </View>
        ) : null}
      </View>
      {statesError && hasStateMetadata ? (
        <View style={{ marginTop: spacing.md }}>
          <QueryErrorNotice
            message="Could not refresh alert states. Showing last loaded states."
            retryLabel="Retry alert states"
            onRetry={onRefresh}
          />
        </View>
      ) : null}
      {showRefreshErrorNotice ? (
        <View style={{ marginTop: spacing.md }}>
          <QueryErrorNotice
            message="Could not refresh alerts. Showing last loaded results."
            retryLabel="Retry"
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
          setServerLimit(DEFAULT_LIST_FETCH_LIMIT);
          setEpisodeServerLimit(DEFAULT_LIST_FETCH_LIMIT);
        }}
        resultCount={
          showLoading || showError ? undefined : visibleSectionResultCount
        }
        resultCountLabel={resultCountLabel}
        trailing={
          !showLoading && !showError ? (
            <ListSortButton<AlertSort>
              options={SORT_OPTIONS}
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
    </View>
  );

  const filterSheet: React.JSX.Element = (
    <FilterSheet
      visible={recordFilters.sheetVisible}
      list={filterList}
      noun={segment === "alerts" ? "alerts" : "episodes"}
      value={recordFilters.filters}
      options={recordFilters.options}
      canFilterByMe={recordFilters.canFilterByMe}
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
    ...(embedded ? { paddingTop: spacing.md } : {}),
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
          scrollKey="alerts.scroll.status"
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
          scrollKey="alerts.scroll.status"
          header={listHeader}
          testID="response-list-status"
          refreshControl={refreshControl}
          contentContainerStyle={contentContainerStyle}
        >
          <EmptyState
            title="Something went wrong"
            subtitle={
              statesError
                ? "Could not load alert states. Retry to see which alerts are active or resolved."
                : segment === "alerts"
                  ? "Failed to load alerts. Pull to refresh or try again."
                  : "Failed to load alert episodes. Pull to refresh or try again."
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
      {segment === "alerts" ? (
        <SectionList
          ref={alertListRef}
          sections={alertSections}
          style={{ flex: 1 }}
          onScroll={alertScroll.onScroll}
          onContentSizeChange={alertScroll.onContentSizeChange}
          scrollEventThrottle={alertScroll.scrollEventThrottle}
          contentInsetAdjustmentBehavior="automatic"
          keyboardShouldPersistTaps="handled"
          keyboardDismissMode="on-drag"
          testID="response-list"
          ListHeaderComponent={
            <View onLayout={alertScroll.onHeaderLayout}>{listHeader}</View>
          }
          keyExtractor={(wrapped: ProjectAlertItem) => {
            return `${wrapped.projectId}-${wrapped.item._id}`;
          }}
          contentContainerStyle={contentContainerStyle}
          renderSectionHeader={(params: {
            section: DefaultSectionT & AlertSection;
          }) => {
            /*
             * Two or more to acknowledge: with one, its own row's button
             * is the same press.
             */
            const offerAcknowledgeAll: boolean =
              params.section.isActive && acknowledgeableAlerts.length > 1;
            return (
              <ListSectionHeader
                title={params.section.title}
                count={params.section.count}
                isActive={params.section.isActive}
                action={
                  offerAcknowledgeAll
                    ? {
                        label: "Acknowledge All",
                        accessibilityLabel: `Acknowledge all ${acknowledgeableAlerts.length} unacknowledged alerts`,
                        onPress: handleAcknowledgeAll,
                        busy: acknowledgingAll,
                      }
                    : undefined
                }
              />
            );
          }}
          renderItem={({
            item: wrapped,
            section,
          }: SectionListRenderItemInfo<
            ProjectAlertItem,
            DefaultSectionT & AlertSection
          >) => {
            const isResolved: boolean = !section.isActive;
            const projectStates: AlertState[] | undefined = statesMap.get(
              wrapped.projectId,
            );
            const canAcknowledge: boolean =
              !isResolved && canAcknowledgeAlert(wrapped);
            const canResolve: boolean =
              !isResolved &&
              !canAcknowledge &&
              Boolean(getResolvedState(projectStates));
            const itemBusyAction: "ack" | "resolve" | null =
              busyActionById[wrapped.item._id] ?? null;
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
                    : canResolve
                      ? {
                          label: "Resolve",
                          icon: "checkmark-done",
                          color: theme.colors.statusSuccess,
                          onAction: () => {
                            return handleResolve(wrapped);
                          },
                        }
                      : undefined
                }
              >
                <AlertCard
                  alert={wrapped.item}
                  muted={isResolved}
                  selected={listPane.isOpen("AlertDetail", {
                    alertId: wrapped.item._id,
                    projectId: wrapped.projectId,
                  })}
                  showChevron={!listPane.besideDetail}
                  quickActionLoading={itemBusyAction}
                  onQuickAcknowledge={
                    canAcknowledge
                      ? () => {
                          void handleAcknowledge(wrapped);
                        }
                      : undefined
                  }
                  onQuickResolve={
                    canResolve
                      ? () => {
                          void handleResolve(wrapped);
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
              title={hasFilters ? "No matching alerts" : "No alerts"}
              subtitle={
                hasFilters
                  ? "Try another search or clear your filters to see more."
                  : "Alerts in this project will appear here."
              }
              actionLabel={hasFilters ? "Clear filters" : undefined}
              onAction={hasFilters ? resetFilters : undefined}
              icon={hasFilters ? "alerts" : "success"}
            />
          }
          ListFooterComponent={
            hasMoreAlertsOnServer ? (
              <ListLoadMoreFooter
                loadedCount={allAlerts.length}
                totalCount={serverAlertTotal ?? allAlerts.length}
                isLoadingMore={isFetchingAlerts}
                noun="alerts"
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
          keyExtractor={(wrapped: ProjectAlertEpisodeItem) => {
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
            ProjectAlertEpisodeItem,
            DefaultSectionT & EpisodeSection
          >) => {
            const isResolved: boolean = !section.isActive;
            return (
              <EpisodeCard
                episode={wrapped.item}
                type="alert"
                muted={isResolved}
                selected={listPane.isOpen("AlertEpisodeDetail", {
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
              title={hasFilters ? "No matching episodes" : "No alert episodes"}
              subtitle={
                hasFilters
                  ? "Try another search or clear your filters to see more."
                  : "Alert episodes will appear here."
              }
              actionLabel={hasFilters ? "Clear filters" : undefined}
              onAction={hasFilters ? resetFilters : undefined}
              icon="episodes"
            />
          }
          ListFooterComponent={
            hasMoreEpisodesOnServer ? (
              <ListLoadMoreFooter
                loadedCount={allEpisodes.length}
                totalCount={serverEpisodeTotal ?? allEpisodes.length}
                isLoadingMore={isFetchingEpisodes}
                noun="episodes"
                onLoadMore={() => {
                  setEpisodeServerLimit((prev: number) => {
                    return prev + DEFAULT_LIST_FETCH_LIMIT;
                  });
                  setVisibleEpisodeCount((prev: number) => {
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
      )}
      {filterSheet}
    </View>
  );
}
