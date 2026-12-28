import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import DashboardChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardChartComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import MetricCharts from "../../Metrics/MetricCharts";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricUtil from "../../Metrics/Utils/Metrics";
import API from "Common/UI/Utils/API/API";
import JSONFunctions from "Common/Types/JSONFunctions";
import MetricQueryConfigData, {
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import { MetricQueryFallbackHint } from "Common/Types/Metrics/MetricQueryFallback";
import MetricQueryFallbackUtil, {
  ChartedMetricQueries,
} from "Common/Utils/Metrics/MetricQueryFallback";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardWidgetError from "./DashboardWidgetError";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import OneUptimeDate from "Common/Types/Date";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import DashboardVariableInterpolation from "Common/Utils/Dashboard/VariableInterpolation";
import ExplorerLink from "../../Metrics/Utils/ExplorerLink";
import { isPublicDashboard } from "../Utils/PublicDashboardContext";
import {
  useDashboardWidgetPlace,
  useIsDashboardWidgetPreview,
} from "./DashboardWidgetPreview";
import {
  DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME,
  DASHBOARD_WIDGET_SETUP_LINE_TEST_ID,
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";
import {
  isMetricWidgetQuerySet,
  withAverageWhenNotAggregated,
} from "./MetricWidgetQuery";
import DashboardWidgetLine from "./DashboardWidgetLine";
import RetiredCloudMetricNotice from "../../Metrics/RetiredCloudMetricNotice";
import InvestigationDrawer from "../../Telemetry/LazyInvestigationDrawer";
import useEventTimeReferenceLines, {
  EventTimeReferenceLines,
} from "../../Metrics/Utils/UseEventTimeReferenceLines";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardChartComponent;
}

/*
 * Time-series chart over a OneUptime METRIC query. Charting an external
 * Data Source is a separate widget type (DashboardDataSourceChartComponent)
 * with its own query editor, so nothing here has to branch on where the
 * data came from.
 */
const DashboardChartComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [metricResults, setMetricResults] = useState<Array<AggregatedResult>>(
    [],
  );
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  /*
   * The slots the last fetch drew from their query's fallback
   * (MetricQueryConfigData.fallback): set with the results they belong to,
   * and always [] for a chart whose queries have no fallback.
   */
  const [fallbackIndexes, setFallbackIndexes] = useState<Array<number>>([]);

  const primaryQueryConfig: MetricQueryConfigData | undefined =
    props.component.arguments.metricQueryConfig;
  const additionalQueryConfigs: Array<MetricQueryConfigData> | undefined =
    props.component.arguments.metricQueryConfigs;
  const formulaConfigsArg: Array<MetricFormulaConfigData> | undefined =
    props.component.arguments.metricFormulaConfigs;

  /*
   * Stabilize derived values so this component does not re-fetch (or
   * cause MetricCharts to re-render) every time the parent re-renders
   * with structurally-identical inputs. The dashboard parent emits new
   * object references on most render passes (timer ticks, drag state,
   * canvas resize), so without these memos every chart would refetch
   * on each tick.
   */
  const queryConfigs: Array<MetricQueryConfigData> = useMemo(() => {
    const configs: Array<MetricQueryConfigData> = [];
    if (primaryQueryConfig) {
      configs.push(primaryQueryConfig);
    }
    if (additionalQueryConfigs && additionalQueryConfigs.length > 0) {
      configs.push(...additionalQueryConfigs);
    }
    /*
     * A query that names no aggregation is drawn as its average, as its
     * settings show it (withAverageWhenNotAggregated): the read, the
     * chart's own details and Open in Metric Explorer all read it so.
     */
    return DashboardVariableInterpolation.applyToQueryConfigs(
      configs.map(withAverageWhenNotAggregated),
      props.variables,
    );
  }, [primaryQueryConfig, additionalQueryConfigs, props.variables]);

  const formulaConfigs: Array<MetricFormulaConfigData> = useMemo(() => {
    return formulaConfigsArg && formulaConfigsArg.length > 0
      ? formulaConfigsArg
      : [];
  }, [formulaConfigsArg]);

  /*
   * Namespace for transient Top-N overrides. This widget renders
   * MetricCharts WITHOUT onQueryConfigsChange (read-only), so its Top-N /
   * "Show all" controls write into MetricUtil's module-global override
   * registry. Widget query configs are typically id-less with the default
   * variable "a", whose fallback key collides across every widget —
   * scoping by componentId keeps one widget's choice from leaking into
   * the fetches of every other chart widget. Passed to BOTH MetricCharts
   * (writes) and fetchResults (reads) so the keys stay paired.
   */
  const topNOverrideScope: string = props.componentId.toString();

  // Drop this widget's transient overrides when it unmounts.
  useEffect(() => {
    return () => {
      MetricUtil.clearQueryTopNOverridesForScope(topNOverrideScope);
    };
  }, [topNOverrideScope]);

  /*
   * refreshTick is a dep so each auto-refresh re-resolves the relative
   * range ("Past 1 hour") to a fresh concrete window; without it the
   * window is frozen at mount and every refresh re-queries stale data.
   */
  const startAndEndDate: ReturnType<
    typeof RangeStartAndEndDateTimeUtil.getStartAndEndDate
  > = useMemo(() => {
    return RangeStartAndEndDateTimeUtil.getStartAndEndDate(
      props.dashboardStartAndEndDate,
    );
  }, [props.dashboardStartAndEndDate, props.refreshTick]);

  /*
   * Drag-to-zoom FALLBACK: a widget-local window, used only when the host
   * did not hand down onDashboardTimeRangeSelect. On a real dashboard the
   * gesture retimes the whole board (that is the point — a spike is read
   * across every panel at once), so this path only runs where the widget
   * is mounted standalone. It survives auto-refresh ticks (the user is
   * mid-investigation; a rolling re-anchor would yank the window away)
   * and clears when the dashboard's own time range changes — an explicit
   * range pick is a statement about what the user wants to see.
   */
  const [zoomWindow, setZoomWindow] = useState<InBetween<Date> | null>(null);

  // The zoomed window under investigation (opens the side panel).
  const [investigationWindow, setInvestigationWindow] =
    useState<InBetween<Date> | null>(null);

  useEffect(() => {
    setZoomWindow(null);
  }, [props.dashboardStartAndEndDate]);

  const effectiveStartAndEndDate: InBetween<Date> | null =
    zoomWindow || startAndEndDate;

  const metricViewData: MetricViewData = useMemo(() => {
    return {
      queryConfigs: queryConfigs,
      startAndEndDate: effectiveStartAndEndDate,
      formulaConfigs: formulaConfigs,
    };
  }, [queryConfigs, effectiveStartAndEndDate, formulaConfigs]);

  /*
   * Latest props in a ref so fetchAggregatedResults can stay stable
   * across renders without React warning about missing deps.
   */
  const metricViewDataRef: React.MutableRefObject<MetricViewData> =
    useRef<MetricViewData>(metricViewData);
  metricViewDataRef.current = metricViewData;

  /*
   * Monotonic fetch sequence: zoom → reset (or rapid re-zooms) can put two
   * aggregate calls in flight, and the SLOWER one answering last would
   * paint the wrong window's data under the current window's axis. Each
   * fetch takes a ticket; only the holder of the latest ticket may write
   * results/errors back into state.
   */
  const fetchSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchAggregatedResults: () => Promise<void> = useCallback(async () => {
    const data: MetricViewData = metricViewDataRef.current;
    const fetchSequence: number = ++fetchSequenceRef.current;
    const isCurrentFetch: () => boolean = (): boolean => {
      return fetchSequenceRef.current === fetchSequence;
    };
    setIsLoading(true);

    if (!data.startAndEndDate?.startValue || !data.startAndEndDate?.endValue) {
      setIsLoading(false);
      setError("Please select a valid start and end date.");
      return;
    }

    /*
     * Nothing to read until a metric is picked: the widget says so in its
     * place (isMetricPicked below), and an earlier read's error has nothing
     * left to be about.
     */
    if (!isMetricWidgetQuerySet(data.queryConfigs?.[0])) {
      setIsLoading(false);
      setError("");
      return;
    }

    try {
      const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
        metricViewData: data,
        /*
         * The chart widget renders MetricCharts' Top-N controls and the
         * truncation banner, so it opts in to the default server-side
         * Top-N cap for grouped queries.
         */
        defaultTopN: true,
        topNOverrideScope,
      });

      if (!isCurrentFetch()) {
        return;
      }

      /*
       * A query with a fallback that came back empty is asked again with
       * the fallback in its slot, and the fallback is drawn where it has
       * data (Common/Utils/Metrics/MetricQueryFallback). A chart without
       * fallbacks, or whose queries all have data, makes no second request.
       */
      let charted: ChartedMetricQueries = MetricQueryFallbackUtil.resolve({
        queryConfigs: data.queryConfigs,
        results: results,
      });

      const fallbackQueryConfigs: Array<MetricQueryConfigData> | null =
        MetricQueryFallbackUtil.getFallbackQueryConfigs(
          data.queryConfigs,
          results,
        );

      if (fallbackQueryConfigs) {
        let fallbackResults: Array<AggregatedResult> | undefined = undefined;

        try {
          fallbackResults = await MetricUtil.fetchResults({
            metricViewData: { ...data, queryConfigs: fallbackQueryConfigs },
            defaultTopN: true,
            topNOverrideScope,
          });
        } catch {
          /*
           * A fallback that cannot be read is drawn as none: the main
           * queries' own (empty) chart, as before fallbacks existed.
           */
          fallbackResults = undefined;
        }

        if (!isCurrentFetch()) {
          return;
        }

        charted = MetricQueryFallbackUtil.resolve({
          queryConfigs: data.queryConfigs,
          results: results,
          fallbackResults: fallbackResults,
        });
      }

      setMetricResults(charted.results);
      setFallbackIndexes((previous: Array<number>): Array<number> => {
        return MetricQueryFallbackUtil.isSameFallbackIndexes(
          previous,
          charted.fallbackIndexes,
        )
          ? previous
          : charted.fallbackIndexes;
      });
      setError("");
    } catch (err: unknown) {
      if (!isCurrentFetch()) {
        return;
      }
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    if (isCurrentFetch()) {
      setIsLoading(false);
    }
  }, [topNOverrideScope]);

  /*
   * Fetch when the bound time range, the query config shape, or the
   * external refresh tick change. metricTypes is intentionally not in
   * the dep list — it is only used downstream for unit display in
   * MetricCharts and changing its array reference (which the parent
   * does on every render) must not trigger another aggregate call.
   */
  useEffect(() => {
    fetchAggregatedResults();
  }, [
    effectiveStartAndEndDate,
    queryConfigs,
    formulaConfigs,
    props.refreshTick,
    fetchAggregatedResults,
  ]);

  const getMetricChartType: () => MetricChartType = useCallback(() => {
    if (props.component.arguments.chartType === DashboardChartType.Bar) {
      return MetricChartType.BAR;
    }
    if (
      props.component.arguments.chartType === DashboardChartType.Area ||
      props.component.arguments.chartType === DashboardChartType.StackedArea
    ) {
      return MetricChartType.AREA;
    }
    return MetricChartType.LINE;
  }, [props.component.arguments.chartType]);

  /*
   * The queries drawn: each one's own, or its fallback in the slots the
   * last fetch fell back in - the very same array when none did. Explorer
   * links and Investigate read these too, so they open what the chart shows.
   */
  const chartedQueryConfigs: Array<MetricQueryConfigData> = useMemo(() => {
    return MetricQueryFallbackUtil.withFallbacks(queryConfigs, fallbackIndexes);
  }, [queryConfigs, fallbackIndexes]);

  // Why the chart draws a fallback, and where the fix is: one line each.
  const fallbackHints: Array<MetricQueryFallbackHint> = useMemo(() => {
    return MetricQueryFallbackUtil.getHints(queryConfigs, fallbackIndexes);
  }, [queryConfigs, fallbackIndexes]);

  const chartMetricViewData: MetricViewData = useMemo(() => {
    return {
      queryConfigs: chartedQueryConfigs.map((config: MetricQueryConfigData) => {
        return {
          ...config,
          metricAliasData: {
            metricVariable: config.metricAliasData?.metricVariable || undefined,
            title: config.metricAliasData?.title || undefined,
            description: config.metricAliasData?.description || undefined,
            isMetricTypeDescription:
              config.metricAliasData?.isMetricTypeDescription,
            legend: config.metricAliasData?.legend || undefined,
            legendUnit: config.metricAliasData?.legendUnit || undefined,
          },
          chartType: config.chartType || getMetricChartType(),
        };
      }),
      startAndEndDate: effectiveStartAndEndDate,
      /*
       * Relative dashboard ranges ("Past 1 hour") carry their token so
       * explorer links keep ROLLING instead of pinning the instant the
       * link was built; a zoomed window is a deliberate pin and carries
       * none (getValidRangeToken drops Custom/garbage on serialization).
       */
      rangeToken: zoomWindow ? undefined : props.dashboardStartAndEndDate.range,
      formulaConfigs: formulaConfigs.map((config: MetricFormulaConfigData) => {
        return {
          ...config,
          chartType: config.chartType || getMetricChartType(),
        };
      }),
    };
  }, [
    chartedQueryConfigs,
    formulaConfigs,
    effectiveStartAndEndDate,
    zoomWindow,
    props.dashboardStartAndEndDate.range,
    getMetricChartType,
  ]);

  /*
   * A playlist's turn on a screen (isPlayback) is a display: no Investigate,
   * no Open in Explorer, no series menus and no drag-to-zoom. The drawer
   * Investigate opens would land under the player, which covers the whole
   * window, and a screen nobody touches needs none of them.
   */
  const isPlayback: boolean = Boolean(props.isPlayback);

  /*
   * The widget settings' live preview (issue #6859) is drawn over a board
   * being edited: whatever would take the reader to another page - Open in
   * Explorer, Investigate's links, a series' menu, an exemplar's, an
   * incident's marker - would take the unsaved widgets with it. It draws
   * the chart, and its zoom, with none of them.
   */
  const isPreview: boolean = useIsDashboardWidgetPreview();

  /*
   * "Open in Explorer" deep link for this widget's queries. Suppressed on
   * the unauthenticated public dashboard (no project session, so the
   * explorer route would just bounce to login), in edit mode and in the
   * live preview (a navigation mid-edit would drop unsaved dashboard
   * changes) and in a playlist's turn.
   */
  const showOpenInExplorer: boolean =
    !isPublicDashboard() &&
    !props.isEditMode &&
    !isPreview &&
    !isPlayback &&
    queryConfigs.length > 0;

  const handleOpenInExplorer: (
    event: React.MouseEvent<HTMLButtonElement>,
  ) => void = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>): void => {
      // Don't let the click also select/drag the widget underneath.
      event.stopPropagation();
      ExplorerLink.openInExplorer(chartMetricViewData);
    },
    [chartMetricViewData],
  );

  /*
   * Drag-to-zoom is a view-mode affordance: in edit mode the drag gesture
   * belongs to widget move/resize, and mid-edit navigation state (the
   * zoom bar's explorer link) would invite losing unsaved changes.
   *
   * The selected window goes to the DASHBOARD when the shell offers to
   * take it, so every panel re-queries the same range; the widget-local
   * zoom is only the standalone fallback.
   */
  const onDashboardTimeRangeSelect:
    | ((startTime: Date, endTime: Date) => void)
    | undefined = props.onDashboardTimeRangeSelect;
  const onDashboardTimeRangeReset: (() => void) | undefined =
    props.onDashboardTimeRangeReset;

  const handleChartTimeRangeSelect: (startTime: Date, endTime: Date) => void =
    useCallback(
      (startTime: Date, endTime: Date): void => {
        if (onDashboardTimeRangeSelect) {
          onDashboardTimeRangeSelect(startTime, endTime);
          return;
        }
        setZoomWindow(new InBetween<Date>(startTime, endTime));
      },
      [onDashboardTimeRangeSelect],
    );

  const handleChartTimeRangeReset: () => void = useCallback((): void => {
    if (onDashboardTimeRangeReset) {
      onDashboardTimeRangeReset();
      return;
    }
    setZoomWindow(null);
  }, [onDashboardTimeRangeReset]);

  const enableChartZoom: boolean = !props.isEditMode && !isPlayback;

  /*
   * Until a metric is picked the chart draws what it needs instead of an
   * empty plot, in words for where it is drawn: a click opens its settings
   * only on the board being edited, its settings are right below it in the
   * Live Preview, and a reader is only told what is missing (issue #7160).
   */
  const isMetricPicked: boolean = isMetricWidgetQuerySet(queryConfigs[0]);
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Metric,
    useDashboardWidgetPlace(props.isEditMode),
  );

  /*
   * Only offer double-click-to-reset while there is a zoom to undo. The
   * chart library delays single clicks to tell them apart from a
   * double-click, so an always-on handler would tax every bucket click
   * for a gesture that could not do anything.
   */
  const canResetChartZoom: boolean =
    enableChartZoom &&
    (onDashboardTimeRangeReset
      ? Boolean(props.isDashboardTimeRangeZoomed)
      : Boolean(zoomWindow));

  /*
   * Series investigate menus navigate to explorer/telemetry pages, so
   * they follow the same gating as the Open in Explorer button.
   */
  const enableSeriesActions: boolean =
    !isPublicDashboard() && !props.isEditMode && !isPreview && !isPlayback;

  /*
   * Incident/alert/change-event markers for this widget's window (the
   * hook no-ops on public dashboards — no session to fetch with). Uses
   * the EFFECTIVE window so zooming refetches markers for the zoomed
   * range.
   */
  const { lines: eventReferenceLines }: EventTimeReferenceLines =
    useEventTimeReferenceLines({
      enabled: true,
      window: effectiveStartAndEndDate,
      queryConfigs: queryConfigs,
      refreshTick: props.refreshTick,
      opensEvents: !isPreview,
    });

  /*
   * The setup prompt outranks the loading skeleton and the error, as on
   * the Value and Gauge widgets: there is nothing to load, and nothing
   * left to be wrong about.
   */
  if (!isMetricPicked) {
    const setupTitle: string =
      props.component.arguments.chartTitle?.trim() ||
      translator.translateText("Chart") ||
      "Chart";

    return (
      <div className="flex flex-col items-center justify-center w-full h-full gap-1.5">
        <div className="w-10 h-10 rounded-full bg-indigo-50 flex items-center justify-center">
          <div className="h-5 w-5 text-indigo-300">
            <Icon icon={IconProp.ChartBar} className="h-5 w-5" />
          </div>
        </div>
        <DashboardWidgetLine
          as="p"
          text={setupTitle}
          className="text-xs font-medium text-gray-500 max-w-full truncate px-1"
          title={setupTitle}
        />
        <p
          className={DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME}
          data-testid={DASHBOARD_WIDGET_SETUP_LINE_TEST_ID}
        >
          {translator.translateText(setupMessage)}
        </p>
      </div>
    );
  }

  if (isLoading && metricResults.length === 0) {
    // Skeleton loading for chart - only on initial load
    return (
      <div className="w-full h-full flex flex-col p-1 animate-pulse">
        <div className="h-3 w-28 bg-gray-100 rounded mb-3"></div>
        <div className="flex-1 flex items-end gap-1 px-2 pb-2">
          {Array.from({ length: 12 }).map((_: unknown, i: number) => {
            return (
              <div
                key={i}
                className="flex-1 bg-gray-100 rounded-t"
                style={{
                  height: `${20 + Math.random() * 60}%`,
                  opacity: 0.4 + Math.random() * 0.4,
                }}
              ></div>
            );
          })}
        </div>
      </div>
    );
  }

  if (error) {
    return <DashboardWidgetError icon={IconProp.ChartBar} error={error} />;
  }

  return (
    <div
      className="w-full h-full overflow-hidden flex flex-col"
      style={{
        opacity: isLoading ? 0.5 : 1,
        transition: "opacity 0.2s ease-in-out",
      }}
    >
      {(props.component.arguments.chartTitle ||
        props.component.arguments.chartDescription ||
        showOpenInExplorer) && (
        <div className="px-1 pt-0 pb-1 mb-0.5 border-b border-gray-100 flex-shrink-0 flex items-center justify-between gap-2">
          <div className="min-w-0 flex-1">
            {props.component.arguments.chartTitle && (
              <h3
                className="truncate text-sm font-semibold text-gray-800 tracking-tight"
                title={props.component.arguments.chartTitle}
              >
                {props.component.arguments.chartTitle}
              </h3>
            )}
            {props.component.arguments.chartDescription && (
              <p
                className="mt-0.5 truncate text-xs text-gray-500"
                title={props.component.arguments.chartDescription}
              >
                {props.component.arguments.chartDescription}
              </p>
            )}
          </div>
          {/*
           * Icon-only controls: text-gray-500 idle (>= 3:1 contrast on the
           * white widget surface per WCAG 1.4.11 — gray-300/400 fail),
           * aria-label for the accessible name, and the focus-visible
           * ring shared by the branch's other icon-only buttons.
           */}
          {showOpenInExplorer && (
            <div className="flex flex-shrink-0 items-center gap-0.5">
              {/*
               * Investigate lives in the header, not in the zoom pill: a
               * drag-selection now retimes the whole dashboard, so the
               * pill only ever renders for the standalone fallback and an
               * Investigate button inside it would be unreachable on a
               * real board. It always investigates the window the widget
               * is actually charting.
               */}
              <button
                type="button"
                className="inline-flex items-center justify-center rounded-full w-5 h-5 flex-shrink-0 text-gray-500 hover:text-gray-700 hover:bg-gray-100 transition-all duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                title={translator.translateText(
                  "Investigate this window — logs, traces, exceptions",
                )}
                aria-label={translator.translateText(
                  "Investigate this time window in a side panel",
                )}
                onClick={(event: React.MouseEvent<HTMLButtonElement>): void => {
                  event.stopPropagation();
                  setInvestigationWindow(effectiveStartAndEndDate);
                }}
              >
                <Icon
                  icon={IconProp.MagnifyingGlassPlus}
                  className="h-3.5 w-3.5"
                />
              </button>
              <button
                type="button"
                className="inline-flex items-center justify-center rounded-full w-5 h-5 flex-shrink-0 text-gray-500 hover:text-gray-700 hover:bg-gray-100 transition-all duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                title={translator.translateText("Open in Metric Explorer")}
                aria-label={translator.translateText("Open in Metric Explorer")}
                onClick={handleOpenInExplorer}
              >
                <Icon icon={IconProp.ExternalLink} className="h-3.5 w-3.5" />
              </button>
            </div>
          )}
        </div>
      )}
      {/*
       * While a query is drawn from its fallback, why - and where the fix
       * is - in one short line under the title. The fallback's own legend
       * names what the chart shows.
       */}
      {fallbackHints.length > 0 ? (
        <div
          className="px-2 pb-1 flex-shrink-0 space-y-0.5"
          data-testid="chart-fallback-hints"
        >
          {fallbackHints.map(
            (hint: MetricQueryFallbackHint, index: number): ReactElement => {
              const linkUrl: string | undefined =
                MetricQueryFallbackUtil.getSafeLinkUrl(hint.linkUrl);

              return (
                <div
                  key={index}
                  className="flex items-start gap-1 text-xs text-gray-500"
                  data-testid="chart-fallback-hint"
                >
                  <Icon
                    icon={IconProp.Info}
                    className="mt-0.5 h-3 w-3 flex-shrink-0 text-gray-400"
                  />
                  <span className="min-w-0">
                    {translator.translateText(hint.text)}
                    {hint.linkText && linkUrl ? (
                      <>
                        {" "}
                        <a
                          href={linkUrl}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="font-medium text-indigo-600 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                          onClick={(
                            event: React.MouseEvent<HTMLAnchorElement>,
                          ): void => {
                            // Don't let the click also select the widget.
                            event.stopPropagation();
                          }}
                        >
                          {translator.translateText(hint.linkText)}
                        </a>
                      </>
                    ) : null}
                  </span>
                </div>
              );
            },
          )}
        </div>
      ) : null}
      {/*
       * A query of a metric its cloud deprecates, which the connection
       * reads only for what still reads it, says so and what replaces it
       * (#9980): every hour such a chart is moved where it can be.
       */}
      <RetiredCloudMetricNotice
        queryConfigs={queryConfigs}
        className="px-2 pb-1 flex-shrink-0"
      />
      {zoomWindow ? (
        <div className="mx-2 mb-1 flex flex-shrink-0 flex-wrap items-center gap-x-2 gap-y-1 rounded-md bg-indigo-50 px-2 py-1">
          <Icon
            icon={IconProp.MagnifyingGlassPlus}
            className="h-3 w-3 flex-shrink-0 text-indigo-500"
          />
          <span className="min-w-0 truncate text-xs text-indigo-700">
            {translator.translateTemplate("Zoomed: {{window}}", {
              window:
                OneUptimeDate.getInBetweenDatesAsFormattedString(zoomWindow),
            })}
          </span>
          <button
            type="button"
            className="text-xs font-medium text-indigo-600 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
            onClick={(event: React.MouseEvent<HTMLButtonElement>): void => {
              event.stopPropagation();
              setZoomWindow(null);
            }}
          >
            {translator.translateText("Reset")}
          </button>
          {showOpenInExplorer ? (
            <>
              <button
                type="button"
                className="text-xs font-semibold text-indigo-700 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                title={translator.translateText(
                  "Investigate this window — logs, traces, exceptions",
                )}
                onClick={(event: React.MouseEvent<HTMLButtonElement>): void => {
                  event.stopPropagation();
                  setInvestigationWindow(zoomWindow);
                }}
              >
                {translator.translateText("Investigate")}
              </button>
              <button
                type="button"
                className="text-xs font-medium text-indigo-600 underline-offset-2 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
                title={translator.translateText(
                  "Open this window in Metric Explorer",
                )}
                onClick={handleOpenInExplorer}
              >
                {translator.translateText("Open in Explorer")}
              </button>
            </>
          ) : null}
        </div>
      ) : null}
      {investigationWindow ? (
        <InvestigationDrawer
          title={props.component.arguments.chartTitle || "Chart widget"}
          window={investigationWindow}
          metricViewData={chartMetricViewData}
          onClose={() => {
            setInvestigationWindow(null);
          }}
        />
      ) : null}
      <div className="flex flex-col flex-1 min-h-0 overflow-hidden">
        <MetricCharts
          metricResults={metricResults}
          metricTypes={props.metricTypes}
          metricViewData={chartMetricViewData}
          hideCard={true}
          isCompact={true}
          topNOverrideScope={topNOverrideScope}
          enableSeriesActions={enableSeriesActions}
          enableExemplarActions={!isPreview}
          chartSyncId={props.chartSyncId}
          timeReferenceLines={
            eventReferenceLines.length > 0 ? eventReferenceLines : undefined
          }
          onTimeRangeSelect={
            enableChartZoom ? handleChartTimeRangeSelect : undefined
          }
          onTimeRangeReset={
            canResetChartZoom ? handleChartTimeRangeReset : undefined
          }
        />
      </div>
    </div>
  );
};

