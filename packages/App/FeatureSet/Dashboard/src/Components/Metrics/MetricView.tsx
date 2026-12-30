import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import MetricQueryConfig from "./MetricQueryConfig";
import MetricGraphConfig from "./MetricFormulaConfig";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Text from "Common/Types/Text";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import StartAndEndDate, {
  StartAndEndDateType,
} from "Common/UI/Components/Date/StartAndEndDate";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Card from "Common/UI/Components/Card/Card";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import API from "Common/UI/Utils/API/API";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import MetricUtil from "./Utils/Metrics";
import MetricTypeSearch, {
  useMetricTypesHeldIn,
} from "./Utils/MetricTypeSearch";
import { getPublicDashboardContext } from "../Dashboard/Utils/PublicDashboardContext";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricCharts from "./MetricCharts";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import JSONFunctions from "Common/Types/JSONFunctions";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import findMetricType from "Common/Utils/Metrics/FindMetricType";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationIntervalUtil from "Common/Types/BaseDatabase/AggregationIntervalUtil";
import ObjectID from "Common/Types/ObjectID";
import TelemetryQueryTimeRange from "Common/Utils/Telemetry/TelemetryQueryTimeRange";
import ChartTimeReferenceLineProps from "Common/UI/Components/Charts/Types/TimeReferenceLineProps";
import ChartReferenceRegionProps from "Common/UI/Components/Charts/Types/ReferenceRegionProps";
import {
  ChartTimeRangeZoomContextValue,
  TimeRangeZoomProvider,
  useChartTimeRangeZoom,
} from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import useTimeRangeZoom, {
  TimeRangeZoom,
} from "Common/UI/Components/Charts/TimeRangeZoom/UseTimeRangeZoom";
import TimeRangeZoomUtil from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomUtil";
import ResetTimeRangeZoomButton from "Common/UI/Components/Charts/TimeRangeZoom/ResetTimeRangeZoomButton";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import MetricViewTimeRange from "./Utils/MetricViewTimeRange";
import { MetricChartThreshold } from "./Utils/MetricChartThresholds";
import MetricViewChartQueries from "./Utils/MetricViewChartQueries";
import MetricQueryServices from "Common/Utils/Metrics/MetricQueryServices";
import MetricQueryCloudAggregation from "Common/Utils/Metrics/MetricQueryCloudAggregation";
import MetricQueryOverlay from "Common/Utils/Metrics/MetricQueryOverlay";
import {
  getMetricResultsState,
  MetricResultsState,
} from "./Utils/MetricResultsState";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";
import { formatReaderNumber } from "Common/Types/DateLanguage";

const getFetchRelevantState: (data: MetricViewData) => unknown = (
  data: MetricViewData,
) => {
  return {
    startAndEndDate: data.startAndEndDate
      ? {
          startValue: data.startAndEndDate.startValue,
          endValue: data.startAndEndDate.endValue,
        }
      : null,
    queryConfigs: data.queryConfigs.map(
      (queryConfig: MetricQueryConfigData) => {
        /*
         * legendUnit has to be in here: the raw values come back in the
         * metric's native unit and only get rescaled to legendUnit inside
         * the fetch. Without this, changing the Unit dropdown leaves the
         * chart showing stale pre-conversion numbers until the user
         * reloads.
         */
        return {
          metricQueryData: queryConfig.metricQueryData,
          metricVariable: queryConfig.metricAliasData?.metricVariable,
          legendUnit: queryConfig.metricAliasData?.legendUnit,
          /*
           * Whether the query has its own transformValue, too: such a query
           * is fetched without that rescaling (MetricResultUnitConverter)
           * because its transform makes the legend unit itself. A transform
           * that arrives after the first fetch (a page that builds it from
           * data it loads) would otherwise run on values already rescaled,
           * and scale them twice. Only whether there is one: the function is
           * made anew on every render.
           */
          hasTransformValue: Boolean(queryConfig.transformValue),
        };
      },
    ),
    formulaConfigs: data.formulaConfigs.map(
      (formulaConfig: MetricFormulaConfigData) => {
        return {
          formula: formulaConfig.metricFormulaData?.metricFormula,
          metricVariable: formulaConfig.metricAliasData?.metricVariable,
          legendUnit: formulaConfig.metricAliasData?.legendUnit,
        };
      },
    ),
  };
};

/*
 * Align the chart's query window to the aggregation-bucket grid. The raw
 * rolling window (e.g. "past 10 minutes") starts at an arbitrary mid-bucket
 * instant, but the server snaps every point to whole-bucket boundaries
 * (`toStartOfInterval`). That mismatch leaves the first partial bucket
 * before the axis origin, so the plotted line can't begin until the next
 * boundary — a visible empty gap at the left edge. Flooring the start onto
 * the grid makes the first bucket complete and aligned with the axis, and
 * the derived interval is pinned on the query so the slight widening can't
 * shift the bucket size. The end is kept as-is so the latest in-progress
 * bucket still shows. Returns the raw data unchanged when the window is
 * missing/non-Date so callers stay defensive.
 */
const getAlignedWindowForData: (data: MetricViewData) => {
  effectiveData: MetricViewData;
  aggregationInterval: AggregationInterval | undefined;
} = (
  data: MetricViewData,
): {
  effectiveData: MetricViewData;
  aggregationInterval: AggregationInterval | undefined;
} => {
  /*
   * Not `instanceof Date`: a window loaded from a stored incident/alert
   * snapshot comes back as an InBetween holding ISO strings, because operator
   * bounds are not tagged for rehydration on the JSON round trip. Testing the
   * class directly made this whole function a no-op on exactly the pages that
   * most need a stable, aligned window.
   */
  const window: InBetween<Date> | null = TelemetryQueryTimeRange.toDateWindow(
    data.startAndEndDate,
  );

  if (!window) {
    return { effectiveData: data, aggregationInterval: undefined };
  }

  const aligned: {
    startDate: Date;
    endDate: Date;
    interval: AggregationInterval;
  } = AggregationIntervalUtil.getIntervalAlignedWindow({
    startDate: window.startValue,
    endDate: window.endValue,
    /*
     * The zone the request will carry (AnalyticsModelAPI.aggregate adds
     * the same one), so a window of days starts at the reader's midnight,
     * where the server starts its first day, not at UTC's (issue #7277).
     */
    timezone: AggregationIntervalUtil.getReaderTimezone({
      startDate: window.startValue,
      endDate: window.endValue,
    }),
  });

  return {
    effectiveData: {
      ...data,
      startAndEndDate: new InBetween<Date>(aligned.startDate, aligned.endDate),
    },
    aggregationInterval: aligned.interval,
  };
};

