import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import PageComponentProps from "../PageComponentProps";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import OneUptimeDate from "Common/Types/Date";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import AIInsightType from "Common/Types/AI/AIInsightType";
import IconProp from "Common/Types/Icon/IconProp";
import { BulkActionRunResult } from "Common/UI/Components/BulkUpdate/BulkActionRunner";
import { BulkActionFailed } from "Common/UI/Components/BulkUpdate/BulkUpdateForm";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import AIPlanGate from "../../Components/AI/AIPlanGate";
import InsightFilterBar, {
  InsightFilterOption,
} from "../../Components/AIInsights/InsightFilterBar";
import {
  ALL_FILTER_VALUE,
  INSIGHT_SEEN_WITHIN_OPTIONS,
  INSIGHT_SORT_OPTIONS,
  InsightFirstView,
  InsightSeenWithinValue,
  InsightSortValue,
  PRODUCT_FIRST_VIEW,
  WHAT_ASKS_FIRST_VIEW,
  getInsightSeenWithinFilter,
  getInsightSort,
  getUnsaidStatus,
  parseInsightSeenWithin,
  parseInsightSort,
} from "../../Components/AIInsights/InsightListOrdering";
import InsightHighlights from "../../Components/AIInsights/InsightHighlights";
import InsightListItem from "../../Components/AIInsights/InsightListItem";
import { countRelatedInsights } from "../../Components/AIInsights/RelatedInsights";
import {
  applyOptimisticInsightAction,
  BulkInsightTriageProgress,
  canDismissInsight,
  canResolveInsight,
  canUndoInsightAction,
  captureInsightSnapshot,
  cloneInsightWithState,
  InsightBulkTriageAction,
  InsightQuickTriageAction,
  InsightTriageSnapshot,
  postInsightTriageAction,
  restoreInsightFromSnapshot,
  runBulkInsightTriage,
  runBulkInsightUndo,
} from "../../Components/AIInsights/InsightTriageActions";
import useInsightFixTasks, {
  InsightFixTasks,
} from "../../Components/AIInsights/UseInsightFixTasks";
import InsightListSkeleton from "../../Components/AIInsights/InsightListSkeleton";
import InsightStatusSummary, {
  InsightStatusBucket,
} from "../../Components/AIInsights/InsightStatusSummary";
import {
  INSIGHT_STATUS_COUNTS_GROUP_BY,
  countInsightStatusBuckets,
} from "../../Components/AIInsights/InsightStatusCounts";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import {
  INSIGHT_TYPE_LABELS,
  STATUS_LABELS,
  getStatusDotClasses,
} from "../../Components/AIInsights/InsightPresentation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import ProductShowcase from "../../Components/ProductOnboarding/ProductShowcase";
import { ProductKey } from "../../Components/ProductOnboarding/ProductOnboarding";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";

const INSIGHTS_PER_PAGE: number = 20;

const SKELETON_ROW_COUNT: number = 6;

interface StatusSummaryDefinition {
  label: string;
  value: string;
  dotClassName: string;
}

// Every insight, and how many of them each status holds.
const STATUS_SUMMARY_DEFINITIONS: Array<StatusSummaryDefinition> = [
  {
    label: "All insights",
    value: ALL_FILTER_VALUE,
    dotClassName: "bg-indigo-500",
  },
  {
    label: STATUS_LABELS[AIInsightStatus.ActionRequired],
    value: AIInsightStatus.ActionRequired,
    dotClassName: getStatusDotClasses(AIInsightStatus.ActionRequired),
  },
  {
    label: STATUS_LABELS[AIInsightStatus.Detected],
    value: AIInsightStatus.Detected,
    dotClassName: getStatusDotClasses(AIInsightStatus.Detected),
  },
  {
    label: STATUS_LABELS[AIInsightStatus.FixOpened],
    value: AIInsightStatus.FixOpened,
    dotClassName: getStatusDotClasses(AIInsightStatus.FixOpened),
  },
  {
    label: STATUS_LABELS[AIInsightStatus.Resolved],
    value: AIInsightStatus.Resolved,
    dotClassName: getStatusDotClasses(AIInsightStatus.Resolved),
  },
  {
    label: STATUS_LABELS[AIInsightStatus.Dismissed],
    value: AIInsightStatus.Dismissed,
    dotClassName: getStatusDotClasses(AIInsightStatus.Dismissed),
  },
];

const SEVERITY_FILTER_OPTIONS: Array<InsightFilterOption> = [
  { label: "Any severity", value: ALL_FILTER_VALUE },
  { label: "High severity", value: AIInsightSeverity.High },
  { label: "Medium severity", value: AIInsightSeverity.Medium },
  { label: "Low severity", value: AIInsightSeverity.Low },
];

// The type filter's choices: every kind of insight, or a scope's.
function getTypeFilterOptions(
  insightTypes: ReadonlyArray<AIInsightType>,
): Array<InsightFilterOption> {
  return [
    { label: "All types", value: ALL_FILTER_VALUE },
    ...insightTypes.map((insightType: AIInsightType) => {
      return {
        label: INSIGHT_TYPE_LABELS[insightType],
        value: insightType as string,
      };
    }),
  ];
}

const ALL_INSIGHT_TYPES: ReadonlyArray<AIInsightType> =
  Object.values(AIInsightType);

/*
 * The inbox inside a product's AI section - the Profiler's AI insights:
 * only the product's own kinds of insight, opened in the product's own
 * view, in the product's words, with its own Settings as the way on. The
 * highlights across every kind of insight are AI Insights' alone.
 */
export interface AIInsightsInboxScope {
  insightTypes: ReadonlyArray<AIInsightType>;
  viewPage: PageMap;
  settingsPage: PageMap;
  intro: string;
  emptyTitle: string;
  emptyDescription: string;
}

