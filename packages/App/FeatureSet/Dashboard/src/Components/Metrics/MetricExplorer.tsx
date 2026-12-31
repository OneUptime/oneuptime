import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import MetricView from "./MetricView";
import AddToDashboardModal from "./AddToDashboardModal";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import OneUptimeDate from "Common/Types/Date";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import MetricExplorerUrl, {
  MetricExplorerUrlParam,
  SerializedMetricFormula,
  SerializedMetricQuery,
} from "Common/Utils/Metrics/MetricExplorerUrl";
import {
  buildFormulaConfigsFromSerializedFormulas,
  buildQueryConfigsFromSerializedQueries,
} from "./Utils/MetricConfigReconstruct";
import ExplorerLink from "./Utils/ExplorerLink";
import TimeRange from "Common/Types/Time/TimeRange";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import AutoRefreshControl from "../TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../TelemetryResource/useAutoRefresh";
import { AutoRefreshInterval } from "Common/Types/Dashboard/DashboardViewConfig";
import TelemetrySavedViewsControl from "../Telemetry/TelemetrySavedViewsControl";
import MetricSavedView from "Common/Models/DatabaseModels/MetricSavedView";
import Incident from "Common/Models/DatabaseModels/Incident";
import ChartTimeReferenceLineProps from "Common/UI/Components/Charts/Types/TimeReferenceLineProps";
import { buildTelemetryIncidentUrl } from "../Telemetry/TelemetryIncidentPrefill";
import {
  TraceMarkerContext,
  buildTraceTimeReferenceLine,
  parseTraceMarkerFromQuery,
} from "./Utils/TraceMetricMarker";
import TelemetrySavedViewState from "Common/Types/Telemetry/TelemetrySavedViewState";
import TelemetrySavedViewType from "Common/Types/Telemetry/TelemetrySavedViewType";
import Query from "Common/Types/BaseDatabase/Query";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import HintChip from "./HintChip";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import {
  CrossSignalPivotTarget,
  CrossSignalQueryParams,
  MetricScopeFilterExtraction,
  buildMetricExplorerPivotParams,
  extractScopeFiltersFromQueryConfigs,
  SERVICE_NAME_ATTRIBUTE_KEY,
  resolveServiceIdsByNames,
  resolveServiceNamesByIds,
} from "../../Utils/MetricsCrossSignalPivot";
import Includes from "Common/Types/BaseDatabase/Includes";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { DictionaryEntryValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import useEventTimeReferenceLines, {
  EventTimeReferenceLines,
} from "./Utils/UseEventTimeReferenceLines";
import InvestigationDrawer from "../Telemetry/InvestigationDrawer";
import MetricViewTimeRange from "./Utils/MetricViewTimeRange";
import {
  TimeRangeZoomProvider,
  TimeRangeZoomScope,
} from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatReaderNumber } from "Common/Types/DateLanguage";

const AUTO_REFRESH_STORAGE_KEY: string =
  "metric-explorer-auto-refresh-interval";
const SHOW_EVENTS_STORAGE_KEY: string = "metric-explorer-show-events";
const COMPARE_PREVIOUS_STORAGE_KEY: string = "metric-explorer-compare-previous";

// One toolbar-button idiom for the explorer's investigation row.
const TOOLBAR_BUTTON_CLASS_NAME: string =
  "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400";
const TOOLBAR_BUTTON_IDLE_CLASS_NAME: string =
  "text-gray-600 hover:bg-gray-100 hover:text-gray-900";
const TOOLBAR_BUTTON_ACTIVE_CLASS_NAME: string =
  "bg-indigo-50 text-indigo-700 shadow-sm ring-1 ring-inset ring-indigo-200";
const TOOLBAR_ACTION_BUTTON_CLASS_NAME: string =
  "inline-flex h-8 cursor-pointer select-none items-center gap-1.5 whitespace-nowrap rounded-md border border-gray-200 bg-white px-2.5 text-xs font-medium text-gray-600 shadow-sm transition-colors hover:border-gray-300 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400";

type ResolveRangeTokenFunction = (rangeToken: string) => InBetween<Date>;

// Resolve a relative token against "now" (re-anchors on every call).
const resolveRangeToken: ResolveRangeTokenFunction = (
  rangeToken: string,
): InBetween<Date> => {
  return RangeStartAndEndDateTimeUtil.getStartAndEndDate({
    range: rangeToken as TimeRange,
  });
};

type GetDefaultEmptyQueryConfigFunction = () => MetricQueryConfigData;

const getDefaultEmptyQueryConfig: GetDefaultEmptyQueryConfigFunction =
  (): MetricQueryConfigData => {
    return {
      id: ObjectID.generate().toString(),
      metricAliasData: {
        metricVariable: "a",
        title: "",
        description: "",
        legend: "",
        legendUnit: "",
      },
      metricQueryData: {
        filterData: {
          metricName: "",
          attributes: {},
          aggegationType: MetricsAggregationType.Avg,
        },
      },
    };
  };