interface MetricViewBodyProps {
  data: MetricViewData;
  /*
   * The queries the charts fetch and draw, in place of data.queryConfigs,
   * one for each of them in the same order: the query editor still edits
   * data.queryConfigs, and onChange still hands those back. A monitor step
   * form passes its queries as the monitor reads them
   * (MonitorStepMetricQueries.getReadQueryConfigs), narrowed to the
   * cluster, host or fleet the monitor watches and its resource filters, so
   * the chart shows what the monitor will read while that narrowing, which
   * the worker adds before each check, is never saved into the queries
   * (issue #6264). A change the charts make to their queries (a Top-N,
   * "Filter to this series") reaches onChange on the editor's queries
   * (MetricViewChartQueries). A list that does not line up with
   * data.queryConfigs is not used.
   */
  chartQueryConfigs?: Array<MetricQueryConfigData> | undefined;
  /*
   * The intervals each query is read in, where that is not the charts': a
   * Metrics monitor's form passes the ones the monitor reads its window in
   * (MetricQueryCloudAggregation.getMetricMonitorReadInterval). A query whose
   * metric or filter is changed takes the default aggregation for what it
   * reads in them (MetricQueryCloudAggregation.withFollowedAggregation): a
   * Service Bus namespace's messages, the total of its queues. Absent: the
   * charts' own intervals.
   */
  queryReadInterval?: AggregationInterval | undefined;
  hideQueryElements?: boolean;
  hideStartAndEndDate?: boolean;
  onChange: (data: MetricViewData) => void;
  hideCardInQueryElements?: boolean;
  hideCardInCharts?: boolean;
  chartCssClass?: string | undefined;
  /*
   * Stretch the charts' value axis to take their warning and critical
   * lines in (MetricCharts): a Metrics monitor's form, whose red line is
   * the value the rule compares with, sets it.
   */
  thresholdLinesExtendAxis?: boolean | undefined;
  /*
   * Lines for values that are not the queries' own, such as a monitor's
   * criteria thresholds, each on its query's or formula's chart
   * (MetricCharts). Drawn only: never handed back through onChange.
   */
  thresholds?: Array<MetricChartThreshold> | undefined;
  /*
   * Cache-bypass nonce. Bumping it forces a refetch (and a fresh network
   * fetch past the aggregate result cache) even when the fetch-relevant
   * view state hasn't changed — used by the explorer's manual Refresh on
   * a pinned absolute window.
   */
  refreshNonce?: number | undefined;
  /*
   * Override for chart drag-to-zoom. When absent, the view zooms the
   * enclosing page if the page offers that (TimeRangeZoomScope), and
   * otherwise narrows its own window via onChange (clearing any relative
   * rangeToken) and offers a way back — so any host whose onChange
   * round-trips the data gets zoom and reset for free.
   */
  onTimeRangeSelect?: ((startTime: Date, endTime: Date) => void) | undefined;
  /*
   * Double-click reset for a host that passes its own onTimeRangeSelect.
   * Supply it only while there is a zoom to undo: charts hold every
   * single click for a moment while it is set.
   */
  onTimeRangeReset?: (() => void) | undefined;
  /*
   * Set by hosts that cannot honor drag-to-zoom at all. Charts advertise
   * the zoom affordance (crosshair cursor, "Drag to zoom" hint, live
   * selection) purely on the presence of an onTimeRangeSelect callback,
   * so this withholds it instead of rendering an interaction that
   * silently does nothing. It also keeps an enclosing page's zoom away
   * from these charts.
   */
  disableChartZoom?: boolean | undefined;
  /*
   * Per-series investigate menus (see MetricCharts.enableSeriesActions).
   * Form-embedded previews pass false — a navigation menu inside an
   * unsaved monitor form is an invitation to lose work.
   */
  enableSeriesActions?: boolean | undefined;
  /*
   * Overlay each chart with the SAME queries fetched one window earlier
   * (dashed, faded ghost lines) — "is this spike normal for this hour?"
   * answered in place.
   */
  compareWithPreviousPeriod?: boolean | undefined;
  // Time-anchored annotations forwarded to every chart (see MetricCharts).
  timeReferenceLines?: Array<ChartTimeReferenceLineProps> | undefined;
  referenceRegions?: Array<ChartReferenceRegionProps> | undefined;
  // Fired when a results fetch starts/finishes (drives host refresh UI).
  onIsFetchingResultsChange?: ((isFetching: boolean) => void) | undefined;
  /*
   * Told what the charts have to show each time that changes: Loading, then
   * HasData, Empty (the queries came back without a single data point) or
   * Error. A host that explains an empty view, such as a setup hint for a
   * scrape that is off, shows it on Empty only: never while loading, and
   * never on an error, when nobody knows whether there is data.
   */
  onResultsStateChange?: ((state: MetricResultsState) => void) | undefined;
}

/*
 * What MetricView hands its body on top of the host's props. Kept off the
 * public props so that no host can switch it on.
 */
interface MetricViewBodyInternalProps extends MetricViewBodyProps {
  /*
   * Set only where the view keeps the zoom itself (localChartZoom, or its
   * own window; see MetricView). The view then offers "Reset zoom" beside
   * its charts while zoomed, for readers who do not know to double-click a
   * chart, or cannot. Where the page zooms, the page's picker offers it,
   * and a host with handlers of its own offers its own: a second one here
   * would duplicate theirs.
   */
  showOwnZoomReset?: boolean | undefined;
}

export interface ComponentProps extends MetricViewBodyProps {
  /*
   * Zoom this view's own display window only, never the host's: for hosts
   * whose window is not theirs to change (the monitor step forms preview
   * the monitor's rolling window; the incident and alert pages show a
   * pinned snapshot). A drag narrows what the charts show and fetch, a
   * double-click or "Reset zoom" puts the host's window back, and the
   * host's onChange never sees the zoomed window.
   */
  localChartZoom?: boolean | undefined;
}

const getNextUnusedVariable: (input: {
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
}) => string = (input: {
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
}): string => {
  const taken: Set<string> = new Set<string>();
  for (const qc of input.queryConfigs) {
    const variable: string | undefined = qc.metricAliasData?.metricVariable;
    if (variable) {
      taken.add(variable.toLowerCase());
    }
  }
  for (const fc of input.formulaConfigs) {
    const variable: string | undefined = fc.metricAliasData?.metricVariable;
    if (variable) {
      taken.add(variable.toLowerCase());
    }
  }

  for (let index: number = 0; index < 26; index++) {
    const candidate: string = Text.getLetterFromAByNumber(index);
    if (!taken.has(candidate)) {
      return candidate;
    }
  }

  // Fall back to incrementing beyond "z" — unlikely but prevents collisions
  return Text.getLetterFromAByNumber(
    input.queryConfigs.length + input.formulaConfigs.length,
  );
};