/*
 * Custom comparator: skip re-render unless something the chart actually
 * cares about has changed. The parent passes new metrics/array references
 * on every render — without this, every chart re-renders on every parent
 * tick (auto-refresh, drag state, canvas resize) and the children
 * recompute series/legends each time.
 */
function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    Boolean(prev.isPlayback) !== Boolean(next.isPlayback) ||
    prev.isSelected !== next.isSelected ||
    Boolean(prev.isDashboardTimeRangeZoomed) !==
      Boolean(next.isDashboardTimeRangeZoomed) ||
    /*
     * Only whether the shell offers the gesture, not the identity of the
     * handler: the dashboard hands down identity-stable callbacks (see
     * useDashboardTimeRangeZoom), and comparing references here would
     * re-render every chart on every parent tick if one ever came through
     * as an inline lambda — the exact cost this comparator exists to
     * avoid.
     */
    Boolean(prev.onDashboardTimeRangeSelect) !==
      Boolean(next.onDashboardTimeRangeSelect) ||
    Boolean(prev.onDashboardTimeRangeReset) !==
      Boolean(next.onDashboardTimeRangeReset) ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(
      prev.dashboardStartAndEndDate,
      next.dashboardStartAndEndDate,
    )
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(prev.component.arguments, next.component.arguments)
  ) {
    return false;
  }

  if (!JSONFunctions.deepEqual(prev.variables, next.variables)) {
    return false;
  }

  /*
   * metricTypes drives unit display — compare by length + names rather
   * than identity, since the parent rebuilds the array on each render.
   */
  const prevTypes: Array<{ name?: string }> = prev.metricTypes as Array<{
    name?: string;
  }>;
  const nextTypes: Array<{ name?: string }> = next.metricTypes as Array<{
    name?: string;
  }>;
  if (prevTypes.length !== nextTypes.length) {
    return false;
  }
  for (let i: number = 0; i < prevTypes.length; i++) {
    if (prevTypes[i]?.name !== nextTypes[i]?.name) {
      return false;
    }
  }

  return true;
}

export default React.memo(DashboardChartComponentElement, arePropsEqual);
