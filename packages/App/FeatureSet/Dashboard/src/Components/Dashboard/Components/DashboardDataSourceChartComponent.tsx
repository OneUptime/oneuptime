import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import DashboardDataSourceChartComponentType from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceChartComponent";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import MetricCharts from "../../Metrics/MetricCharts";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricQueryConfigData, {
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import API from "Common/UI/Utils/API/API";
import { ChartNoDataReasonContext } from "Common/UI/Components/Charts/ChartGroup/NoDataMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardMetricChartHeading from "./DashboardMetricChartHeading";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import DataSourceQueryConfig from "Common/Types/DataSource/DataSourceQueryConfig";
import DataSourceQueryUtil from "../../../Utils/DataSourceQuery";
import { fillDataSourceVariables } from "../../../Utils/DataSourceVariables";
import DataSourceQueryText from "Common/Utils/DataSource/DataSourceQueryText";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import { isPublicDashboard } from "../Utils/PublicDashboardContext";
import { getRunnableDataSourceQueries } from "../Utils/DataSourceWidget";
import useWhyWidgetIsEmpty, {
  EmptyWidgetQuery,
  getEmptyWidgetQuery,
} from "../Utils/UseWhyWidgetIsEmpty";
import DataSourceWidgetPlaceholder from "./DataSourceWidgetPlaceholder";
import JSONFunctions from "Common/Types/JSONFunctions";
import DashboardWidgetTimeRangeZoom, {
  DashboardWidgetTimeRangeZoomHandlers,
} from "../Utils/DashboardWidgetTimeRangeZoom";
import useFollowedMonitorStatus, {
  FollowedMonitor,
} from "../Utils/UseFollowedMonitorStatus";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { useDashboardWidgetPlace } from "./DashboardWidgetPreview";
import {
  DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME,
  DASHBOARD_WIDGET_SETUP_LINE_TEST_ID,
  DASHBOARD_WIDGET_SETUP_NAME_CLASS_NAME,
  DashboardWidgetSetupNeed,
  getDashboardWidgetSetupLine,
} from "./DashboardWidgetSetupCopy";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardDataSourceChartComponentType;
}

interface FetchedQuery {
  result: AggregatedResult;
  // The query, if it came back empty and that can be explained.
  emptyQuery: EmptyWidgetQuery | null;
}

/*
 * Chart renderer for widgets bound to an EXTERNAL Data Source (PromQL /
 * SQL / LogQL / ES DSL / REST). Fetches through the authenticated
 * /data-source/query endpoint and feeds the results into the same
 * MetricCharts layer OneUptime metrics use, via a synthetic query config:
 *  - series grouping comes from each point's `attributes` object, exposed
 *    through groupByAttributeKeys computed from the result;
 *  - `filterData.metricName` stays unset so MetricCharts never fires
 *    metric-exemplar fetches for external data;
 *  - a legend template ("{{label}}") becomes a getSeries naming hook.
 *
 * On a public dashboard (issue #10226) it is drawn only when it reads this
 * project's metrics: each query is run by the dashboard's public PromQL
 * route, named by this widget and its place, and drawn the same way.
 */