const MetricViewBody: FunctionComponent<MetricViewBodyInternalProps> = (
  props: MetricViewBodyInternalProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [metricTypes, setMetricTypes] = useState<Array<MetricType>>([]);

  const [
    showCannotRemoveOneRemainingQueryError,
    setShowCannotRemoveOneRemainingQueryError,
  ] = useState<boolean>(false);

  type GetEmptyQueryConfigFunction = () => MetricQueryConfigData;

  const getEmptyQueryConfigData: GetEmptyQueryConfigFunction =
    (): MetricQueryConfigData => {
      const currentVar: string = getNextUnusedVariable({
        queryConfigs: props.data.queryConfigs,
        formulaConfigs: props.data.formulaConfigs,
      });

      return {
        id: ObjectID.generate().toString(),
        metricAliasData: {
          metricVariable: currentVar,
          title: "",
          description: "",
          legend: "",
          legendUnit: "",
        },
        metricQueryData: {
          filterData: {
            aggegationType: MetricsAggregationType.Avg,
            metricName:
              metricTypes.length > 0 && metricTypes[0] && metricTypes[0].name
                ? metricTypes[0].name
                : "",
          },
        },
      };
    };

  type GetEmptyFormulaConfigFunction = () => MetricFormulaConfigData;

  const getEmptyFormulaConfigData: GetEmptyFormulaConfigFunction =
    (): MetricFormulaConfigData => {
      const currentVar: string = getNextUnusedVariable({
        queryConfigs: props.data.queryConfigs,
        formulaConfigs: props.data.formulaConfigs,
      });

      return {
        metricAliasData: {
          metricVariable: currentVar,
          title: "",
          description: "",
          legend: "",
          legendUnit: "",
        },
        metricFormulaData: {
          metricFormula: "",
        },
      };
    };

  const [isPageLoading, setIsPageLoading] = useState<boolean>(false);
  const [pageError, setPageError] = useState<string>("");

  /*
   * The metrics the list's read asked for by name, once it was read: what
   * the queries chart then (#10691).
   */
  const [namesReadWithList, setNamesReadWithList] = useState<
    Array<string> | undefined
  >(undefined);

  /*
   * The metrics the queries chart that the list does not have - picked
   * from a search since, past the project's first 10,000 by name - read by
   * their names (#10691): their units, kinds of counter and attributes.
   */
  useMetricTypesHeldIn({
    holder: props.data.queryConfigs,
    known: metricTypes,
    asked: namesReadWithList,
    isEnabled: namesReadWithList !== undefined && !getPublicDashboardContext(),
    onRead: (found: Array<MetricType>): void => {
      setMetricTypes((current: Array<MetricType>): Array<MetricType> => {
        return MetricTypeSearch.merge(current, found);
      });
    },
  });

  const [telemetryAttributesByMetric, setTelemetryAttributesByMetric] =
    useState<Record<string, Array<string>>>({});
  const [loadedMetricAttributes, setLoadedMetricAttributes] = useState<
    Set<string>
  >(new Set());
  const [loadingMetricAttributes, setLoadingMetricAttributes] = useState<
    Set<string>
  >(new Set());
  const [telemetryAttributesError, setTelemetryAttributesError] =
    useState<string>("");

  // Attribute value suggestions keyed by "metricName:attributeKey"
  const [attributeValueSuggestions, setAttributeValueSuggestions] = useState<
    Record<string, Record<string, Array<string>>>
  >({});
  const loadedAttributeValuesRef: React.MutableRefObject<Set<string>> =
    React.useRef<Set<string>>(new Set());
  const [loadingAttributeValues, setLoadingAttributeValues] = useState<
    Record<string, Set<string>>
  >({});

  /*
   * Per-key ("metricName:attributeKey") debounce timers + monotonic sequence
   * tokens that power value search-as-you-type. The sequence token lets us
   * drop out-of-order responses so the suggestion list always reflects the
   * latest keystroke.
   */
  const valueSearchDebounceRef: React.MutableRefObject<
    Record<string, ReturnType<typeof setTimeout>>
  > = React.useRef<Record<string, ReturnType<typeof setTimeout>>>({});
  const valueSearchSeqRef: React.MutableRefObject<Record<string, number>> =
    React.useRef<Record<string, number>>({});

  /*
   * Monotonic sequence token for results fetches (same pattern as
   * valueSearchSeqRef above). Overlapping fetches are routine — auto-
   * refresh ticks, drag-to-zoom mid-flight, the mount-time fetch — and
   * without this a slow stale fetch resolving AFTER a newer one would
   * clobber the fresh results (and clear the loading state while the
   * newer fetch is still in flight). Only the latest fetch may commit.
   */
  const fetchSeqRef: React.MutableRefObject<number> = React.useRef<number>(0);

  /*
   * The chart's queries, kept while they read the same: a host works them
   * out again on every render (a step form does, from the step).
   */
  const chartQueryConfigsRef: React.MutableRefObject<
    Array<MetricQueryConfigData> | undefined
  > = React.useRef<Array<MetricQueryConfigData> | undefined>(
    props.chartQueryConfigs,
  );

  if (
    chartQueryConfigsRef.current !== props.chartQueryConfigs &&
    !JSONFunctions.deepEqual(
      chartQueryConfigsRef.current,
      props.chartQueryConfigs,
    )
  ) {
    chartQueryConfigsRef.current = props.chartQueryConfigs;
  }

  const chartQueryConfigs: Array<MetricQueryConfigData> | undefined =
    chartQueryConfigsRef.current;

  /*
   * What the charts fetch and draw: the host's data, with its chart queries
   * in place of the editor's when it has them (see chartQueryConfigs).
   */
  const chartData: MetricViewData = React.useMemo(() => {
    return MetricViewChartQueries.getChartData({
      data: props.data,
      chartQueryConfigs: chartQueryConfigs,
    });
  }, [props.data, chartQueryConfigs]);

  /*
   * The window used for the query and the chart is aligned to the bucket
   * grid (see getAlignedWindowForData); the raw props.data is still used for
   * the query/time editors so the user sees their exact selected range.
   * Memoized on the chart's data so a stable window doesn't churn the fetch.
   */
  const { effectiveData, aggregationInterval } = React.useMemo(() => {
    return getAlignedWindowForData(chartData);
  }, [chartData]);

  const metricViewDataRef: React.MutableRefObject<MetricViewData> =
    React.useRef(props.data);
  /*
   * The last fetched snapshot, seeded from the already-memoized
   * effectiveData (aligned window). The seed carries no compare flag, so
   * the fetch effect's first run never matches it and fetches at once
   * whenever the view has a window; the fetch once the catalog is in then
   * stands aside (see loadMetricTypes). The host's refreshNonce is part of
   * the snapshot so bumping it forces a refetch even when the view state
   * itself is unchanged (pinned-window refresh).
   */
  const lastFetchSnapshotRef: React.MutableRefObject<string> = React.useRef(
    JSON.stringify({
      fetchState: getFetchRelevantState(effectiveData),
      refreshNonce: props.refreshNonce ?? null,
    }),
  );

  useEffect(() => {
    loadMetricTypes().catch((err: Error) => {
      setPageError(API.getFriendlyErrorMessage(err as Error));
    });
  }, []);

  useEffect(() => {
    // Clear any pending value-search debounce timers on unmount.
    const debounceTimers: Record<
      string,
      ReturnType<typeof setTimeout>
    > = valueSearchDebounceRef.current;
    return () => {
      for (const timer of Object.values(debounceTimers)) {
        clearTimeout(timer);
      }
    };
  }, []);

  useEffect(() => {
    const hasChanged: boolean = JSONFunctions.isJSONObjectDifferent(
      metricViewDataRef.current,
      props.data,
    );

    const currentFetchSnapshot: string = JSON.stringify({
      fetchState: getFetchRelevantState(effectiveData),
      refreshNonce: props.refreshNonce ?? null,
      // Toggling compare adds/removes the shifted fetch — refetch.
      compareWithPreviousPeriod: props.compareWithPreviousPeriod === true,
    });

    const shouldFetch: boolean =
      currentFetchSnapshot !== lastFetchSnapshotRef.current &&
      Boolean(effectiveData?.startAndEndDate?.startValue) &&
      Boolean(effectiveData?.startAndEndDate?.endValue);

    if (shouldFetch) {
      lastFetchSnapshotRef.current = currentFetchSnapshot;
      fetchAggregatedResults().catch((err: Error) => {
        setMetricResultsError(API.getFriendlyErrorMessage(err as Error));
      });
    }

    if (hasChanged) {
      metricViewDataRef.current = props.data;
    }
  }, [props.data, effectiveData, props.refreshNonce]);

  const [metricResultsPrevious, setMetricResultsPrevious] =
    useState<Array<AggregatedResult> | null>(null);
  const [compareOffsetMs, setCompareOffsetMs] = useState<number>(0);
  const [metricResults, setMetricResults] = useState<Array<AggregatedResult>>(
    [],
  );

  const [isMetricResultsLoading, setIsMetricResultsLoading] =
    useState<boolean>(false);
  const [metricResultsError, setMetricResultsError] = useState<string>("");
  /*
   * Once the first results fetch SUCCEEDS, MetricCharts stays MOUNTED
   * through subsequent refetches (a subtle overlay indicates loading,
   * and a failed refetch renders an inline banner over the stale
   * charts) so per-chart series-control state (hidden series, search,
   * sort) survives refreshes. Until then the block loader / full error
   * message render instead — success-only on purpose: a failed FIRST
   * fetch leaves nothing to keep mounted.
   */
  const [hasFetchedResultsOnce, setHasFetchedResultsOnce] =
    useState<boolean>(false);

  const loadMetricTypes: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setIsPageLoading(true);

      const chartedNames: Array<string> = MetricTypeSearch.getMetricNamesIn(
        props.data.queryConfigs,
      );

      const {
        metricTypes,
      }: {
        metricTypes: Array<MetricType>;
      } = await MetricUtil.loadAllMetricsTypes({
        includeAttributes: false,
        // The queries' own metrics, however they sort (#10691).
        metricNames: chartedNames,
      });

      setMetricTypes(metricTypes);
      setNamesReadWithList(chartedNames);
      setTelemetryAttributesByMetric({});
      setLoadedMetricAttributes(new Set());
      setLoadingMetricAttributes(new Set());
      setTelemetryAttributesError("");

      setIsPageLoading(false);
      setPageError("");

      /*
       * If there's no query yet, seed one EMPTY query row so the metric
       * picker renders — deliberately without a metric name. Auto-charting
       * the catalog's first metric here charted something arbitrary on
       * direct navigation; the empty state below prompts a selection
       * instead.
       */
      if (props.data.queryConfigs.length === 0) {
        if (props.onChange) {
          props.onChange({
            ...props.data,
            queryConfigs: [
              {
                id: ObjectID.generate().toString(),
                metricAliasData: {
                  metricVariable: "a",
                  legend: "",
                  title: "",
                  description: "",
                  legendUnit: "",
                },
                metricQueryData: {
                  filterData: {
                    metricName: "",
                    aggegationType: MetricsAggregationType.Avg,
                  },
                },
              },
            ],
          });
        }
      }

      /*
       * The first results - unless the fetch effect below has already
       * asked for them, as it does whenever the view has a window it has
       * not fetched (a host that sets its window after mount, like the
       * monitor step forms, gets there before the metric types are in).
       * This call reads the first render's data: fetching here too
       * superseded that fetch with a stale one, and with no window yet it
       * dropped the only result the view was waiting for, leaving the
       * charts empty until the next fetch.
       */
      if (props.data && fetchSeqRef.current === 0) {
        fetchAggregatedResults().catch((err: Error) => {
          setMetricResultsError(API.getFriendlyErrorMessage(err as Error));
        });
      }
    } catch (err) {
      setIsPageLoading(false);
      setPageError(API.getFriendlyErrorMessage(err as Error));
    }
  };

  const loadTelemetryAttributesForMetric: (
    metricName: string,
  ) => Promise<void> = async (metricName: string): Promise<void> => {
    if (!metricName) {
      return;
    }

    if (
      loadingMetricAttributes.has(metricName) ||
      loadedMetricAttributes.has(metricName)
    ) {
      return;
    }

    try {
      setLoadingMetricAttributes((prev: Set<string>) => {
        const next: Set<string> = new Set(prev);
        next.add(metricName);
        return next;
      });
      setTelemetryAttributesError("");

      const attributes: Array<string> = await MetricUtil.getTelemetryAttributes(
        { metricName },
      );

      setTelemetryAttributesByMetric((prev: Record<string, Array<string>>) => {
        return {
          ...prev,
          [metricName]: attributes,
        };
      });
      setLoadedMetricAttributes((prev: Set<string>) => {
        const next: Set<string> = new Set(prev);
        next.add(metricName);
        return next;
      });
    } catch (err) {
      setTelemetryAttributesError(
        translator.translateTemplate(
          "We couldn't load metric attributes. {{error}}",
          { error: errorInSentence(API.getFriendlyErrorMessage(err as Error)) },
        ),
      );
    } finally {
      setLoadingMetricAttributes((prev: Set<string>) => {
        const next: Set<string> = new Set(prev);
        next.delete(metricName);
        return next;
      });
    }
  };

  const loadAttributeValues: (
    metricName: string,
    attributeKey: string,
  ) => Promise<void> = async (
    metricName: string,
    attributeKey: string,
  ): Promise<void> => {
    const cacheKey: string = `${metricName}:${attributeKey}`;

    if (loadedAttributeValuesRef.current.has(cacheKey)) {
      return;
    }

    loadedAttributeValuesRef.current.add(cacheKey);

    setLoadingAttributeValues(
      (prev: Record<string, Set<string>>): Record<string, Set<string>> => {
        const next: Set<string> = new Set(prev[metricName] || []);
        next.add(attributeKey);
        return { ...prev, [metricName]: next };
      },
    );

    try {
      const values: Array<string> =
        await MetricUtil.getTelemetryAttributeValues({
          attributeKey,
          metricName,
        });

      /*
       * A value search (search-as-you-type) may have superseded this default
       * load while it was in flight — don't clobber the filtered results with
       * the unfiltered list.
       */
      if ((valueSearchSeqRef.current[cacheKey] || 0) === 0) {
        setAttributeValueSuggestions(
          (prev: Record<string, Record<string, Array<string>>>) => {
            return {
              ...prev,
              [metricName]: {
                ...(prev[metricName] || {}),
                [attributeKey]: values,
              },
            };
          },
        );
      }
    } catch {
      // Silently fail — value suggestions are best-effort
      loadedAttributeValuesRef.current.delete(cacheKey);
    } finally {
      /*
       * If a value search has taken over (seq > 0) it owns the loading
       * lifecycle for this key; leave the spinner to it.
       */
      if ((valueSearchSeqRef.current[cacheKey] || 0) === 0) {
        setLoadingAttributeValues(
          (prev: Record<string, Set<string>>): Record<string, Set<string>> => {
            const next: Set<string> = new Set(prev[metricName] || []);
            next.delete(attributeKey);
            return { ...prev, [metricName]: next };
          },
        );
      }
    }
  };

  const VALUE_SEARCH_DEBOUNCE_MS: number = 300;

  const searchAttributeValues: (
    metricName: string,
    attributeKey: string,
    searchText: string,
  ) => void = (
    metricName: string,
    attributeKey: string,
    searchText: string,
  ): void => {
    if (!metricName || !attributeKey) {
      return;
    }

    const cacheKey: string = `${metricName}:${attributeKey}`;

    // Surface the spinner right away while we debounce + fetch.
    setLoadingAttributeValues(
      (prev: Record<string, Set<string>>): Record<string, Set<string>> => {
        const next: Set<string> = new Set(prev[metricName] || []);
        next.add(attributeKey);
        return { ...prev, [metricName]: next };
      },
    );

    const existingTimer: ReturnType<typeof setTimeout> | undefined =
      valueSearchDebounceRef.current[cacheKey];
    if (existingTimer) {
      clearTimeout(existingTimer);
    }

    valueSearchDebounceRef.current[cacheKey] = setTimeout(() => {
      const seq: number = (valueSearchSeqRef.current[cacheKey] || 0) + 1;
      valueSearchSeqRef.current[cacheKey] = seq;

      MetricUtil.getTelemetryAttributeValues({
        attributeKey,
        metricName,
        searchText,
      })
        .then((values: Array<string>) => {
          // Drop stale responses superseded by a newer keystroke.
          if (valueSearchSeqRef.current[cacheKey] !== seq) {
            return;
          }
          setAttributeValueSuggestions(
            (prev: Record<string, Record<string, Array<string>>>) => {
              return {
                ...prev,
                [metricName]: {
                  ...(prev[metricName] || {}),
                  [attributeKey]: values,
                },
              };
            },
          );
        })
        .catch(() => {
          // Best-effort suggestions — ignore failures.
        })
        .finally(() => {
          // Only the latest in-flight search clears the spinner.
          if (valueSearchSeqRef.current[cacheKey] !== seq) {
            return;
          }
          setLoadingAttributeValues(
            (
              prev: Record<string, Set<string>>,
            ): Record<string, Set<string>> => {
              const next: Set<string> = new Set(prev[metricName] || []);
              next.delete(attributeKey);
              return { ...prev, [metricName]: next };
            },
          );
        });
    }, VALUE_SEARCH_DEBOUNCE_MS);
  };

  const handleAdvancedFiltersToggle: (
    show: boolean,
    metricName?: string,
  ) => void = (show: boolean, metricName?: string): void => {
    if (show && metricName) {
      void loadTelemetryAttributesForMetric(metricName);
    }
  };

  const fetchAggregatedResults: PromiseVoidFunction =
    async (): Promise<void> => {
      /*
       * Claim the latest-fetch token. Any fetch that starts after this
       * one bumps the ref, and this fetch then drops its own results
       * instead of committing them out of order.
       */
      const fetchSeq: number = ++fetchSeqRef.current;

      setIsMetricResultsLoading(true);
      props.onIsFetchingResultsChange?.(true);

      if (
        !effectiveData.startAndEndDate?.startValue ||
        !effectiveData.startAndEndDate?.endValue
      ) {
        setIsMetricResultsLoading(false);
        props.onIsFetchingResultsChange?.(false);
        return;
      }

      /*
       * Nothing chartable selected yet (fresh explorer, or the user
       * cleared every metric name) — show the empty state instead of
       * firing aggregate queries for empty metric names.
       */
      const hasAnySelectedMetric: boolean = effectiveData.queryConfigs.some(
        (queryConfig: MetricQueryConfigData) => {
          return Boolean(
            queryConfig.metricQueryData?.filterData?.metricName?.toString(),
          );
        },
      );

      if (!hasAnySelectedMetric) {
        setMetricResults([]);
        setMetricResultsError("");
        setIsMetricResultsLoading(false);
        props.onIsFetchingResultsChange?.(false);
        return;
      }

      try {
        /*
         * Compare mode: the SAME queries over the window shifted back by
         * exactly one window width, same aggregation interval so previous
         * buckets are congruent with current ones modulo the shift. The
         * distinct window gives it its own fetch-cache identity.
         */
        const windowStart: Date | undefined =
          effectiveData.startAndEndDate?.startValue;
        const windowEnd: Date | undefined =
          effectiveData.startAndEndDate?.endValue;
        const windowMs: number =
          props.compareWithPreviousPeriod &&
          windowStart instanceof Date &&
          windowEnd instanceof Date
            ? windowEnd.getTime() - windowStart.getTime()
            : 0;

        const [results, previousResults]: [
          Array<AggregatedResult>,
          Array<AggregatedResult> | null,
        ] = await Promise.all([
          MetricUtil.fetchResults({
            metricViewData: effectiveData,
            aggregationInterval: aggregationInterval,
            refreshNonce: props.refreshNonce,
            /*
             * MetricView renders MetricCharts' Top-N controls and the
             * "Showing top k of N" truncation banner, so it opts in to
             * the default server-side Top-N cap for grouped queries.
             */
            defaultTopN: true,
          }),
          windowMs > 0
            ? MetricUtil.fetchResults({
                metricViewData: {
                  ...effectiveData,
                  startAndEndDate: new InBetween<Date>(
                    new Date(windowStart!.getTime() - windowMs),
                    new Date(windowEnd!.getTime() - windowMs),
                  ),
                },
                aggregationInterval: aggregationInterval,
                refreshNonce: props.refreshNonce,
                defaultTopN: true,
              }).catch((): null => {
                // Ghosts are best-effort — never break the live charts.
                return null;
              })
            : Promise.resolve(null),
        ]);

        // A newer fetch superseded this one — drop the stale results.
        if (fetchSeqRef.current !== fetchSeq) {
          return;
        }

        setMetricResults(results);
        setMetricResultsPrevious(windowMs > 0 ? previousResults : null);
        setCompareOffsetMs(windowMs);
        setMetricResultsError("");
        setHasFetchedResultsOnce(true);
      } catch (err: unknown) {
        if (fetchSeqRef.current !== fetchSeq) {
          return;
        }
        setMetricResultsError(API.getFriendlyErrorMessage(err as Error));
      }

      setIsMetricResultsLoading(false);
      props.onIsFetchingResultsChange?.(false);
    };

  /*
   * Chart drag-to-zoom. A host override wins; otherwise narrow the view's
   * own window through onChange — any embed whose onChange round-trips
   * the data gets zoom for free. A zoomed window is pinned, so any
   * relative rangeToken is cleared.
   */
  const handleChartTimeRangeSelect: (startTime: Date, endTime: Date) => void = (
    startTime: Date,
    endTime: Date,
  ): void => {
    if (props.onTimeRangeSelect) {
      props.onTimeRangeSelect(startTime, endTime);
      return;
    }

    if (props.onChange) {
      props.onChange({
        ...props.data,
        startAndEndDate: new InBetween<Date>(startTime, endTime),
        rangeToken: undefined,
      });
    }
  };

  const hasAnySelectedMetric: boolean = props.data.queryConfigs.some(
    (queryConfig: MetricQueryConfigData) => {
      return Boolean(
        queryConfig.metricQueryData?.filterData?.metricName?.toString(),
      );
    },
  );

  /*
   * How many charts the view draws: a query overlaid on the one before it
   * draws on that query's chart, so it is no chart of its own.
   */
  const chartCount: number = MetricQueryOverlay.getChartCount(
    effectiveData.queryConfigs,
    effectiveData.formulaConfigs.length,
  );

  /*
   * What the charts have to show, for a host that explains an empty view
   * (see onResultsStateChange). Read from the same state the render below
   * draws, so the host is never told "empty" while a loader, an error or a
   * chart with data is on screen.
   */
  const resultsState: MetricResultsState = getMetricResultsState({
    isCatalogLoading: isPageLoading,
    catalogError: pageError,
    isFetching: isMetricResultsLoading,
    fetchError: metricResultsError,
    hasFetchedOnce: hasFetchedResultsOnce,
    hasAnySelectedMetric: hasAnySelectedMetric,
    results: metricResults,
  });

  const onResultsStateChangeRef: React.MutableRefObject<
    ((state: MetricResultsState) => void) | undefined
  > = useRef<((state: MetricResultsState) => void) | undefined>(
    props.onResultsStateChange,
  );
  onResultsStateChangeRef.current = props.onResultsStateChange;

  // Once per change, whatever the host's callback identity does.
  useEffect(() => {
    onResultsStateChangeRef.current?.(resultsState);
  }, [resultsState]);

  /*
   * The view's own "Reset zoom" goes in the heading row above the charts
   * when the query builder is shown. Without the builder there is no such
   * row, so it floats on the charts instead (see below).
   */
  const floatsOwnZoomReset: boolean = Boolean(
    props.showOwnZoomReset && props.hideQueryElements,
  );

  type GetRefreshingIndicatorFunction = (className: string) => ReactElement;

  const getRefreshingIndicator: GetRefreshingIndicatorFunction = (
    className: string,
  ): ReactElement => {
    return (
      <div
        className={`pointer-events-none inline-flex items-center gap-1.5 rounded-full border border-gray-200 px-2.5 text-xs font-medium text-gray-500 shadow-sm ${className}`}
      >
        <Icon
          icon={IconProp.Refresh}
          className="h-3 w-3 animate-spin text-gray-400"
        />
        {translator.translateText("Refreshing")}
      </div>
    );
  };

  if (isPageLoading) {
    return <PageSkeleton shape="chart" />;
  }

  if (pageError) {
    return <ErrorMessage message={pageError} />;
  }

  return (
    <Fragment>
      <div className="space-y-4">
        {/* Time range selector */}
        {!props.hideStartAndEndDate && (
          <Card>
            <div className="-mt-5">
              <div className="flex items-center gap-2 mb-3">
                <span className="text-[11px] font-semibold uppercase tracking-wider text-gray-500">
                  {translator.translateText("Time Range")}
                </span>
              </div>
              <StartAndEndDate
                type={StartAndEndDateType.DateTime}
                value={props.data.startAndEndDate || undefined}
                onValueChanged={(startAndEndDate: InBetween<Date> | null) => {
                  if (props.onChange) {
                    props.onChange({
                      ...props.data,
                      startAndEndDate: startAndEndDate,
                    });
                  }
                }}
              />
            </div>
          </Card>
        )}

        {/* Query configs */}
        {!props.hideQueryElements && (
          <div>
            <div className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-gray-500">
              <span>{translator.translateText("Queries")}</span>
              {props.data.queryConfigs.length > 1 && (
                <span className="inline-flex h-4 min-w-[1rem] items-center justify-center rounded-full bg-gray-100 px-1 text-xs font-semibold text-gray-500">
                  {formatReaderNumber(props.data.queryConfigs.length)}
                </span>
              )}
            </div>
            <div className="space-y-3">
              {props.data.queryConfigs.map(
                (queryConfig: MetricQueryConfigData, index: number) => {
                  /*
                   * A query arriving with filters or group-bys (deep link,
                   * saved view) opens with its "Filters & grouping" section
                   * expanded so the active filters are visible.
                   */
                  const configuredAttributes: Record<string, unknown> =
                    ((
                      queryConfig.metricQueryData?.filterData as
                        | Record<string, unknown>
                        | undefined
                    )?.["attributes"] as Record<string, unknown> | undefined) ||
                    {};
                  const defaultShowAdvancedFilters: boolean =
                    Object.keys(configuredAttributes).length > 0 ||
                    MetricQueryServices.getServiceIds(queryConfig).length > 0 ||
                    (queryConfig.metricQueryData?.groupByAttributeKeys || [])
                      .length > 0;

                  return (
                    <MetricQueryConfig
                      key={index}
                      defaultShowAdvancedFilters={defaultShowAdvancedFilters}
                      onChange={(data: MetricQueryConfigData) => {
                        const newGraphConfigs: Array<MetricQueryConfigData> = [
                          ...props.data.queryConfigs,
                        ];
                        /*
                         * A new metric or filter takes its default
                         * aggregation, unless one was picked: a namespace's
                         * messages read as its queues' total.
                         */
                        newGraphConfigs[index] =
                          MetricQueryCloudAggregation.withFollowedAggregation({
                            previous: queryConfig,
                            next: data,
                            aggregationInterval:
                              props.queryReadInterval || aggregationInterval,
                          });
                        if (props.onChange) {
                          props.onChange({
                            ...props.data,
                            queryConfigs: newGraphConfigs,
                          });
                        }
                      }}
                      data={queryConfig}
                      hideCard={props.hideCardInQueryElements}
                      canOverlayWithPreviousQuery={index > 0}
                      overlayChartQueries={MetricQueryOverlay.getChartQueriesBefore(
                        props.data.queryConfigs,
                        index,
                      )}
                      telemetryAttributes={
                        telemetryAttributesByMetric[
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                            ""
                        ] || []
                      }
                      metricTypes={metricTypes}
                      onAdvancedFiltersToggle={(show: boolean) => {
                        handleAdvancedFiltersToggle(
                          show,
                          queryConfig.metricQueryData?.filterData?.metricName?.toString(),
                        );
                      }}
                      attributesLoading={loadingMetricAttributes.has(
                        queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                          "",
                      )}
                      attributesError={telemetryAttributesError}
                      telemetryAttributeValueSuggestions={
                        attributeValueSuggestions[
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                            ""
                        ] || {}
                      }
                      loadingAttributeValueKeys={Array.from(
                        loadingAttributeValues[
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                            ""
                        ] || [],
                      )}
                      onAttributeKeySelected={(attributeKey: string) => {
                        const metricName: string =
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                          "";
                        if (metricName && attributeKey) {
                          void loadAttributeValues(metricName, attributeKey);
                        }
                      }}
                      onAttributeValueSearch={(
                        attributeKey: string,
                        searchText: string,
                      ) => {
                        const metricName: string =
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                          "";
                        if (metricName && attributeKey) {
                          searchAttributeValues(
                            metricName,
                            attributeKey,
                            searchText,
                          );
                        }
                      }}
                      onMetricNameChanged={(metricName: string) => {
                        void loadTelemetryAttributesForMetric(metricName);
                      }}
                      onAttributesRetry={() => {
                        const metricName: string =
                          queryConfig.metricQueryData?.filterData?.metricName?.toString() ||
                          "";
                        if (metricName) {
                          setLoadedMetricAttributes((prev: Set<string>) => {
                            const next: Set<string> = new Set(prev);
                            next.delete(metricName);
                            return next;
                          });
                          void loadTelemetryAttributesForMetric(metricName);
                        }
                      }}
                      onRemove={() => {
                        if (props.data.queryConfigs.length === 1) {
                          setShowCannotRemoveOneRemainingQueryError(true);
                          return;
                        }

                        const newGraphConfigs: Array<MetricQueryConfigData> = [
                          ...props.data.queryConfigs,
                        ];
                        newGraphConfigs.splice(index, 1);

                        if (props.onChange) {
                          props.onChange({
                            ...props.data,
                            queryConfigs: newGraphConfigs,
                          });
                        }
                      }}
                    />
                  );
                },
              )}
            </div>
          </div>
        )}

        {/* Formula configs and Add buttons */}
        {!props.hideQueryElements && (
          <div className="space-y-3">
            {props.data.formulaConfigs.length > 0 && (
              <div className="space-y-3">
                {props.data.formulaConfigs.map(
                  (formulaConfig: MetricFormulaConfigData, index: number) => {
                    /*
                     * Formulas may reference any query variable as well as
                     * any formula variable defined before them — referencing
                     * a later formula would create a forward dependency the
                     * evaluator cannot resolve.
                     */
                    const availableVariables: Array<string> = [
                      ...props.data.queryConfigs.map(
                        (q: MetricQueryConfigData) => {
                          return q.metricAliasData?.metricVariable || "";
                        },
                      ),
                      ...props.data.formulaConfigs
                        .slice(0, index)
                        .map((f: MetricFormulaConfigData) => {
                          return f.metricAliasData?.metricVariable || "";
                        }),
                    ].filter((v: string) => {
                      return v !== "";
                    });

                    /*
                     * Derive the formula's unit family from variables it
                     * actually references in the formula string. Prefers a
                     * referenced query's native unit (so the dropdown shows
                     * the exact same family as its inputs); falls back to a
                     * referenced formula's configured display unit. When
                     * nothing shares a known family, MetricAlias falls back
                     * to its free-text input.
                     */
                    const formulaString: string =
                      formulaConfig.metricFormulaData?.metricFormula || "";
                    const referencedVars: Array<string> = (
                      formulaString.match(/\$?[A-Za-z_][A-Za-z0-9_]*/g) || []
                    ).map((v: string) => {
                      return v.replace(/^\$/, "").toLowerCase();
                    });

                    const formulaUnitFamilyBasedOn: string | undefined = (():
                      | string
                      | undefined => {
                      for (const refVar of referencedVars) {
                        const matchedQuery: MetricQueryConfigData | undefined =
                          props.data.queryConfigs.find(
                            (q: MetricQueryConfigData) => {
                              return (
                                (
                                  q.metricAliasData?.metricVariable || ""
                                ).toLowerCase() === refVar
                              );
                            },
                          );
                        if (matchedQuery) {
                          const metricName: string | undefined =
                            matchedQuery.metricQueryData?.filterData?.metricName?.toString();
                          const matchedType: MetricType | undefined =
                            findMetricType(metricTypes, metricName);
                          const candidate: string | undefined =
                            matchedType?.unit ||
                            matchedQuery.metricAliasData?.legendUnit ||
                            undefined;
                          if (candidate && candidate.trim()) {
                            return candidate;
                          }
                        }
                      }
                      for (const refVar of referencedVars) {
                        const matchedFormula:
                          | MetricFormulaConfigData
                          | undefined = props.data.formulaConfigs
                          .slice(0, index)
                          .find((f: MetricFormulaConfigData) => {
                            return (
                              (
                                f.metricAliasData?.metricVariable || ""
                              ).toLowerCase() === refVar
                            );
                          });
                        const candidate: string | undefined =
                          matchedFormula?.metricAliasData?.legendUnit ||
                          undefined;
                        if (candidate && candidate.trim()) {
                          return candidate;
                        }
                      }
                      return undefined;
                    })();

                    return (
                      <MetricGraphConfig
                        key={index}
                        onDataChanged={(data: MetricFormulaConfigData) => {
                          const newGraphConfigs: Array<MetricFormulaConfigData> =
                            [...props.data.formulaConfigs];
                          newGraphConfigs[index] = data;
                          if (props.onChange) {
                            props.onChange({
                              ...props.data,
                              formulaConfigs: newGraphConfigs,
                            });
                          }
                        }}
                        data={formulaConfig}
                        availableVariables={availableVariables}
                        unitFamilyBasedOn={formulaUnitFamilyBasedOn}
                        hideCard={props.hideCardInQueryElements}
                        onRemove={() => {
                          const newGraphConfigs: Array<MetricFormulaConfigData> =
                            [...props.data.formulaConfigs];
                          newGraphConfigs.splice(index, 1);
                          if (props.onChange) {
                            props.onChange({
                              ...props.data,
                              formulaConfigs: newGraphConfigs,
                            });
                          }
                        }}
                      />
                    );
                  },
                )}
              </div>
            )}

            {/* Add metric / Add formula buttons */}
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <button
                type="button"
                className="inline-flex items-center gap-1.5 rounded-md border border-dashed border-gray-300 bg-white px-3 py-1.5 text-xs font-medium text-gray-600 shadow-sm transition-colors hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                onClick={() => {
                  if (props.onChange) {
                    props.onChange({
                      ...props.data,
                      queryConfigs: [
                        ...props.data.queryConfigs,
                        getEmptyQueryConfigData(),
                      ],
                    });
                  }
                }}
              >
                <Icon icon={IconProp.Add} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Add Metric")}</span>
              </button>
              <button
                type="button"
                className="inline-flex items-center gap-1.5 rounded-md border border-dashed border-gray-300 bg-white px-3 py-1.5 text-xs font-medium text-gray-600 shadow-sm transition-colors hover:border-violet-300 hover:bg-violet-50 hover:text-violet-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                onClick={() => {
                  if (props.onChange) {
                    props.onChange({
                      ...props.data,
                      formulaConfigs: [
                        ...props.data.formulaConfigs,
                        getEmptyFormulaConfigData(),
                      ],
                    });
                  }
                }}
              >
                <Icon icon={IconProp.Calculator} className="h-3.5 w-3.5" />
                <span>{translator.translateText("Add Formula")}</span>
              </button>
            </div>
          </div>
        )}

        {/* Chart results */}
        {/*
         * Block loader for the very first load only. `!metricResultsError`
         * keeps a retry after a failed FIRST fetch on the plain error
         * message (matching the pre-banner behavior) instead of stacking
         * a loader on top of it.
         */}
        {isMetricResultsLoading &&
          !hasFetchedResultsOnce &&
          !metricResultsError && <ChartSkeleton />}

        {/*
         * Full-size error only before the FIRST successful fetch. Once
         * results exist, a failed refetch renders as a compact banner
         * above the still-mounted charts instead (below) — unmounting
         * MetricCharts here would wipe its per-chart series-control
         * state (hidden series, search, sort) and blank the charts even
         * though stale data is available.
         */}
        {metricResultsError && !hasFetchedResultsOnce && (
          <ErrorMessage message={metricResultsError} />
        )}

        {(!metricResultsError || hasFetchedResultsOnce) &&
          !hasAnySelectedMetric && (
            <div className="rounded-lg border border-dashed border-gray-300 bg-gray-50 px-6 py-12 text-center">
              <div className="mx-auto flex h-12 w-12 items-center justify-center rounded-full bg-gray-100">
                <Icon
                  icon={IconProp.ChartBar}
                  className="h-6 w-6 text-gray-400"
                />
              </div>
              <p className="mt-4 text-sm font-medium text-gray-900">
                {translator.translateText("Select a metric to get started")}
              </p>
              <p className="mt-1 text-xs text-gray-500">
                {translator.translateText(
                  props.hideQueryElements
                    ? "No metric is configured for this view."
                    : "Pick a metric in the query editor above and its chart will appear here.",
                )}
              </p>
              {/*
               * Only with no query at all: a query waiting for its metric
               * is filled in above, and a second empty one would not help.
               */}
              {!props.hideQueryElements &&
                props.data.queryConfigs.length === 0 && (
                  <div className="mt-4 flex justify-center">
                    <Button
                      title="Add metric query"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      buttonSize={ButtonSize.Small}
                      icon={IconProp.Add}
                      onClick={() => {
                        if (props.onChange) {
                          props.onChange({
                            ...props.data,
                            queryConfigs: [
                              ...props.data.queryConfigs,
                              getEmptyQueryConfigData(),
                            ],
                          });
                        }
                      }}
                    />
                  </div>
                )}
            </div>
          )}

        {(!metricResultsError || hasFetchedResultsOnce) &&
          hasAnySelectedMetric &&
          (!isMetricResultsLoading || hasFetchedResultsOnce) && (
            <div>
              {!props.hideQueryElements && (
                <div className="mb-2 flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-gray-500">
                  <span>{translator.translateText("Charts")}</span>
                  {/*
                   * Chart count, not result count: a query flagged
                   * overlayWithPreviousQuery draws on the previous query's
                   * chart, so it must not count as its own card.
                   */}
                  {chartCount > 1 ? (
                    <span className="inline-flex h-4 min-w-[1rem] items-center justify-center rounded-full bg-gray-100 px-1 text-xs font-semibold text-gray-500">
                      {formatReaderNumber(chartCount)}
                    </span>
                  ) : null}
                  {props.showOwnZoomReset ? (
                    /*
                     * At the end of the row that already heads the charts:
                     * beside what it resets, and not above the query
                     * editors, where it was often scrolled out of sight.
                     * -my-1 keeps the 24px button inside this 16px row, so
                     * showing it moves nothing; the row's capitals and
                     * letter spacing are the heading's, not the button's.
                     */
                    <ResetTimeRangeZoomButton className="ml-auto -my-1 normal-case tracking-normal" />
                  ) : (
                    <></>
                  )}
                </div>
              )}
              {/*
               * A refetch failed but earlier results are still on
               * screen — surface the error inline and keep the (stale)
               * charts mounted so series-control state survives.
               */}
              {metricResultsError && (
                <div
                  role="alert"
                  className="mb-2 flex items-start gap-2 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-xs text-red-700"
                >
                  <Icon
                    icon={IconProp.Error}
                    className="h-4 w-4 shrink-0 text-red-500"
                  />
                  <span>
                    <ErrorSentence
                      template="Couldn't refresh — showing previously loaded data. {{error}}"
                      error={metricResultsError}
                    />
                  </span>
                </div>
              )}
              <div className="relative">
                {/*
                 * Subtle refetch indicator — the charts stay mounted (see
                 * hasFetchedResultsOnce) so series-control state survives.
                 */}
                {floatsOwnZoomReset ? (
                  /*
                   * No heading row here, so the view's own "Reset zoom"
                   * floats, with the refetch indicator beside it. A row of
                   * its own pushed every chart down on each zoom and back
                   * up on each reset, right under a reader about to
                   * double-click. The top right corner inside the first
                   * chart holds its drag hint, so the pair sits centred on
                   * that chart's top border instead: the top of the panel
                   * for chart cards, 17px down (the divider and its pt-4)
                   * without them. With chart cards its upper half rides
                   * above the view, in the 16px top margin of the Card
                   * body every such host puts the view in.
                   */
                  <div
                    data-testid="metric-view-own-zoom-controls"
                    className={`pointer-events-none absolute right-2 z-10 flex -translate-y-1/2 items-center gap-2 ${
                      props.hideCardInCharts ? "top-[17px]" : "top-0"
                    }`}
                  >
                    {isMetricResultsLoading ? (
                      getRefreshingIndicator("bg-white py-0.5")
                    ) : (
                      <></>
                    )}
                    <ResetTimeRangeZoomButton className="pointer-events-auto rounded-full border border-gray-200 bg-white px-2.5 !py-0.5 shadow-sm" />
                  </div>
                ) : isMetricResultsLoading ? (
                  getRefreshingIndicator(
                    "absolute right-2 top-2 z-10 bg-white/90 py-1",
                  )
                ) : (
                  <></>
                )}
                <div
                  className={`${
                    props.hideCardInCharts
                      ? "pt-4 mt-2 border-t border-gray-200 flex flex-col flex-1 w-full"
                      : "grid grid-cols-1 gap-4"
                  }${isMetricResultsLoading ? " opacity-75 transition-opacity" : ""}`}
                  style={
                    props.hideCardInCharts
                      ? {
                          /*
                           * Charts without their cards stack one under
                           * another and share this panel evenly, so it gives
                           * each ~20rem of height (the chart's old fixed h-80,
                           * 320px). Per chart, not per result: two overlaid
                           * queries draw one chart, which a height per result
                           * stretched to twice its height (issue #9961).
                           *
                           * Charts in cards keep no such floor: each card's
                           * plot keeps its own 20rem (ChartGroup's min-h-80),
                           * and from lg up the cards sit two to a row. A
                           * height per chart counted every chart as a row of
                           * its own, so two charts side by side were
                           * stretched to 40rem each, and three to 30rem
                           * (issue #10043).
                           */
                          minHeight:
                            Math.min(chartCount, metricResults.length) * 20 +
                            "rem",
                        }
                      : undefined
                  }
                >
                  <MetricCharts
                    hideCard={props.hideCardInCharts}
                    /*
                     * The panel above only sets a minHeight, so it can grow:
                     * keep a plot floor and let the series controls add
                     * height instead of squeezing the plot to a sliver.
                     */
                    minPlotHeight={props.hideCardInCharts}
                    metricResults={metricResults}
                    metricTypes={metricTypes}
                    metricViewData={effectiveData}
                    /*
                     * The interval the results above were fetched with. The
                     * charts use it as their grid step so every slot is one
                     * backend bucket: re-deriving it from `effectiveData`
                     * would run the ladder over the ALIGNED window, whose
                     * floored start is slightly wider and can tip a window
                     * sitting on a tier boundary into the next tier.
                     */
                    aggregationInterval={aggregationInterval}
                    chartCssClass={props.chartCssClass}
                    thresholdLinesExtendAxis={props.thresholdLinesExtendAxis}
                    thresholds={props.thresholds}
                    enableSeriesActions={props.enableSeriesActions}
                    metricResultsPrevious={
                      props.compareWithPreviousPeriod && metricResultsPrevious
                        ? metricResultsPrevious
                        : undefined
                    }
                    compareOffsetMs={
                      props.compareWithPreviousPeriod && metricResultsPrevious
                        ? compareOffsetMs
                        : undefined
                    }
                    onQueryConfigsChange={(
                      queryConfigs: Array<MetricQueryConfigData>,
                    ) => {
                      /*
                       * onChange is a required prop, so MetricView hosts
                       * always own the write path — Top-N writes and the
                       * series menu's "Filter to this series" both round-
                       * trip through the host's onChange. (Read-only
                       * surfaces render MetricCharts directly, without
                       * this wrapper — e.g. dashboard widgets.)
                       */
                      props.onChange({
                        ...props.data,
                        /*
                         * The charts change their own copies of the queries;
                         * the host gets the editor's, with that change and
                         * without what the charts were narrowed to.
                         */
                        queryConfigs:
                          MetricViewChartQueries.toEditorQueryConfigs({
                            editorQueryConfigs: props.data.queryConfigs,
                            chartQueryConfigs: effectiveData.queryConfigs,
                            changedQueryConfigs: queryConfigs,
                          }),
                      });
                    }}
                    onTimeRangeSelect={
                      /*
                       * Charts advertise drag-to-zoom (crosshair, hint,
                       * selection) purely on this callback's presence —
                       * hosts whose onChange can't honor a window change
                       * disable it so the affordance isn't a no-op.
                       */
                      props.disableChartZoom
                        ? undefined
                        : props.onTimeRangeSelect || handleChartTimeRangeSelect
                    }
                    onTimeRangeReset={
                      props.disableChartZoom
                        ? undefined
                        : props.onTimeRangeReset
                    }
                    timeReferenceLines={props.timeReferenceLines}
                    referenceRegions={props.referenceRegions}
                  />
                </div>
              </div>
            </div>
          )}
      </div>

      {showCannotRemoveOneRemainingQueryError ? (
        <ConfirmModal
          title={`Cannot Remove Query`}
          description={`Cannot remove query because there must be at least one query.`}
          isLoading={false}
          submitButtonText={"Close"}
          submitButtonType={ButtonStyleType.NORMAL}
          onSubmit={() => {
            return setShowCannotRemoveOneRemainingQueryError(false);
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

interface LocalZoomOverride {
  /** The window the view shows instead of the host's. */
  timeRange: RangeStartAndEndDateTime;
  /** The host's window when the zoom was made; a new one ends it. */
  hostTimeRange: RangeStartAndEndDateTime;
}

/**
 * MetricView with its charts' drag-to-zoom resolved. In order:
 *
 * 1. disableChartZoom: no zoom at all, and none borrowed from the page.
 * 2. The host's own onTimeRangeSelect (and onTimeRangeReset).
 * 3. localChartZoom: a display-only zoom of this view (see the prop).
 * 4. The enclosing page's zoom (TimeRangeZoomScope), so a drag here
 *    retimes the page and a double-click puts the page back.
 * 5. Otherwise the view zooms its own window through the host's onChange
 *    and remembers where it started, so a double-click or "Reset zoom"
 *    returns there.
 *
 * In 3 and 5 the view is the one keeping the zoom, so it also shows a
 * "Reset zoom" button while zoomed, for anyone who does not know to
 * double-click a chart (or cannot). It sits with the charts, and showing
 * it moves nothing (see showOwnZoomReset).
 */
const MetricView: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const pageZoom: ChartTimeRangeZoomContextValue | null =
    useChartTimeRangeZoom();
  const hostTimeRange: RangeStartAndEndDateTime = MetricViewTimeRange.fromData(
    props.data,
  );

  /*
   * The zoom callbacks stay identity-stable, so they read the latest data
   * and onChange through refs.
   */
  const latestData: React.MutableRefObject<MetricViewData> =
    useRef<MetricViewData>(props.data);
  latestData.current = props.data;
  const latestOnChange: React.MutableRefObject<(data: MetricViewData) => void> =
    useRef<(data: MetricViewData) => void>(props.onChange);
  latestOnChange.current = props.onChange;
  const latestHostTimeRange: React.MutableRefObject<RangeStartAndEndDateTime> =
    useRef<RangeStartAndEndDateTime>(hostTimeRange);
  latestHostTimeRange.current = hostTimeRange;

  // 5: the host's own window, zoomed through its onChange.
  const onOwnTimeRangeChange: (timeRange: RangeStartAndEndDateTime) => void =
    useCallback((timeRange: RangeStartAndEndDateTime): void => {
      latestOnChange.current(
        MetricViewTimeRange.applyToData(latestData.current, timeRange),
      );
    }, []);
  const ownZoom: TimeRangeZoom = useTimeRangeZoom({
    timeRange: hostTimeRange,
    onTimeRangeChange: onOwnTimeRangeChange,
  });

  // 3: a display-only window kept here; a new host window ends it.
  const [localOverride, setLocalOverride] = useState<LocalZoomOverride | null>(
    null,
  );
  const activeLocalOverride: LocalZoomOverride | null =
    localOverride &&
    TimeRangeZoomUtil.isSameRange(localOverride.hostTimeRange, hostTimeRange)
      ? localOverride
      : null;
  const onLocalTimeRangeChange: (timeRange: RangeStartAndEndDateTime) => void =
    useCallback((timeRange: RangeStartAndEndDateTime): void => {
      const currentHostTimeRange: RangeStartAndEndDateTime =
        latestHostTimeRange.current;
      setLocalOverride(
        TimeRangeZoomUtil.isSameRange(timeRange, currentHostTimeRange)
          ? null
          : { timeRange: timeRange, hostTimeRange: currentHostTimeRange },
      );
    }, []);
  const localZoom: TimeRangeZoom = useTimeRangeZoom({
    timeRange: activeLocalOverride
      ? activeLocalOverride.timeRange
      : hostTimeRange,
    onTimeRangeChange: onLocalTimeRangeChange,
  });

  if (props.disableChartZoom) {
    return (
      <TimeRangeZoomProvider zoom={null}>
        <MetricViewBody {...props} />
      </TimeRangeZoomProvider>
    );
  }

  if (props.onTimeRangeSelect) {
    return <MetricViewBody {...props} />;
  }

  type RenderOwnZoomFunction = (
    zoom: TimeRangeZoom,
    bodyProps: MetricViewBodyProps,
  ) => ReactElement;

  const renderWithOwnZoom: RenderOwnZoomFunction = (
    zoom: TimeRangeZoom,
    bodyProps: MetricViewBodyProps,
  ): ReactElement => {
    return (
      <TimeRangeZoomProvider zoom={zoom}>
        <MetricViewBody
          {...bodyProps}
          onTimeRangeSelect={zoom.zoomToTimeRange}
          onTimeRangeReset={zoom.isZoomed ? zoom.resetZoom : undefined}
          showOwnZoomReset={true}
        />
      </TimeRangeZoomProvider>
    );
  };

  if (props.localChartZoom) {
    return renderWithOwnZoom(localZoom, {
      ...props,
      data: activeLocalOverride
        ? MetricViewTimeRange.applyToData(
            props.data,
            activeLocalOverride.timeRange,
          )
        : props.data,
      /*
       * Everything else the view writes back (query edits, Top-N) goes to
       * the host - on the host's own window, never the zoomed one.
       */
      onChange: (data: MetricViewData): void => {
        props.onChange({
          ...data,
          startAndEndDate: props.data.startAndEndDate,
          rangeToken: props.data.rangeToken,
        });
      },
    });
  }

  if (pageZoom) {
    return (
      <MetricViewBody
        {...props}
        onTimeRangeSelect={pageZoom.onTimeRangeSelect}
        onTimeRangeReset={pageZoom.onTimeRangeReset}
      />
    );
  }

  return renderWithOwnZoom(ownZoom, props);
};

export default MetricView;