export interface AIInsightsPageProps extends PageComponentProps {
  scope?: AIInsightsInboxScope | undefined;
}

/*
 * Filters live in the URL query string (replaceState, no history spam) so a
 * filtered view survives opening an insight and clicking Back, and so it can
 * be shared/bookmarked — the same behavior the old table got from
 * TableFilterUrlState.
 */
type ReadFilterParamFunction = (
  paramName: string,
  validValues: Array<string>,
  otherwise?: string,
) => string;

const readFilterParam: ReadFilterParamFunction = (
  paramName: string,
  validValues: Array<string>,
  otherwise: string = ALL_FILTER_VALUE,
): string => {
  const value: string | null = Navigation.getQueryStringByName(paramName);
  if (value && validValues.includes(value)) {
    return value;
  }
  return otherwise;
};

// What the address says of the list beside its status.
const OTHER_PARAMS: Array<string> = [
  "severity",
  "type",
  "seen",
  "sort",
  "search",
];

/*
 * The AI insights inbox. It opens with what asks for attention, the most
 * severe first; what is only noted is one click away and says why. It leads
 * with what to look at first — the finding that matters most, with what
 * OneUptime AI's triage concluded, the service behind most of them, and what
 * is new this week (InsightHighlights) — then a triage strip of per-status
 * counts (which is
 * also the status filter), one search/type/severity toolbar, and a single
 * aligned list where every finding reads as title-first with its status,
 * detection count and freshness in fixed right-hand columns.
 */