const DashboardDataSourceChartComponent: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [results, setResults] = useState<Array<AggregatedResult>>([]);
  // Those of its queries that come back empty.
  const [emptyQueries, setEmptyQueries] = useState<Array<EmptyWidgetQuery>>([]);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);

  // The queries it runs, signed in or on a public dashboard.
  const queryConfigs: Array<DataSourceQueryConfig> = useMemo(() => {
    return getRunnableDataSourceQueries(props.component.arguments.queries);
  }, [props.component.arguments.queries]);

  /*
   * What the chart says until a query is set up, for where it is drawn: a
   * click opens its settings only on the board being edited (issue #7160).
   */
  const setupMessage: string = getDashboardWidgetSetupLine(
    DashboardWidgetSetupNeed.Query,
    useDashboardWidgetPlace(props.isEditMode),
  );

  const startAndEndDate: ReturnType<
    typeof RangeStartAndEndDateTimeUtil.getStartAndEndDate
  > = useMemo(() => {
    return RangeStartAndEndDateTimeUtil.getStartAndEndDate(
      props.dashboardStartAndEndDate,
    );
    /*
     * refreshTick re-resolves the relative range each auto-refresh, same
     * as the metric chart widget.
     */
  }, [props.dashboardStartAndEndDate, props.refreshTick]);

  const fetchStateRef: React.MutableRefObject<{
    componentId: string;
    queryConfigs: Array<DataSourceQueryConfig>;
    variables: Array<DashboardVariable> | undefined;
    startDate: Date | undefined;
    endDate: Date | undefined;
  }> = useRef({
    componentId: props.componentId.toString(),
    queryConfigs: queryConfigs,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
  });
  fetchStateRef.current = {
    componentId: props.componentId.toString(),
    queryConfigs: queryConfigs,
    variables: props.variables,
    startDate: startAndEndDate?.startValue,
    endDate: startAndEndDate?.endValue,
  };

  // Monotonic id of the newest fetch — see the staleness guard below.
  const fetchSequenceRef: React.MutableRefObject<number> = useRef(0);

  const fetchResults: () => Promise<void> = useCallback(async () => {
    const state: typeof fetchStateRef.current = fetchStateRef.current;
    /*
     * Staleness guard: refresh ticks and config edits can overlap slow
     * requests, and Promise.all completions are not ordered — only the
     * NEWEST fetch may write state, or an old response would overwrite a
     * newer result (and clear a newer error).
     */
    const fetchId: number = ++fetchSequenceRef.current;
    setIsLoading(true);

    if (!state.startDate || !state.endDate) {
      setError("Please select a valid start and end date.");
      setIsLoading(false);
      return;
    }

    /*
     * Nothing to run yet. Not an error — the widget is seeded with a blank
     * query card, so this is simply the state every new chart starts in.
     * The setup prompt below says so; an error tile would read as a failure
     * the user caused.
     */
    if (state.queryConfigs.length === 0) {
      setError("");
      setIsLoading(false);
      return;
    }

    try {
      const fetched: Array<FetchedQuery> = await Promise.all(
        state.queryConfigs.map(
          async (
            config: DataSourceQueryConfig,
            index: number,
          ): Promise<FetchedQuery> => {
            // A public dashboard's stored query, by this widget and its place.
            if (isPublicDashboard()) {
              return {
                result: await DataSourceQueryUtil.fetchPublicTimeSeries({
                  target: {
                    componentId: state.componentId,
                    queryIndex: index,
                    variables: state.variables,
                  },
                  startDate: state.startDate!,
                  endDate: state.endDate!,
                }),
                emptyQuery: null,
              };
            }

            const filledQuery: string | Promise<string> =
              fillDataSourceVariables({
                queryConfig: config,
                variables: state.variables,
              });
            // Sent at once unless the source's type must be read first.
            const query: string =
              typeof filledQuery === "string" ? filledQuery : await filledQuery;
            const result: AggregatedResult =
              await DataSourceQueryUtil.fetchTimeSeries({
                queryConfig: { ...config, query },
                startDate: state.startDate!,
                endDate: state.endDate!,
              });

            return {
              result,
              emptyQuery: getEmptyWidgetQuery({
                queryConfig: config,
                filledQuery: query,
                isEmpty: result.data.length === 0,
                startDate: state.startDate!,
                endDate: state.endDate!,
              }),
            };
          },
        ),
      );
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setResults(
        fetched.map((query: FetchedQuery): AggregatedResult => {
          return query.result;
        }),
      );
      setEmptyQueries(
        fetched.flatMap((query: FetchedQuery): Array<EmptyWidgetQuery> => {
          return query.emptyQuery ? [query.emptyQuery] : [];
        }),
      );
      setError("");
    } catch (err: unknown) {
      if (fetchId !== fetchSequenceRef.current) {
        return;
      }
      setError(API.getFriendlyErrorMessage(err as Error));
    }

    setIsLoading(false);
  }, []);

  useEffect(() => {
    fetchResults();
  }, [
    startAndEndDate,
    queryConfigs,
    props.variables,
    props.refreshTick,
    fetchResults,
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
   * Synthetic MetricViewData: one query config per external query, with
   * groupByAttributeKeys computed from the data so MetricCharts splits
   * series on point.attributes, and a getSeries hook when a legend
   * template is set.
   */
  const chartMetricViewData: MetricViewData = useMemo(() => {
    const syntheticConfigs: Array<MetricQueryConfigData> = queryConfigs.map(
      (config: DataSourceQueryConfig, index: number) => {
        const result: AggregatedResult | undefined = results[index];
        const attributeKeys: Array<string> = result
          ? DataSourceQueryUtil.getAttributeKeys(result)
          : [];

        const legendTemplate: string | undefined = config.legend;

        const syntheticConfig: MetricQueryConfigData = {
          id: config.id || `data-source-query-${index}`,
          metricAliasData: {
            metricVariable: undefined,
            title: undefined,
            description: undefined,
            legend:
              legendTemplate && !legendTemplate.includes("{{")
                ? legendTemplate
                : legendTemplate
                  ? undefined
                  : translator.translateTemplate("Query {{number}}", {
                      number: index + 1,
                    }),
            // The unit the widget names reads the value axis and the tooltip.
            legendUnit: props.component.arguments.unit?.trim() || undefined,
          },
          metricQueryData: {
            filterData: {},
            groupByAttributeKeys:
              attributeKeys.length > 0 ? attributeKeys : undefined,
          },
          chartType: getMetricChartType(),
          /*
           * Every query is drawn on the one chart, as the widget's type says
           * (DashboardDataSourceChartComponent) and as Grafana and every
           * outside source draw a panel's queries: drawn apart, a panel of
           * six queries was six charts stacked in the widget (issue #7697).
           */
          overlayWithPreviousQuery: index > 0,
        };

        if (legendTemplate && legendTemplate.includes("{{")) {
          syntheticConfig.getSeries = (dataPoint: AggregatedModel) => {
            const attributes: Record<string, string> | undefined = (
              dataPoint as Record<string, unknown>
            )["attributes"] as Record<string, string> | undefined;
            return {
              title: DataSourceQueryText.applyLegendTemplate(
                legendTemplate,
                attributes,
              ),
            };
          };
        }

        return syntheticConfig;
      },
    );

    return {
      queryConfigs: syntheticConfigs,
      startAndEndDate: startAndEndDate,
      formulaConfigs: [],
    };
  }, [
    queryConfigs,
    results,
    startAndEndDate,
    getMetricChartType,
    props.component.arguments.unit,
    translator.language,
  ]);

  /*
   * Drag-to-zoom retimes the whole board, exactly as the metric chart
   * widget does: the window goes up to the dashboard shell and comes back
   * down as dashboardStartAndEndDate, so every panel re-queries it. No
   * gesture in edit mode, and the reset only while there is a zoom to undo.
   */
  const timeRangeZoom: DashboardWidgetTimeRangeZoomHandlers =
    DashboardWidgetTimeRangeZoom.getHandlers(props);

  // The monitor it follows, if any (issue #16498).
  const followedMonitor: FollowedMonitor = useFollowedMonitorStatus({
    monitorId: props.component.arguments.statusMonitorId,
    componentId: props.componentId,
    refreshTick: props.refreshTick,
  });

  const noDataReason: string = useWhyWidgetIsEmpty({
    emptyQueries: emptyQueries,
    isSomethingDrawn: results.some((result: AggregatedResult): boolean => {
      return result.data.length > 0;
    }),
    onEmptyQueriesChange: props.onWidgetEmptyQueriesChange,
  });

  // A public dashboard is served no query of it to run: nothing to draw.
  if (isPublicDashboard() && queryConfigs.length === 0) {
    return <DataSourceWidgetPlaceholder icon={IconProp.ChartBar} />;
  }

  /*
   * Before any query is filled in. This outranks the error branch below for
   * the same reason it does on the other three widgets: a chart with no
   * queries left has nothing to be wrong about, and the fetch that would
   * clear a previous error is the one the missing query stops from running.
   */
  if (queryConfigs.length === 0) {
    return (
      <div className="flex flex-col items-center justify-center w-full h-full gap-1.5">
        <div className="w-10 h-10 rounded-full bg-indigo-50 flex items-center justify-center">
          <div className="h-5 w-5 text-indigo-300">
            <Icon icon={IconProp.ChartBar} className="h-5 w-5" />
          </div>
        </div>
        <p className={DASHBOARD_WIDGET_SETUP_NAME_CLASS_NAME}>
          {props.component.arguments.chartTitle?.trim() ||
            translator.translateText("Data Source Chart")}
        </p>
        <p
          className={DASHBOARD_WIDGET_SETUP_LINE_CLASS_NAME}
          data-testid={DASHBOARD_WIDGET_SETUP_LINE_TEST_ID}
        >
          {translator.translateText(setupMessage)}
        </p>
      </div>
    );
  }

  if (isLoading && results.length === 0) {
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
      <DashboardMetricChartHeading
        title={props.component.arguments.chartTitle}
        description={props.component.arguments.chartDescription}
        followedMonitor={followedMonitor}
      />
      <div className="flex flex-col flex-1 min-h-0 overflow-hidden">
        <ChartNoDataReasonContext.Provider value={noDataReason}>
          <MetricCharts
            metricResults={results}
            metricTypes={[]}
            metricViewData={chartMetricViewData}
            hideCard={true}
            isCompact={true}
            widgetHeightInPx={props.dashboardComponentHeightInPx}
            widgetWidthInPx={props.dashboardComponentWidthInPx}
            isTitledByWidget={Boolean(props.component.arguments.chartTitle)}
            areUnitsTyped={true}
            topNOverrideScope={props.componentId.toString()}
            /*
             * These series come from an EXTERNAL data source through a
             * synthetic query config — OneUptime's logs/traces/exceptions
             * and the Metric Explorer know nothing about them, so the
             * per-series investigate menu would only mislead (and it must
             * never render on unauthenticated public dashboards). Nor do
             * they have OneUptime exemplars to open a trace from.
             */
            enableSeriesActions={false}
            enableExemplarActions={false}
            chartSyncId={props.chartSyncId}
            onTimeRangeSelect={timeRangeZoom.onTimeRangeSelect}
            onTimeRangeReset={timeRangeZoom.onTimeRangeReset}
          />
        </ChartNoDataReasonContext.Provider>
      </div>
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    !DashboardWidgetTimeRangeZoom.isSameZoom(prev, next) ||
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

  return JSONFunctions.deepEqual(prev.variables, next.variables);
}

export default React.memo(DashboardDataSourceChartComponent, arePropsEqual);