const MetricExplorer: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const metricQueriesFromUrl: Array<SerializedMetricQuery> =
    getMetricQueriesFromQuery();

  const metricFormulasFromUrl: Array<SerializedMetricFormula> =
    getMetricFormulasFromQuery();

  /*
   * Initial time window resolution, in precedence order:
   *  1. `range` token → re-anchor to now (deep links stay rolling; the
   *     mount-time "now" is NOT frozen because refresh re-resolves it).
   *  2. absolute startTime/endTime → pinned Custom window (back-compat
   *     with older links and monitor breach deep links).
   *  3. nothing → the default rolling Past 1 Hour.
   */
  const rangeTokenFromUrl: string | undefined =
    MetricExplorerUrl.getValidRangeToken(
      Navigation.getQueryStringByName(MetricExplorerUrlParam.Range),
    );

  const absoluteWindowFromUrl: InBetween<Date> | null = getTimeRangeFromQuery();

  const initialRangeToken: string | undefined = rangeTokenFromUrl
    ? rangeTokenFromUrl
    : absoluteWindowFromUrl
      ? undefined
      : TimeRange.PAST_ONE_HOUR;

  const initialTimeRange: InBetween<Date> = initialRangeToken
    ? resolveRangeToken(initialRangeToken)
    : absoluteWindowFromUrl!;

  const initialQueryConfigs: Array<MetricQueryConfigData> =
    buildQueryConfigsFromSerializedQueries(metricQueriesFromUrl);

  const initialFormulaConfigs: Array<MetricFormulaConfigData> =
    buildFormulaConfigsFromSerializedFormulas(
      metricFormulasFromUrl,
      initialQueryConfigs.length,
    );

  const [metricViewData, setMetricViewData] = React.useState<MetricViewData>({
    startAndEndDate: initialTimeRange,
    rangeToken: initialRangeToken,
    queryConfigs:
      initialQueryConfigs.length > 0
        ? initialQueryConfigs
        : [getDefaultEmptyQueryConfig()],
    formulaConfigs: initialFormulaConfigs,
  });

  const lastSerializedStateRef: React.MutableRefObject<string> =
    useRef<string>("");

  useEffect(() => {
    const urlParams: Dictionary<string> =
      MetricExplorerUrl.buildQueryParamsFromMetricViewData(metricViewData);

    const serializedState: string = JSON.stringify(urlParams);

    if (serializedState === lastSerializedStateRef.current) {
      return;
    }

    const params: URLSearchParams = new URLSearchParams(window.location.search);

    for (const paramName of Object.values(MetricExplorerUrlParam)) {
      const paramValue: string | undefined = urlParams[paramName];

      if (paramValue !== undefined) {
        params.set(paramName, paramValue);
      } else {
        params.delete(paramName);
      }
    }

    params.delete("metricName");
    params.delete("attributes");
    params.delete("serviceName");
    // One-shot service scope — folded into metricQueries above.
    params.delete(MetricExplorerUrlParam.Services);

    const newQueryString: string = params.toString();
    const newUrl: string =
      newQueryString.length > 0
        ? `${window.location.pathname}?${newQueryString}`
        : window.location.pathname;

    window.history.replaceState({}, "", newUrl);

    lastSerializedStateRef.current = serializedState;
  }, [metricViewData]);

  /*
   * One-shot `services` param (cross-signal pivots from logs/traces carry
   * service scope as ObjectIDs — see toMetricsExplorerQueryParams).
   * Resolve ids -> names, fold into every query's resource.service.name
   * attribute filter, then drop the param so the scope lives on as
   * ordinary, user-editable filters. Ids that resolve to nothing are
   * reported, never silently discarded.
   */
  useEffect(() => {
    const servicesParam: string | null = Navigation.getQueryStringByName(
      MetricExplorerUrlParam.Services,
    );

    if (!servicesParam) {
      return;
    }

    const serviceIds: Array<string> =
      MetricExplorerUrl.parseServicesParam(servicesParam);

    if (serviceIds.length === 0) {
      return;
    }

    let isCancelled: boolean = false;

    const foldServicesIntoFilters: () => Promise<void> =
      async (): Promise<void> => {
        const namesById: Dictionary<string> =
          await resolveServiceNamesByIds(serviceIds);

        if (isCancelled) {
          return;
        }

        const serviceNames: Array<string> = serviceIds
          .map((serviceId: string): string => {
            return namesById[serviceId] || "";
          })
          .filter((serviceName: string): boolean => {
            return serviceName !== "";
          });

        /*
         * Services that do not resolve in this project simply drop out of
         * the fold; with nothing left to fold there is no filter to set.
         */
        if (serviceNames.length === 0) {
          return;
        }

        const serviceFilterValue: DictionaryEntryValue =
          serviceNames.length === 1
            ? (serviceNames[0] as string)
            : new Includes(serviceNames);

        setMetricViewData((previous: MetricViewData): MetricViewData => {
          return {
            ...previous,
            queryConfigs: previous.queryConfigs.map(
              (queryConfig: MetricQueryConfigData): MetricQueryConfigData => {
                return {
                  ...queryConfig,
                  metricQueryData: {
                    ...queryConfig.metricQueryData,
                    filterData: {
                      ...queryConfig.metricQueryData.filterData,
                      attributes: {
                        ...((queryConfig.metricQueryData.filterData[
                          "attributes"
                        ] as Dictionary<DictionaryEntryValue>) || {}),
                        [SERVICE_NAME_ATTRIBUTE_KEY]: serviceFilterValue,
                      },
                    },
                  },
                };
              },
            ),
          };
        });
      };

    void foldServicesIntoFilters();

    return () => {
      isCancelled = true;
    };
    // One-shot on mount: the param is consumed, not watched.
  }, []);

  /*
   * Refresh plumbing. A refresh re-anchors the relative token to now (the
   * moved end timestamp naturally misses the fetch cache), and bumps the
   * nonce so a PINNED window — whose fetch snapshot cannot otherwise
   * change — bypasses the aggregate result cache too.
   */
  const [refreshNonce, setRefreshNonce] = useState<number>(0);
  const [isFetchingResults, setIsFetchingResults] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);

  const handleRefresh: VoidFunction = useCallback((): void => {
    setMetricViewData((previous: MetricViewData): MetricViewData => {
      if (!previous.rangeToken) {
        return previous;
      }
      return {
        ...previous,
        startAndEndDate: resolveRangeToken(previous.rangeToken),
      };
    });
    setRefreshNonce((previous: number) => {
      return previous + 1;
    });
  }, []);

  const {
    autoRefreshInterval,
    setAutoRefreshInterval,
  }: {
    autoRefreshInterval: AutoRefreshInterval;
    setAutoRefreshInterval: (interval: AutoRefreshInterval) => void;
  } = useAutoRefresh({
    storageKey: AUTO_REFRESH_STORAGE_KEY,
    onRefresh: handleRefresh,
    defaultInterval: AutoRefreshInterval.OFF,
  });

  // -- Event overlays (incidents + alerts as chart time markers) --

  const [showEvents, setShowEvents] = useState<boolean>(() => {
    if (typeof window === "undefined") {
      return true;
    }
    return window.localStorage?.getItem(SHOW_EVENTS_STORAGE_KEY) !== "false";
  });

  const toggleShowEvents: VoidFunction = (): void => {
    setShowEvents((previous: boolean): boolean => {
      const next: boolean = !previous;
      if (typeof window !== "undefined") {
        window.localStorage?.setItem(SHOW_EVENTS_STORAGE_KEY, String(next));
      }
      return next;
    });
  };

  /*
   * Incident/alert/change-event markers for the charted window — shared
   * hook (also used by dashboard chart widgets and embedded metric
   * cards); the explorer adds its show/hide toggle on top.
   */
  const {
    lines: eventReferenceLines,
    markerCount: eventMarkerCount,
  }: EventTimeReferenceLines = useEventTimeReferenceLines({
    enabled: showEvents,
    window: metricViewData.startAndEndDate,
    queryConfigs: metricViewData.queryConfigs,
    refreshTick: refreshNonce,
  });

  /*
   * The in-context investigation panel for the window + filters on screen
   * when Investigate is clicked — companion signals and the log summary
   * without leaving the explorer.
   *
   * Snapshotted on the Investigate click, window and view data together,
   * the way every other opener does: auto-refresh re-resolves a rolling
   * window (and rebuilds metricViewData) on every tick, and a drawer
   * handed the live values would be re-pinned each time - dropping a zoom
   * or a range picked inside it, and refetching everything in it.
   */
  const [investigation, setInvestigation] = useState<{
    window: InBetween<Date>;
    viewData: MetricViewData;
  } | null>(null);

  // Compare-to-previous-period ghost overlays (persisted per browser).
  const [showCompare, setShowCompare] = useState<boolean>(() => {
    if (typeof window === "undefined") {
      return false;
    }
    return (
      window.localStorage?.getItem(COMPARE_PREVIOUS_STORAGE_KEY) === "true"
    );
  });

  const toggleShowCompare: VoidFunction = (): void => {
    setShowCompare((previous: boolean): boolean => {
      const next: boolean = !previous;
      if (typeof window !== "undefined") {
        window.localStorage?.setItem(
          COMPARE_PREVIOUS_STORAGE_KEY,
          String(next),
        );
      }
      return next;
    });
  };

  // -- Saved explorer views --

  const [headerError, setHeaderError] = useState<string>("");

  // A deep link (metricQueries param) must not be clobbered by the default view.
  const hasInitialUrlState: boolean = useMemo((): boolean => {
    return Boolean(
      Navigation.getQueryStringByName(MetricExplorerUrlParam.MetricQueries) ||
        /*
         * A pure service deep link ("metrics for service X") carries no
         * metricQueries — without this the default saved view would
         * clobber the incoming scope.
         */
        Navigation.getQueryStringByName(MetricExplorerUrlParam.Services),
    );
  }, []);

  const captureCurrentState: () => TelemetrySavedViewState =
    useCallback((): TelemetrySavedViewState => {
      /*
       * Persist the serializer's PLAIN shapes (never raw queryConfigs —
       * they can carry runtime function fields), plus the time selection:
       * the relative token when rolling, the absolute window when pinned.
       */
      const metricQueries: Array<SerializedMetricQuery> =
        metricViewData.queryConfigs
          .map((queryConfig: MetricQueryConfigData): SerializedMetricQuery => {
            return MetricExplorerUrl.buildSerializedMetricQuery(queryConfig);
          })
          .filter(MetricExplorerUrl.isMeaningfulMetricQuery);

      const metricFormulas: Array<SerializedMetricFormula> =
        metricViewData.formulaConfigs
          .map(
            (
              formulaConfig: MetricFormulaConfigData,
            ): SerializedMetricFormula => {
              return MetricExplorerUrl.buildSerializedMetricFormula(
                formulaConfig,
              );
            },
          )
          .filter(MetricExplorerUrl.isMeaningfulMetricFormula);

      const startValue: Date | undefined =
        metricViewData.startAndEndDate?.startValue;
      const endValue: Date | undefined =
        metricViewData.startAndEndDate?.endValue;

      const explorerConfig: JSONObject = {
        metricQueries: metricQueries,
        metricFormulas: metricFormulas,
        ...(metricViewData.rangeToken
          ? { rangeToken: metricViewData.rangeToken }
          : {}),
        ...(startValue && endValue
          ? {
              startTime: OneUptimeDate.toString(startValue),
              endTime: OneUptimeDate.toString(endValue),
            }
          : {}),
      } as unknown as JSONObject;

      return { explorerConfig };
    }, [metricViewData]);

  const applySavedViewState: (state: TelemetrySavedViewState) => void =
    useCallback((state: TelemetrySavedViewState): void => {
      const explorerConfig: JSONObject = (state.explorerConfig ||
        {}) as JSONObject;

      /*
       * Round-trip the stored arrays through the URL parsers so saved
       * views get the exact same defensive sanitization as deep links.
       */
      const metricQueries: Array<SerializedMetricQuery> =
        MetricExplorerUrl.parseMetricQueriesParam(
          JSON.stringify(explorerConfig["metricQueries"] || []),
        );
      const metricFormulas: Array<SerializedMetricFormula> =
        MetricExplorerUrl.parseMetricFormulasParam(
          JSON.stringify(explorerConfig["metricFormulas"] || []),
        );

      const queryConfigs: Array<MetricQueryConfigData> =
        buildQueryConfigsFromSerializedQueries(metricQueries);
      const formulaConfigs: Array<MetricFormulaConfigData> =
        buildFormulaConfigsFromSerializedFormulas(
          metricFormulas,
          queryConfigs.length,
        );

      const savedRangeToken: string | undefined =
        MetricExplorerUrl.getValidRangeToken(explorerConfig["rangeToken"]);

      let startAndEndDate: InBetween<Date> | null = null;

      if (!savedRangeToken) {
        const startRaw: unknown = explorerConfig["startTime"];
        const endRaw: unknown = explorerConfig["endTime"];
        if (
          typeof startRaw === "string" &&
          typeof endRaw === "string" &&
          OneUptimeDate.isValidDateString(startRaw) &&
          OneUptimeDate.isValidDateString(endRaw)
        ) {
          startAndEndDate = new InBetween<Date>(
            OneUptimeDate.fromString(startRaw),
            OneUptimeDate.fromString(endRaw),
          );
        }
      }

      // Token re-anchors to now; missing/invalid window → default rolling hour.
      const effectiveRangeToken: string | undefined = savedRangeToken
        ? savedRangeToken
        : startAndEndDate
          ? undefined
          : TimeRange.PAST_ONE_HOUR;

      setMetricViewData({
        startAndEndDate: effectiveRangeToken
          ? resolveRangeToken(effectiveRangeToken)
          : startAndEndDate,
        rangeToken: effectiveRangeToken,
        queryConfigs:
          queryConfigs.length > 0
            ? queryConfigs
            : [getDefaultEmptyQueryConfig()],
        formulaConfigs: formulaConfigs,
      });
    }, []);

  // -- Header actions --

  /*
   * The explorer's window as a picker range: its preset while it rolls,
   * the pinned window otherwise (a zoom, a custom pick, an absolute deep
   * link). Derived, never stored twice: the picker shows it and the page
   * zoom compares against it, so a zoom lasts exactly as long as the
   * explorer stays on the window the zoom picked.
   */
  const timeRange: RangeStartAndEndDateTime =
    MetricViewTimeRange.fromData(metricViewData);

  /*
   * Every change of window that does not come from the charts' own data
   * lands here: the picker, and (through the page zoom below) a chart
   * drag or its double-click reset. A preset re-anchors to now and keeps
   * rolling; a custom window is pinned. Written as an update of the
   * latest state, so a gesture can never write back a stale copy of the
   * queries next to its window.
   */
  const handleTimeRangePicked: (value: RangeStartAndEndDateTime) => void =
    useCallback((value: RangeStartAndEndDateTime): void => {
      if (value.range === TimeRange.CUSTOM) {
        const pickedWindow: InBetween<Date> | undefined = value.startAndEndDate;

        if (pickedWindow) {
          setMetricViewData((previous: MetricViewData): MetricViewData => {
            return {
              ...previous,
              rangeToken: undefined,
              startAndEndDate: pickedWindow,
            };
          });
        }
        return;
      }

      const rangeToken: TimeRange = value.range;
      const resolvedWindow: InBetween<Date> = resolveRangeToken(rangeToken);

      setMetricViewData((previous: MetricViewData): MetricViewData => {
        return {
          ...previous,
          rangeToken: rangeToken,
          startAndEndDate: resolvedWindow,
        };
      });
    }, []);

  /*
   * Cross-signal pivot: open the logs/traces explorer scoped to the
   * CURRENT view — the resolved window plus the attribute equality
   * filters shared by the queries (service-name filters resolve to
   * Service ids so the target's primaryEntityId facet matches). Filters
   * the target grammar cannot carry are left behind; any failure along the
   * way degrades to the plain window-only pivot rather than blocking
   * navigation.
   */
  const navigateToSignalWithCurrentWindow: (
    pageMap: PageMap,
  ) => Promise<void> = async (pageMap: PageMap): Promise<void> => {
    const route: Route = RouteUtil.populateRouteParams(RouteMap[pageMap]!);
    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      route,
    );

    try {
      const target: CrossSignalPivotTarget =
        pageMap === PageMap.TRACES ? "traces" : "logs";

      const extraction: MetricScopeFilterExtraction =
        extractScopeFiltersFromQueryConfigs(metricViewData.queryConfigs);

      // Best-effort (cached, empty on failure) — see MetricsCrossSignalPivot.
      const serviceIdsByName: Dictionary<string> | undefined =
        extraction.serviceNames.length > 0
          ? await resolveServiceIdsByNames(extraction.serviceNames)
          : undefined;

      const pivot: CrossSignalQueryParams = buildMetricExplorerPivotParams({
        target,
        metricViewData,
        serviceIdsByName,
      });

      for (const paramName of Object.keys(pivot.params)) {
        targetUrl.addQueryParam(
          paramName,
          pivot.params[paramName] as string,
          true,
        );
      }
    } catch {
      const startValue: Date | undefined =
        metricViewData.startAndEndDate?.startValue;
      const endValue: Date | undefined =
        metricViewData.startAndEndDate?.endValue;

      if (startValue && endValue) {
        targetUrl.addQueryParam("range", TimeRange.CUSTOM, true);
        targetUrl.addQueryParam(
          "start",
          OneUptimeDate.toString(startValue),
          true,
        );
        targetUrl.addQueryParam("end", OneUptimeDate.toString(endValue), true);
      }
    }

    Navigation.navigate(targetUrl);
  };

  /*
   * "Create monitor from this view": Monitor Create parses the same
   * serializer params (metricQueries/metricFormulas + window) and
   * pre-seeds a Metric monitor.
   */
  const navigateToCreateMonitor: VoidFunction = (): void => {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.MONITOR_CREATE]!,
    );
    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      route,
    );

    const urlParams: Dictionary<string> =
      MetricExplorerUrl.buildQueryParamsFromMetricViewData(metricViewData);

    for (const paramName of Object.keys(urlParams)) {
      targetUrl.addQueryParam(paramName, urlParams[paramName] as string, true);
    }

    Navigation.navigate(targetUrl);
  };

  const [showAddToDashboardModal, setShowAddToDashboardModal] =
    useState<boolean>(false);

  const addToDashboardGate: PermissionGateResult = useMemo(() => {
    return PermissionGate.check(new Dashboard(), ModelAction.Update);
  }, []);

  const canDeclareIncident: boolean = useMemo(() => {
    return PermissionGate.check(new Incident(), ModelAction.Create).isAllowed;
  }, []);

  /*
   * When opened from a Trace Detail metric link, keep a vertical hairline
   * marker at the trace's timestamp so the spike stands out immediately.
   */
  const traceMarker: TraceMarkerContext | null = useMemo(() => {
    return parseTraceMarkerFromQuery((name: string): string | null => {
      return Navigation.getQueryStringByName(name);
    });
  }, []);

  const allTimeReferenceLines: Array<ChartTimeReferenceLineProps> =
    useMemo(() => {
      const lines: Array<ChartTimeReferenceLineProps> = [
        ...eventReferenceLines,
      ];
      if (traceMarker) {
        lines.push(
          buildTraceTimeReferenceLine({
            marker: traceMarker,
            translator,
            onOpenTrace: (route: Route) => {
              Navigation.navigate(route);
            },
          }),
        );
      }
      return lines;
    }, [eventReferenceLines, traceMarker, translator]);

  const navigateToDeclareIncident: () => Promise<void> =
    async (): Promise<void> => {
      const metricNames: Array<string> = metricViewData.queryConfigs
        .map((q: MetricQueryConfigData): string => {
          return (
            q.metricQueryData?.filterData?.metricName?.toString().trim() || ""
          );
        })
        .filter((name: string): boolean => {
          return Boolean(name);
        });

      const extraction: MetricScopeFilterExtraction =
        extractScopeFiltersFromQueryConfigs(metricViewData.queryConfigs);

      let singleServiceId: string | undefined = undefined;
      const singleServiceName: string | undefined =
        extraction.serviceNames.length === 1
          ? extraction.serviceNames[0]
          : undefined;

      if (singleServiceName) {
        try {
          const resolved: Dictionary<string> = await resolveServiceIdsByNames([
            singleServiceName,
          ]);
          singleServiceId = resolved[singleServiceName];
        } catch {
          // Best-effort service lookup.
        }
      }

      const summaryLines: Array<string> = [];
      if (metricNames.length > 0) {
        summaryLines.push(
          `**Metrics:** ${metricNames
            .map((n: string) => {
              return `\`${n}\``;
            })
            .join(", ")}`,
        );
      }

      const targetUrl: URL = buildTelemetryIncidentUrl({
        context: {
          signal: "metrics",
          title:
            metricNames.length > 0
              ? singleServiceName
                ? translator.translateTemplate(
                    "Metric anomaly: {{metric}} ({{service}})",
                    {
                      metric: metricNames[0]!,
                      service: singleServiceName,
                    },
                  )
                : translator.translateTemplate("Metric anomaly: {{metric}}", {
                    metric: metricNames[0]!,
                  })
              : translator.translateTemplate("Metric anomaly"),
          serviceId: singleServiceId,
          serviceName: singleServiceName,
          summaryLines,
          explorerUrl: ExplorerLink.buildExplorerUrl(metricViewData).toString(),
        },
        currentUrl: Navigation.getCurrentURL(),
      });

      Navigation.navigate(targetUrl);
    };

  return (
    /*
     * Issue #4105: every chart in the explorer zooms the explorer. A drag
     * on any of them narrows the window everything here follows (charts,
     * event markers, the URL, Copy Link, the signal pivots, a saved view's
     * capture); a double-click on any of them, or "Reset zoom" beside the
     * picker, returns to the range from before the first zoom — rolling
     * again if it was a preset. A picker pick or a saved view is a new
     * starting point and ends the zoom.
     */
    <TimeRangeZoomScope
      timeRange={timeRange}
      onTimeRangeChange={handleTimeRangePicked}
    >
      <div>
        <div className="mb-5 space-y-2">
          {headerError ? (
            <HintChip variant="red">{headerError}</HintChip>
          ) : null}

          {/*
           * One toolbar row: time window · refresh cadence · signal pivots ·
           * overlays on the left; view identity & share actions on the right.
           * Wraps into stacked clusters on narrow screens.
           */}
          <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-xl border border-gray-200 bg-gray-50/70 p-2.5 shadow-sm">
            <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2">
              <AutoRefreshControl
                autoRefreshInterval={autoRefreshInterval}
                onAutoRefreshIntervalChange={setAutoRefreshInterval}
                onManualRefresh={handleRefresh}
                isRefreshing={isFetchingResults}
                lastRefreshedAt={lastRefreshedAt}
                timeRangePicker={
                  <TelemetryTimeRangePicker
                    value={timeRange}
                    onChange={handleTimeRangePicked}
                  />
                }
              />
              {/* On a phone the five take two lines, inside the toolbar. */}
              <div
                className="inline-flex max-w-full flex-wrap items-center gap-0.5 rounded-lg border border-gray-200 bg-white p-0.5 shadow-sm"
                aria-label={translator.translateText(
                  "Related telemetry signals",
                )}
              >
                <Tooltip text="View Logs for this service and time window">
                  <button
                    type="button"
                    data-testid="metric-pivot-logs"
                    aria-label={translator.translateText(
                      "View logs for this time window and filters",
                    )}
                    className={`${TOOLBAR_BUTTON_CLASS_NAME} ${TOOLBAR_BUTTON_IDLE_CLASS_NAME}`}
                    onClick={() => {
                      void navigateToSignalWithCurrentWindow(PageMap.LOGS);
                    }}
                  >
                    <Icon icon={IconProp.Logs} className="h-3.5 w-3.5" />
                    <span>{translator.translateText("Logs")}</span>
                  </button>
                </Tooltip>
                <Tooltip text="View Traces in this window with active filters">
                  <button
                    type="button"
                    data-testid="metric-pivot-traces"
                    aria-label={translator.translateText(
                      "View traces for this time window and filters",
                    )}
                    className={`${TOOLBAR_BUTTON_CLASS_NAME} ${TOOLBAR_BUTTON_IDLE_CLASS_NAME}`}
                    onClick={() => {
                      void navigateToSignalWithCurrentWindow(PageMap.TRACES);
                    }}
                  >
                    <Icon icon={IconProp.Layers} className="h-3.5 w-3.5" />
                    <span>{translator.translateText("Traces")}</span>
                  </button>
                </Tooltip>
                <Tooltip text="Investigate this window in a side panel — logs, traces, exceptions">
                  <button
                    type="button"
                    aria-label={translator.translateText(
                      "Investigate this time window in a side panel",
                    )}
                    className={`${TOOLBAR_BUTTON_CLASS_NAME} ${TOOLBAR_BUTTON_IDLE_CLASS_NAME}`}
                    onClick={() => {
                      const investigatedWindow: InBetween<Date> | null =
                        metricViewData.startAndEndDate;

                      if (
                        !(investigatedWindow?.startValue instanceof Date) ||
                        !(investigatedWindow?.endValue instanceof Date)
                      ) {
                        return;
                      }

                      setInvestigation({
                        window: investigatedWindow,
                        viewData: metricViewData,
                      });
                    }}
                  >
                    <Icon
                      icon={IconProp.MagnifyingGlassPlus}
                      className="h-3.5 w-3.5"
                    />
                    <span>{translator.translateText("Investigate")}</span>
                  </button>
                </Tooltip>
                <Tooltip
                  text={
                    showEvents
                      ? "Hide incident and alert markers on the charts"
                      : "Show incident and alert markers on the charts"
                  }
                >
                  <button
                    type="button"
                    aria-label={translator.translateText(
                      "Toggle incident and alert markers",
                    )}
                    aria-pressed={showEvents}
                    onClick={toggleShowEvents}
                    className={`${TOOLBAR_BUTTON_CLASS_NAME} ${
                      showEvents
                        ? TOOLBAR_BUTTON_ACTIVE_CLASS_NAME
                        : TOOLBAR_BUTTON_IDLE_CLASS_NAME
                    }`}
                  >
                    <Icon icon={IconProp.Bolt} className="h-3.5 w-3.5" />
                    <span>{translator.translateText("Events")}</span>
                    {showEvents && eventMarkerCount > 0 ? (
                      <span className="rounded-full bg-indigo-100 px-1.5 text-[11px] font-semibold text-indigo-700">
                        {formatReaderNumber(eventMarkerCount)}
                      </span>
                    ) : null}
                  </button>
                </Tooltip>
                <Tooltip
                  text={
                    showCompare
                      ? "Hide the previous period's ghost lines"
                      : "Overlay each chart with the previous period (dashed)"
                  }
                >
                  <button
                    type="button"
                    aria-label={translator.translateText(
                      "Toggle compare with previous period",
                    )}
                    aria-pressed={showCompare}
                    onClick={toggleShowCompare}
                    className={`${TOOLBAR_BUTTON_CLASS_NAME} ${
                      showCompare
                        ? TOOLBAR_BUTTON_ACTIVE_CLASS_NAME
                        : TOOLBAR_BUTTON_IDLE_CLASS_NAME
                    }`}
                  >
                    <Icon
                      icon={IconProp.ArrowUturnLeft}
                      className="h-3.5 w-3.5"
                    />
                    <span>{translator.translateText("Compare")}</span>
                  </button>
                </Tooltip>
              </div>
            </div>

            <div className="flex w-full flex-wrap items-center justify-end gap-2 border-t border-gray-200 pt-2 xl:w-auto xl:justify-start xl:border-t-0 xl:pt-0">
              <TelemetrySavedViewsControl<MetricSavedView>
                modelType={MetricSavedView}
                savedViewNoun="Metric Explorer"
                explorerLabel={translationKey("metric explorer")}
                hasInitialUrlState={hasInitialUrlState}
                captureCurrentState={captureCurrentState}
                applyState={applySavedViewState}
                onError={setHeaderError}
                additionalQuery={
                  {
                    viewType: TelemetrySavedViewType.Explorer,
                  } as Query<MetricSavedView>
                }
                additionalSaveFields={
                  {
                    viewType: TelemetrySavedViewType.Explorer,
                  } as Partial<MetricSavedView>
                }
                triggerClassName="h-8 border-gray-200 px-2.5 text-gray-600"
                showTriggerIcon={true}
                dropdownAlignment="right"
              />
              <CopyTextButton
                textToBeCopied={ExplorerLink.buildExplorerUrl(
                  metricViewData,
                ).toString()}
                label="Copy Link"
                copiedLabel={translator.translateText("Link Copied!") || ""}
                size="sm"
                variant="ghost"
                title="Copy a shareable link to this view"
                className="h-8 border-gray-200 bg-white px-2.5 font-medium text-gray-600 shadow-sm hover:border-gray-300 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
              />
              <MoreMenu
                text="Actions"
                triggerClassName={TOOLBAR_ACTION_BUTTON_CLASS_NAME}
                elementToBeShownInsteadOfButton={
                  <>
                    <Icon
                      icon={IconProp.More}
                      className="h-4 w-4 text-gray-500"
                    />
                    <span>{translator.translateText("Actions")}</span>
                    <Icon
                      icon={IconProp.ChevronDown}
                      className="h-3 w-3 text-gray-400"
                    />
                  </>
                }
              >
                <MoreMenuItem
                  key="create-monitor-from-view"
                  icon={IconProp.Heartbeat}
                  text="Create monitor from this view"
                  onClick={navigateToCreateMonitor}
                />
                {/*
                 * Appending this view to a dashboard is a write to that
                 * dashboard, so it is gated on the same permission the
                 * dashboard editor is - otherwise this is a second, unguarded
                 * door into the same refused update.
                 */}
                {addToDashboardGate.isAllowed ||
                addToDashboardGate.disabledReason ? (
                  <MoreMenuItem
                    key="add-to-dashboard"
                    icon={IconProp.ChartPie}
                    text="Add to dashboard"
                    isDisabled={!addToDashboardGate.isAllowed}
                    tooltip={
                      addToDashboardGate.isAllowed
                        ? undefined
                        : addToDashboardGate.disabledReason
                    }
                    isTooltipTranslated={true}
                    onClick={() => {
                      if (!addToDashboardGate.isAllowed) {
                        return;
                      }
                      setShowAddToDashboardModal(true);
                    }}
                  />
                ) : (
                  <></>
                )}
                {canDeclareIncident ? (
                  <MoreMenuItem
                    key="declare-incident"
                    icon={IconProp.Alert}
                    text="Declare incident"
                    dataTestId="metric-explorer-declare-incident"
                    onClick={() => {
                      void navigateToDeclareIncident();
                    }}
                  />
                ) : (
                  <></>
                )}
              </MoreMenu>
            </div>
          </div>
        </div>

        {investigation ? (
          /*
           * The drawer starts from the explorer's window but keeps its own:
           * its metric card zooms itself, and its traces and exceptions tabs
           * have pickers of their own. The explorer's zoom stays out of it,
           * or those pickers would offer the explorer's "Reset zoom", which
           * retimes the explorer behind the drawer and nothing in it.
           */
          <TimeRangeZoomProvider zoom={null}>
            <InvestigationDrawer
              title="Investigate this view"
              window={investigation.window}
              metricViewData={investigation.viewData}
              onClose={() => {
                setInvestigation(null);
              }}
            />
          </TimeRangeZoomProvider>
        ) : null}
        {/*
         * No zoom props: the view takes the explorer's zoom from the scope
         * above, so its charts retime the explorer, not a window of their
         * own, and the reset lives beside the picker.
         */}
        <MetricView
          data={metricViewData}
          hideStartAndEndDate={true}
          refreshNonce={refreshNonce}
          compareWithPreviousPeriod={showCompare}
          timeReferenceLines={
            allTimeReferenceLines.length > 0 ? allTimeReferenceLines : undefined
          }
          onIsFetchingResultsChange={(isFetching: boolean) => {
            setIsFetchingResults(isFetching);
            if (!isFetching) {
              setLastRefreshedAt(OneUptimeDate.getCurrentDate());
            }
          }}
          onChange={(data: MetricViewData) => {
            setMetricViewData(data);
          }}
        />

        {showAddToDashboardModal ? (
          <AddToDashboardModal
            metricViewData={metricViewData}
            onClose={() => {
              setShowAddToDashboardModal(false);
            }}
          />
        ) : null}
      </div>
    </TimeRangeZoomScope>
  );
};

export default MetricExplorer;

function getMetricQueriesFromQuery(): Array<SerializedMetricQuery> {
  const metricQueriesParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.MetricQueries,
  );

  if (!metricQueriesParam) {
    return [];
  }

  return MetricExplorerUrl.parseMetricQueriesParam(metricQueriesParam);
}

function getMetricFormulasFromQuery(): Array<SerializedMetricFormula> {
  const formulasParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.MetricFormulas,
  );

  if (!formulasParam) {
    return [];
  }

  return MetricExplorerUrl.parseMetricFormulasParam(formulasParam);
}

function getTimeRangeFromQuery(): InBetween<Date> | null {
  const startTimeParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.StartTime,
  );
  const endTimeParam: string | null = Navigation.getQueryStringByName(
    MetricExplorerUrlParam.EndTime,
  );

  if (!startTimeParam || !endTimeParam) {
    return null;
  }

  if (
    !OneUptimeDate.isValidDateString(startTimeParam) ||
    !OneUptimeDate.isValidDateString(endTimeParam)
  ) {
    return null;
  }

  try {
    const startDate: Date = OneUptimeDate.fromString(startTimeParam);
    const endDate: Date = OneUptimeDate.fromString(endTimeParam);

    if (!OneUptimeDate.isOnOrBefore(startDate, endDate)) {
      return null;
    }

    return new InBetween(startDate, endDate);
  } catch {
    return null;
  }
}