const AIInsightsPage: FunctionComponent<AIInsightsPageProps> = (
  props: AIInsightsPageProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const scope: AIInsightsInboxScope | undefined = props.scope;
  /*
   * What the scope narrows the list to. The reads follow this alone, not
   * the scope's words: a product that swaps its empty state's words (the
   * Profiler, while its switch is off) does not read the list again.
   */
  const scopeInsightTypes: ReadonlyArray<AIInsightType> | undefined =
    scope?.insightTypes;
  const insightTypes: ReadonlyArray<AIInsightType> =
    scopeInsightTypes || ALL_INSIGHT_TYPES;
  const firstView: InsightFirstView = scope
    ? PRODUCT_FIRST_VIEW
    : WHAT_ASKS_FIRST_VIEW;
  const settingsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[scope?.settingsPage || PageMap.AI_INSIGHTS_SETTINGS] as Route,
  );

  const [insights, setInsights] = useState<Array<AIInsight>>([]);
  /*
   * The fix tasks of the insights shown, read together: an insight with
   * one says where it stands ("Task in progress", "Task failed").
   */
  const fixTasks: InsightFixTasks = useInsightFixTasks(
    insights.map((insight: AIInsight): string | undefined => {
      return insight.fixAiRunId?.toString();
    }),
  );
  // How many insights wait behind each of the rows, by the row's id.
  const [relatedCounts, setRelatedCounts] = useState<Map<string, number>>(
    new Map(),
  );
  const [totalCount, setTotalCount] = useState<number>(0);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isLoadingMore, setIsLoadingMore] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [busyIds, setBusyIds] = useState<Set<string>>(new Set());
  const [isBulkWorking, setIsBulkWorking] = useState<boolean>(false);
  const [bulkProgress, setBulkProgress] =
    useState<BulkInsightTriageProgress | null>(null);
  const selectAllRef: React.RefObject<HTMLInputElement> =
    useRef<HTMLInputElement>(null);
  /*
   * Append failures get their own inline error so a transient blip on Load
   * More never unmounts the rows that already loaded.
   */
  const [loadMoreError, setLoadMoreError] = useState<string | null>(null);

  /*
   * Per-status totals for the triage strip. null means "no numbers to show" —
   * the counts are a nicety, so a failed count request quietly renders an
   * em dash instead of taking the page down with it.
   */
  const [statusCounts, setStatusCounts] = useState<Record<
    string,
    number
  > | null>(null);
  const [isLoadingCounts, setIsLoadingCounts] = useState<boolean>(true);

  const [statusFilter, setStatusFilter] = useState<string>(() => {
    const isOtherwiseSet: boolean = OTHER_PARAMS.some(
      (paramName: string): boolean => {
        return Boolean(Navigation.getQueryStringByName(paramName));
      },
    );
    return readFilterParam(
      "status",
      [ALL_FILTER_VALUE, ...Object.values(AIInsightStatus)],
      getUnsaidStatus(firstView, isOtherwiseSet),
    );
  });
  const [severityFilter, setSeverityFilter] = useState<string>(() => {
    return readFilterParam("severity", Object.values(AIInsightSeverity));
  });
  const [typeFilter, setTypeFilter] = useState<string>(() => {
    return readFilterParam("type", [...insightTypes]);
  });
  /*
   * "Any time" is the same "All" sentinel the other filters use, so the bar's
   * one unfilteredValue covers it too.
   */
  const [seenWithinFilter, setSeenWithinFilter] =
    useState<InsightSeenWithinValue>(() => {
      return parseInsightSeenWithin(Navigation.getQueryStringByName("seen"));
    });
  const [sortValue, setSortValue] = useState<InsightSortValue>(() => {
    return parseInsightSort(
      Navigation.getQueryStringByName("sort"),
      firstView.sort,
    );
  });
  const [searchText, setSearchText] = useState<string>(() => {
    return Navigation.getQueryStringByName("search") || "";
  });
  // Seeded from the URL too so the very first fetch already applies it.
  const [debouncedSearchText, setDebouncedSearchText] = useState<string>(() => {
    return (Navigation.getQueryStringByName("search") || "").trim();
  });

  // Reflect the current filters back into the URL (see readFilterParam).
  useEffect(() => {
    const others: Record<string, string | null> = {
      severity: severityFilter === ALL_FILTER_VALUE ? null : severityFilter,
      type: typeFilter === ALL_FILTER_VALUE ? null : typeFilter,
      seen:
        seenWithinFilter === InsightSeenWithinValue.AnyTime
          ? null
          : seenWithinFilter,
      sort: sortValue === firstView.sort ? null : sortValue,
      search: debouncedSearchText || null,
    };
    const unsaidStatus: string = getUnsaidStatus(
      firstView,
      Object.values(others).some(Boolean),
    );
    Navigation.setQueryString({
      status: statusFilter === unsaidStatus ? null : statusFilter,
      ...others,
    });
  }, [
    firstView,
    statusFilter,
    severityFilter,
    typeFilter,
    seenWithinFilter,
    sortValue,
    debouncedSearchText,
  ]);

  // Debounce the title search so typing does not fire a request per key.
  useEffect(() => {
    const timeout: ReturnType<typeof setTimeout> = setTimeout(() => {
      setDebouncedSearchText(searchText.trim());
    }, 400);
    return () => {
      clearTimeout(timeout);
    };
  }, [searchText]);

  /*
   * The order is not a filter: it narrows nothing, and Clear keeps it. Nor
   * is the status the page opens with, until a person adds to it.
   */
  const hasActiveFilters: boolean = Boolean(
    ![ALL_FILTER_VALUE, firstView.status].includes(statusFilter) ||
      severityFilter !== ALL_FILTER_VALUE ||
      typeFilter !== ALL_FILTER_VALUE ||
      seenWithinFilter !== InsightSeenWithinValue.AnyTime ||
      debouncedSearchText,
  );

  type ClearFiltersFunction = () => void;

  const clearFilters: ClearFiltersFunction = (): void => {
    setStatusFilter(ALL_FILTER_VALUE);
    setSeverityFilter(ALL_FILTER_VALUE);
    setTypeFilter(ALL_FILTER_VALUE);
    setSeenWithinFilter(InsightSeenWithinValue.AnyTime);
    setSearchText("");
    setDebouncedSearchText("");
  };

  /*
   * Everything except status, which the caller supplies — the list adds the
   * status it shows, and the triage strip counts every status at once.
   */
  type BuildQueryFunction = (status: string | null) => Query<AIInsight>;

  const buildQuery: BuildQueryFunction = useCallback(
    (status: string | null): Query<AIInsight> => {
      const query: Query<AIInsight> = {};

      if (status) {
        (query as Record<string, unknown>)["status"] = status;
      }

      if (severityFilter !== ALL_FILTER_VALUE) {
        (query as Record<string, unknown>)["severity"] = severityFilter;
      }

      if (typeFilter !== ALL_FILTER_VALUE) {
        (query as Record<string, unknown>)["insightType"] = typeFilter;
      } else if (scopeInsightTypes) {
        (query as Record<string, unknown>)["insightType"] = new Includes([
          ...scopeInsightTypes,
        ]);
      }

      if (debouncedSearchText) {
        (query as Record<string, unknown>)["title"] = new Search(
          debouncedSearchText,
        );
      }

      const seenWithin: GreaterThanOrEqual<Date> | null =
        getInsightSeenWithinFilter(
          seenWithinFilter,
          OneUptimeDate.getCurrentDate(),
        );

      if (seenWithin) {
        (query as Record<string, unknown>)["lastSeenAt"] = seenWithin;
      }

      return query;
    },
    [
      severityFilter,
      typeFilter,
      seenWithinFilter,
      debouncedSearchText,
      scopeInsightTypes,
    ],
  );

  /*
   * Guards against out-of-order responses: a Load More issued just before a
   * filter change could otherwise land after the filter's fresh page and
   * append rows from the previous query onto the new list. Every fetch takes
   * a ticket; only the latest ticket may write state.
   */
  const fetchGenerationRef: React.MutableRefObject<number> = useRef<number>(0);
  const countGenerationRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchInsights: (options: {
    skip: number;
    append: boolean;
  }) => Promise<void> = useCallback(
    async (options: { skip: number; append: boolean }): Promise<void> => {
      const generation: number = ++fetchGenerationRef.current;

      if (options.append) {
        setIsLoadingMore(true);
      } else {
        setIsLoading(true);
      }

      try {
        const result: ListResult<AIInsight> = await ModelAPI.getList<AIInsight>(
          {
            modelType: AIInsight,
            query: buildQuery(
              statusFilter === ALL_FILTER_VALUE ? null : statusFilter,
            ),
            limit: INSIGHTS_PER_PAGE,
            skip: options.skip,
            select: {
              _id: true,
              insightType: true,
              title: true,
              serviceName: true,
              telemetryServiceId: true,
              resourceType: true,
              resourceId: true,
              telemetryExceptionId: true,
              metricName: true,
              severity: true,
              status: true,
              humanVerdict: true,
              // Why it is only noted.
              classification: true,
              humanVerdictAt: true,
              evidence: true,
              firstSeenAt: true,
              lastSeenAt: true,
              occurrenceCount: true,
              // Its fix task's state is its status's words.
              fixAiRunId: true,
            },
            /*
             * Every order ends on the id, and the id is a tiebreaker, not
             * decoration: the scanner stamps ONE lastSeenAt per project scan,
             * so every live insight in a project carries the same timestamp
             * to the millisecond. Ordering by a column that is tied across
             * the whole page leaves Postgres free to return the rows in a
             * different order per request, and offset pagination over a
             * reshuffling order silently SKIPS rows — the de-dupe below only
             * catches the opposite case (a row repeating). See
             * InsightListOrdering.getInsightSort.
             */
            sort: getInsightSort(sortValue),
          },
        );

        if (generation !== fetchGenerationRef.current) {
          // A newer fetch superseded this one — drop the stale response.
          return;
        }

        setTotalCount(result.count);
        if (!options.append) {
          setSelectedIds(new Set());
        }
        setInsights((current: Array<AIInsight>) => {
          if (!options.append) {
            return result.data;
          }
          /*
           * De-duplicate by id: the list is offset-paginated on lastSeenAt,
           * which the scanner bumps on every re-detection, so a row already
           * on screen can slide back into the appended window. Without this
           * the same row renders twice (with a duplicate React key).
           */
          const seenIds: Set<string> = new Set(
            current.map((item: AIInsight) => {
              return item.id?.toString() || "";
            }),
          );
          return [
            ...current,
            ...result.data.filter((item: AIInsight) => {
              return !seenIds.has(item.id?.toString() || "");
            }),
          ];
        });
        setError(null);
        setLoadMoreError(null);

        countRelatedInsights(result.data)
          .then((counts: Map<string, number>) => {
            setRelatedCounts((current: Map<string, number>) => {
              return new Map([...current, ...counts]);
            });
          })
          .catch(() => {
            // A row says nothing of what waits behind it.
          });
      } catch (err) {
        if (generation === fetchGenerationRef.current) {
          if (options.append) {
            setLoadMoreError(API.getFriendlyMessage(err));
          } else {
            setError(API.getFriendlyMessage(err));
          }
        }
      } finally {
        if (generation === fetchGenerationRef.current) {
          setIsLoading(false);
          setIsLoadingMore(false);
        }
      }
    },
    [buildQuery, statusFilter, sortValue],
  );

  const fetchStatusCounts: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const generation: number = ++countGenerationRef.current;
      setIsLoadingCounts(true);

      try {
        /*
         * Every bucket in one read: the insights the filters find, counted
         * by status (#12442). All is every group; each status its own.
         */
        const groups: CountByGroupResult =
          await ModelAPI.countByGroup<AIInsight>({
            modelType: AIInsight,
            query: buildQuery(null),
            groupBy: INSIGHT_STATUS_COUNTS_GROUP_BY,
          });

        if (generation !== countGenerationRef.current) {
          return;
        }

        setStatusCounts(
          countInsightStatusBuckets({
            groups: groups.groups,
            bucketValues: STATUS_SUMMARY_DEFINITIONS.map(
              (definition: StatusSummaryDefinition): string => {
                return definition.value;
              },
            ),
            allValue: ALL_FILTER_VALUE,
          }),
        );
      } catch {
        if (generation === countGenerationRef.current) {
          setStatusCounts(null);
        }
      } finally {
        if (generation === countGenerationRef.current) {
          setIsLoadingCounts(false);
        }
      }
    }, [buildQuery]);

  useEffect(() => {
    fetchInsights({ skip: 0, append: false }).catch(() => {
      // handled inside fetchInsights
    });
  }, [fetchInsights]);

  // Counts do not depend on the status filter — that is what they label.
  useEffect(() => {
    fetchStatusCounts().catch(() => {
      // handled inside fetchStatusCounts
    });
  }, [fetchStatusCounts]);

  type RefreshFunction = () => void;

  const refresh: RefreshFunction = (): void => {
    fetchInsights({ skip: 0, append: false }).catch(() => {
      // handled inside fetchInsights
    });
    fetchStatusCounts().catch(() => {
      // handled inside fetchStatusCounts
    });
  };

  const selectedInsights: Array<AIInsight> = useMemo((): Array<AIInsight> => {
    if (selectedIds.size === 0) {
      return [];
    }
    return insights.filter((item: AIInsight): boolean => {
      const id: string = item.id?.toString() || "";
      return Boolean(id && selectedIds.has(id));
    });
  }, [insights, selectedIds]);

  const dismissibleSelected: Array<AIInsight> =
    useMemo((): Array<AIInsight> => {
      return selectedInsights.filter(canDismissInsight);
    }, [selectedInsights]);

  const resolvableSelected: Array<AIInsight> = useMemo((): Array<AIInsight> => {
    return selectedInsights.filter(canResolveInsight);
  }, [selectedInsights]);

  const allVisibleSelected: boolean =
    insights.length > 0 && selectedInsights.length === insights.length;
  const someVisibleSelected: boolean =
    selectedInsights.length > 0 && !allVisibleSelected;

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected]);

  const toggleSelectInsight: (insightId: string) => void = useCallback(
    (insightId: string): void => {
      if (!insightId) {
        return;
      }
      setSelectedIds((current: Set<string>): Set<string> => {
        const next: Set<string> = new Set(current);
        if (next.has(insightId)) {
          next.delete(insightId);
        } else {
          next.add(insightId);
        }
        return next;
      });
    },
    [],
  );

  const toggleSelectAll: () => void = useCallback((): void => {
    if (allVisibleSelected) {
      setSelectedIds(new Set());
      return;
    }
    const next: Set<string> = new Set();
    for (const item of insights) {
      const id: string = item.id?.toString() || "";
      if (id) {
        next.add(id);
      }
    }
    setSelectedIds(next);
  }, [allVisibleSelected, insights]);

  const applySnapshotsLocally: (
    snapshots: Array<InsightTriageSnapshot>,
  ) => void = useCallback((snapshots: Array<InsightTriageSnapshot>): void => {
    const byId: Map<string, InsightTriageSnapshot> = new Map();
    for (const snapshot of snapshots) {
      byId.set(snapshot.insightId, snapshot);
    }
    setInsights((current: Array<AIInsight>): Array<AIInsight> => {
      return current.map((item: AIInsight): AIInsight => {
        const id: string = item.id?.toString() || "";
        const snapshot: InsightTriageSnapshot | undefined = byId.get(id);
        if (!snapshot) {
          return item;
        }
        return cloneInsightWithState(item, {
          status: snapshot.status,
          humanVerdict: snapshot.humanVerdict,
        });
      });
    });
  }, []);

  const handleUndoSingle: (snapshot: InsightTriageSnapshot) => Promise<void> =
    useCallback(
      async (snapshot: InsightTriageSnapshot): Promise<void> => {
        applySnapshotsLocally([snapshot]);
        try {
          await restoreInsightFromSnapshot(snapshot);
          fetchStatusCounts().catch(() => {
            // counts are best-effort
          });
        } catch (err) {
          Toast.error(API.getFriendlyMessage(err));
          fetchInsights({ skip: 0, append: false }).catch(() => {
            // handled inside fetchInsights
          });
        }
      },
      [applySnapshotsLocally, fetchInsights, fetchStatusCounts],
    );

  const handleUndoBulk: (
    snapshots: Array<InsightTriageSnapshot>,
  ) => Promise<void> = useCallback(
    async (snapshots: Array<InsightTriageSnapshot>): Promise<void> => {
      applySnapshotsLocally(snapshots);
      const result: BulkActionRunResult<InsightTriageSnapshot> =
        await runBulkInsightUndo({ snapshots });
      fetchStatusCounts().catch(() => {
        // counts are best-effort
      });
      if (result.failed.length > 0) {
        Toast.error(
          translator.translatePlural(
            {
              one: "Could not undo {{count}} insight",
              other: "Could not undo {{count}} insights",
            },
            result.failed.length,
          ),
          {
            description: result.failed[0]?.failedMessage,
          },
        );
        fetchInsights({ skip: 0, append: false }).catch(() => {
          // handled inside fetchInsights
        });
      }
    },
    [applySnapshotsLocally, fetchInsights, fetchStatusCounts, translator],
  );

  const handleQuickAction: (
    insight: AIInsight,
    action: InsightQuickTriageAction,
  ) => Promise<void> = useCallback(
    async (
      insight: AIInsight,
      action: InsightQuickTriageAction,
    ): Promise<void> => {
      const insightId: string = insight.id?.toString() || "";
      if (!insightId) {
        return;
      }

      const snapshot: InsightTriageSnapshot = captureInsightSnapshot(insight);

      setBusyIds((current: Set<string>): Set<string> => {
        const next: Set<string> = new Set(current);
        next.add(insightId);
        return next;
      });

      setInsights((current: Array<AIInsight>): Array<AIInsight> => {
        return current.map((item: AIInsight): AIInsight => {
          if (item.id?.toString() !== insightId) {
            return item;
          }
          return applyOptimisticInsightAction(item, action);
        });
      });

      try {
        await postInsightTriageAction(insightId, action);
        fetchStatusCounts().catch(() => {
          // counts are best-effort
        });

        let toastTitle: string =
          translator.translateText("Insight resolved") || "Insight resolved";
        if (action === "confirm") {
          toastTitle =
            translator.translateText("Insight confirmed") ||
            "Insight confirmed";
        } else if (action === "dismiss") {
          toastTitle =
            translator.translateText("Insight dismissed") ||
            "Insight dismissed";
        }

        const undoSupported: boolean = canUndoInsightAction(action, snapshot);
        Toast.success(toastTitle, {
          dataTestId: "ai-insight-triage-toast",
          ...(undoSupported
            ? {
                action: {
                  title: translator.translateText("Undo") || "Undo",
                  onClick: () => {
                    handleUndoSingle(snapshot).catch(() => {
                      // handled inside handleUndoSingle
                    });
                  },
                },
              }
            : {}),
        });
      } catch (err) {
        applySnapshotsLocally([snapshot]);
        Toast.error(API.getFriendlyMessage(err));
      } finally {
        setBusyIds((current: Set<string>): Set<string> => {
          const next: Set<string> = new Set(current);
          next.delete(insightId);
          return next;
        });
      }
    },
    [applySnapshotsLocally, fetchStatusCounts, handleUndoSingle, translator],
  );

  const handleBulkAction: (action: InsightBulkTriageAction) => Promise<void> =
    useCallback(
      async (action: InsightBulkTriageAction): Promise<void> => {
        if (isBulkWorking) {
          return;
        }
        const targets: Array<AIInsight> =
          action === "dismiss" ? dismissibleSelected : resolvableSelected;
        if (targets.length === 0) {
          return;
        }

        const snapshotsById: Map<string, InsightTriageSnapshot> = new Map();
        const targetIds: Set<string> = new Set();
        for (const item of targets) {
          const snapshot: InsightTriageSnapshot = captureInsightSnapshot(item);
          if (snapshot.insightId) {
            snapshotsById.set(snapshot.insightId, snapshot);
            targetIds.add(snapshot.insightId);
          }
        }

        setIsBulkWorking(true);
        setBulkProgress({ completed: 0, total: targets.length });
        setSelectedIds(new Set());

        setInsights((current: Array<AIInsight>): Array<AIInsight> => {
          return current.map((item: AIInsight): AIInsight => {
            const id: string = item.id?.toString() || "";
            if (!targetIds.has(id)) {
              return item;
            }
            return applyOptimisticInsightAction(item, action);
          });
        });

        try {
          const result: BulkActionRunResult<AIInsight> =
            await runBulkInsightTriage({
              insights: targets,
              action: action,
              onProgress: setBulkProgress,
            });

          if (result.failed.length > 0) {
            const failedSnapshots: Array<InsightTriageSnapshot> = result.failed
              .map((entry: BulkActionFailed<AIInsight>) => {
                return snapshotsById.get(entry.item.id?.toString() || "");
              })
              .filter(
                (
                  item: InsightTriageSnapshot | undefined,
                ): item is InsightTriageSnapshot => {
                  return Boolean(item);
                },
              );
            applySnapshotsLocally(failedSnapshots);
          }

          fetchStatusCounts().catch(() => {
            // counts are best-effort
          });

          if (result.changed.length > 0) {
            const changedSnapshots: Array<InsightTriageSnapshot> =
              result.changed
                .map((item: AIInsight) => {
                  return snapshotsById.get(item.id?.toString() || "");
                })
                .filter(
                  (
                    item: InsightTriageSnapshot | undefined,
                  ): item is InsightTriageSnapshot => {
                    return Boolean(item);
                  },
                );

            const toastTitle: string =
              action === "dismiss"
                ? translator.translatePlural(
                    {
                      one: "Dismissed {{count}} insight",
                      other: "Dismissed {{count}} insights",
                    },
                    result.changed.length,
                  )
                : translator.translatePlural(
                    {
                      one: "Resolved {{count}} insight",
                      other: "Resolved {{count}} insights",
                    },
                    result.changed.length,
                  );

            Toast.success(toastTitle, {
              dataTestId: "ai-insights-bulk-toast",
              action: {
                title: translator.translateText("Undo") || "Undo",
                onClick: () => {
                  handleUndoBulk(changedSnapshots).catch(() => {
                    // handled inside handleUndoBulk
                  });
                },
              },
            });
          }

          if (result.failed.length > 0) {
            Toast.error(
              translator.translatePlural(
                {
                  one: "Could not update {{count}} insight",
                  other: "Could not update {{count}} insights",
                },
                result.failed.length,
              ),
              {
                description: result.failed[0]?.failedMessage,
              },
            );
          }
        } finally {
          setIsBulkWorking(false);
          setBulkProgress(null);
        }
      },
      [
        applySnapshotsLocally,
        dismissibleSelected,
        fetchStatusCounts,
        handleUndoBulk,
        isBulkWorking,
        resolvableSelected,
        translator,
      ],
    );

  const statusBuckets: Array<InsightStatusBucket> =
    STATUS_SUMMARY_DEFINITIONS.map((definition: StatusSummaryDefinition) => {
      return {
        label: definition.label,
        value: definition.value,
        dotClassName: definition.dotClassName,
        count: statusCounts ? statusCounts[definition.value] ?? null : null,
      };
    });

  type GetListHeaderFunction = () => ReactElement;

  /*
   * The column labels the wide layout's right-hand columns line up under.
   * Gated at xl, in step with InsightListItem and InsightListSkeleton — at lg
   * the page's 15rem side menu leaves the title column too narrow to hold a
   * title, and the three gates must flip together or the header desyncs from
   * the rows it labels.
   */
  const getListHeader: GetListHeaderFunction = (): ReactElement => {
    const isSelectable: boolean = !isLoading && insights.length > 0;
    return (
      <div className="flex items-center gap-4 border-b border-gray-100 bg-gray-50 px-4 py-2.5 text-xs font-medium uppercase tracking-wide text-gray-500">
        {isSelectable ? (
          <input
            ref={selectAllRef}
            type="checkbox"
            checked={allVisibleSelected}
            onChange={toggleSelectAll}
            data-testid="ai-insights-select-all"
            aria-label={
              translator.translateText("Select all visible insights") as string
            }
            className="h-4 w-4 flex-shrink-0 cursor-pointer rounded border-gray-300 text-indigo-600 focus:ring-indigo-500"
          />
        ) : (
          <span className="h-4 w-4 flex-shrink-0" />
        )}
        <span className="flex-1">{translator.translateText("Insight")}</span>
        <span className="max-xl:hidden w-52 flex-shrink-0 xl:block">
          {translator.translateText("Status")}
        </span>
        <span className="max-xl:hidden w-24 flex-shrink-0 text-right xl:block">
          {translator.translateText("Detections")}
        </span>
        <span className="max-xl:hidden w-36 flex-shrink-0 text-right xl:block">
          {translator.translateText("Last seen")}
        </span>
        <span className="max-xl:hidden w-5 flex-shrink-0 xl:block" />
      </div>
    );
  };

  /*
   * An empty state that stays inside the list's frame, rather than the tall
   * shared one, so that the tiles and filters above it do not jump when the
   * list empties out.
   */
  type GetEmptyFrameFunction = (content: {
    icon: IconProp;
    title: string;
    description: string;
    button: ReactElement | undefined;
  }) => ReactElement;

  const getEmptyFrame: GetEmptyFrameFunction = (content: {
    icon: IconProp;
    title: string;
    description: string;
    button: ReactElement | undefined;
  }): ReactElement => {
    return (
      <div className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm">
        <div className="flex flex-col items-center px-6 py-16 text-center">
          <span className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-full bg-gray-100 text-gray-400">
            <Icon icon={content.icon} className="h-6 w-6" />
          </span>
          <h3 className="mt-4 text-sm font-semibold text-gray-900">
            {translator.translateText(content.title)}
          </h3>
          <p className="mt-1 max-w-sm text-sm text-gray-500">
            {translator.translateText(content.description)}
          </p>
          {content.button ? (
            <div className="mt-5">{content.button}</div>
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  /*
   * The page as it opens, with no insight in it: nothing asks for attention,
   * or there is no insight at all, which the counts say (isFirstRun). Until
   * they are read the list is still loading.
   */
  const isNothingAsking: boolean =
    insights.length === 0 &&
    !hasActiveFilters &&
    statusFilter !== ALL_FILTER_VALUE;
  const isFirstRunUnknown: boolean =
    isNothingAsking && isLoadingCounts && statusCounts === null;

  type GetContentFunction = () => ReactElement;

  const getContent: GetContentFunction = (): ReactElement => {
    // Full-page error only when there is nothing loaded to keep on screen.
    if (error && insights.length === 0) {
      return <ErrorMessage message={error} onRefreshClick={refresh} />;
    }

    /*
     * role="status" replaces what the old ComponentLoader announced: every
     * tile click and every debounced keystroke swaps the whole list, and the
     * skeleton itself is aria-hidden, so without this a screen reader user
     * would get no word that anything was happening (WCAG 4.1.3).
     */
    if (isLoading || isFirstRunUnknown) {
      return (
        <div
          role="status"
          aria-live="polite"
          className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
        >
          <span className="sr-only">
            {translator.translateText("Loading insights…")}
          </span>
          {getListHeader()}
          <InsightListSkeleton rowCount={SKELETON_ROW_COUNT} />
        </div>
      );
    }

    if (isNothingAsking) {
      return getEmptyFrame({
        icon: IconProp.CheckCircle,
        title: translationKey("Nothing needs your attention"),
        description: translationKey(
          "Problems that last come here, the most severe first. What can wait, and what came and went, is under Noted.",
        ),
        button: statusCounts?.[AIInsightStatus.Detected] ? (
          <Button
            title="Show Noted"
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            onClick={() => {
              setStatusFilter(AIInsightStatus.Detected);
            }}
          />
        ) : undefined,
      });
    }

    if (insights.length === 0 && !hasActiveFilters) {
      return (
        <EmptyState
          id="ai-insights-empty-state"
          icon={IconProp.LightBulb}
          showSolidBackground={true}
          /*
           * The whole page on a first run: tall on a laptop, not a screen
           * and a half of white on a phone.
           */
          size={EmptyStateSize.Page}
          title={scope?.emptyTitle || "No insights yet"}
          description={
            scope?.emptyDescription ||
            "OneUptime AI watches this project's telemetry and files a quiet insight when something looks off. It never pages anyone."
          }
          footer={
            /*
             * The page's one way on, drawn as a button: the OUTLINE style
             * once had no border, so it read as a line of text.
             */
            <div>
              <Button
                title={scope ? "Go to AI Settings" : "Go to Insights Settings"}
                icon={IconProp.Settings}
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={() => {
                  Navigation.navigate(settingsRoute);
                }}
              />
            </div>
          }
        />
      );
    }

    if (insights.length === 0) {
      return getEmptyFrame({
        icon: IconProp.Search,
        title: translationKey("No insights match your filters"),
        description: translationKey(
          "Try a different status or severity, or clear your search to see everything OneUptime AI has found.",
        ),
        button: (
          <Button
            title="Clear Filters"
            icon={IconProp.Close}
            buttonStyle={ButtonStyleType.OUTLINE}
            buttonSize={ButtonSize.Small}
            onClick={clearFilters}
          />
        ),
      });
    }

    return (
      <div className="space-y-3">
        {error ? (
          <p className="text-sm text-red-700">
            <ErrorSentence
              template="Could not refresh insights: {{error}}"
              error={error}
            />
          </p>
        ) : (
          <></>
        )}

        {selectedInsights.length > 0 || isBulkWorking ? (
          <div
            data-testid="ai-insights-bulk-bar"
            role="region"
            aria-label={
              translator.translateText("Bulk insight actions") as string
            }
            className="sticky top-[calc(var(--app-header-height,0px)+0.5rem)] z-20 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-indigo-200 bg-indigo-50 px-4 py-2.5 shadow-sm"
          >
            <div className="flex items-center gap-2 text-sm font-medium text-gray-900">
              {isBulkWorking && bulkProgress ? (
                <span>
                  {translator.translateTemplate(
                    "Updating {{completed}} of {{total}}…",
                    {
                      completed: translator.formatNumber(
                        bulkProgress.completed,
                      ),
                      total: translator.formatNumber(bulkProgress.total),
                    },
                  )}
                </span>
              ) : (
                <span>
                  {translator.translatePlural(
                    {
                      one: "{{count}} selected",
                      other: "{{count}} selected",
                    },
                    selectedInsights.length,
                  )}
                </span>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                data-testid="ai-insights-bulk-dismiss"
                disabled={isBulkWorking || dismissibleSelected.length === 0}
                onClick={() => {
                  handleBulkAction("dismiss").catch(() => {
                    // handled inside handleBulkAction
                  });
                }}
                className={`inline-flex items-center gap-1.5 rounded-lg border border-rose-200 bg-white px-3 py-1.5 text-xs font-medium text-rose-700 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
                  {
                    isBusy: isBulkWorking,
                    isLocked: dismissibleSelected.length === 0,
                    hoverClassName: "hover:bg-rose-50",
                  },
                )}`}
              >
                <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                <span>
                  {translator.translateTemplate("Dismiss {{count}}", {
                    count: translator.formatNumber(dismissibleSelected.length),
                  })}
                </span>
              </button>
              <button
                type="button"
                data-testid="ai-insights-bulk-resolve"
                disabled={isBulkWorking || resolvableSelected.length === 0}
                onClick={() => {
                  handleBulkAction("resolve").catch(() => {
                    // handled inside handleBulkAction
                  });
                }}
                className={`inline-flex items-center gap-1.5 rounded-lg border border-gray-200 bg-white px-3 py-1.5 text-xs font-medium text-gray-700 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
                  {
                    isBusy: isBulkWorking,
                    isLocked: resolvableSelected.length === 0,
                    hoverClassName: "hover:bg-gray-50 hover:text-gray-900",
                  },
                )}`}
              >
                <Icon icon={IconProp.CheckCircle} className="h-3.5 w-3.5" />
                <span>
                  {translator.translateTemplate("Resolve {{count}}", {
                    count: translator.formatNumber(resolvableSelected.length),
                  })}
                </span>
              </button>
              <button
                type="button"
                data-testid="ai-insights-bulk-clear"
                disabled={isBulkWorking}
                onClick={() => {
                  setSelectedIds(new Set());
                }}
                className={`rounded-lg px-2.5 py-1.5 text-xs font-medium text-gray-600 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
                  {
                    isBusy: isBulkWorking,
                    hoverClassName: "hover:bg-white hover:text-gray-900",
                  },
                )}`}
              >
                {translator.translateText("Clear selection")}
              </button>
            </div>
          </div>
        ) : (
          <></>
        )}

        <div className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm">
          {getListHeader()}

          <ul className="divide-y divide-gray-100">
            {insights.map((item: AIInsight) => {
              const itemId: string = item.id?.toString() || "";
              return (
                <InsightListItem
                  key={itemId}
                  insight={item}
                  fixTask={
                    item.fixAiRunId
                      ? fixTasks.tasks.get(
                          item.fixAiRunId.toString().toLowerCase(),
                        )
                      : undefined
                  }
                  relatedCount={relatedCounts.get(itemId)}
                  viewPage={scope?.viewPage}
                  // One kind of insight here: no row says its kind.
                  isTypeShown={insightTypes.length > 1}
                  isSelected={Boolean(itemId && selectedIds.has(itemId))}
                  onToggleSelect={toggleSelectInsight}
                  onQuickAction={(
                    target: AIInsight,
                    action: InsightQuickTriageAction,
                  ) => {
                    handleQuickAction(target, action).catch(() => {
                      // handled inside handleQuickAction
                    });
                  }}
                  isBusy={Boolean(itemId && busyIds.has(itemId))}
                />
              );
            })}
          </ul>

          <div className="flex flex-col items-center justify-between gap-3 border-t border-gray-100 bg-gray-50 px-4 py-3 sm:flex-row">
            <p className="text-xs text-gray-500">
              <TranslatedSentence
                template={{
                  one: "Showing {{shown}} of {{total}} insight",
                  other: "Showing {{shown}} of {{total}} insights",
                }}
                count={totalCount}
                slots={{
                  shown: (
                    <span className="font-medium text-gray-700">
                      {translator.formatNumber(insights.length)}
                    </span>
                  ),
                  total: (
                    <span className="font-medium text-gray-700">
                      {translator.formatNumber(totalCount)}
                    </span>
                  ),
                }}
              />
            </p>

            {insights.length < totalCount ? (
              <Button
                title="Load More"
                icon={IconProp.ChevronDown}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                isLoading={isLoadingMore}
                onClick={() => {
                  fetchInsights({ skip: insights.length, append: true }).catch(
                    () => {
                      // handled inside fetchInsights
                    },
                  );
                }}
              />
            ) : (
              <></>
            )}
          </div>
        </div>

        {loadMoreError ? (
          <p className="text-center text-sm text-red-700">
            <ErrorSentence
              template="Could not load more insights: {{error}}"
              error={loadMoreError}
            />
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  };

  /*
   * A project with no insights at all, and nothing filtered: the five
   * status tiles would each read 0 and the filters would narrow nothing,
   * so the page is its empty state alone - what Insights are, and one way
   * on (Insights Settings). The intro above the list says what the empty
   * state says. As soon as there is one insight, or a filter from a shared
   * link, the inbox is drawn whole.
   */
  const isFirstRun: boolean =
    !hasActiveFilters &&
    !isLoading &&
    !error &&
    insights.length === 0 &&
    statusCounts !== null &&
    (statusCounts[ALL_FILTER_VALUE] || 0) === 0;

  if (isFirstRun) {
    return (
      <div className="space-y-5" data-testid="ai-insights-first-run">
        <AIPlanGate />
        {/*
         * The product's own page explains the product (ProductOnboarding);
         * an insights list scoped to one resource keeps its empty state.
         */}
        {scope ? (
          getContent()
        ) : (
          <ProductShowcase
            product={ProductKey.AIInsights}
            startButton={{
              title: "Go to Insights Settings",
              icon: IconProp.Settings,
              onClick: () => {
                Navigation.navigate(settingsRoute);
              },
            }}
          />
        )}
      </div>
    );
  }

  return (
    <div className="space-y-5">
      <AIPlanGate />

      {scope ? (
        <p className="max-w-3xl text-sm leading-6 text-gray-500">
          {translator.translateText(scope.intro)}
        </p>
      ) : (
        <p className="max-w-3xl text-sm leading-6 text-gray-500">
          {translator.translateText(
            "OneUptime AI watches your telemetry around the clock and tells you about problems before anyone is paged: new or spiking exceptions, error-log spikes, slower requests and metrics that drift. Insights never page and never open incidents.",
          )}{" "}
          {translator.translateText(
            "To be alerted when a finding happens again, open it and choose Create Monitor.",
          )}
        </p>
      )}

      {scope ? <></> : <InsightHighlights />}

      <InsightStatusSummary
        buckets={statusBuckets}
        selectedValue={statusFilter}
        isLoading={isLoadingCounts}
        onSelect={setStatusFilter}
      />

      <InsightFilterBar
        searchText={searchText}
        onSearchTextChange={setSearchText}
        typeOptions={getTypeFilterOptions(insightTypes)}
        typeValue={typeFilter}
        onTypeChange={setTypeFilter}
        isTypeFilterShown={insightTypes.length > 1}
        severityOptions={SEVERITY_FILTER_OPTIONS}
        severityValue={severityFilter}
        onSeverityChange={setSeverityFilter}
        seenWithinOptions={INSIGHT_SEEN_WITHIN_OPTIONS}
        seenWithinValue={seenWithinFilter}
        onSeenWithinChange={(value: string) => {
          setSeenWithinFilter(parseInsightSeenWithin(value));
        }}
        sortOptions={INSIGHT_SORT_OPTIONS}
        sortValue={sortValue}
        onSortChange={(value: string) => {
          setSortValue(parseInsightSort(value, firstView.sort));
        }}
        unfilteredValue={ALL_FILTER_VALUE}
        hasActiveFilters={hasActiveFilters}
        onClearFilters={clearFilters}
      />

      {getContent()}
    </div>
  );
};

export default AIInsightsPage;
