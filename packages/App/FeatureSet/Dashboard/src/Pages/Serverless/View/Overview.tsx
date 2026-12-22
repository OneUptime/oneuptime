import PageComponentProps from "../../PageComponentProps";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ResourceConnectionGuideCard from "../../../Components/ResourceConnection/ResourceConnectionGuideCard";
import { getServerlessFunctionConnectionGuide } from "../../../Components/ResourceConnection/ResourceConnectionGuides";
import {
  ServerlessFunctionStatusDescription,
  describeServerlessFunctionStatus,
} from "Common/Types/Serverless/ServerlessFunctionStatus";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import ServerlessFunctionInstance from "Common/Models/DatabaseModels/ServerlessFunctionInstance";
import React, {
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useRef,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import OneUptimeDate from "Common/Types/Date";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import ResourceOverview, {
  RESOURCE_OVERVIEW_DETAILS_DESCRIPTION,
  ResourceOverviewChip,
  ResourceOverviewDetailRow,
  ResourceOverviewTile,
} from "../../../Components/TelemetryResource/ResourceOverview";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import ChartCard from "../../../Components/TelemetryResource/ChartCard";
import { getFailedSpansRoute } from "../../../Components/TelemetryResource/FailedSpansRoute";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../../../Components/TelemetryResource/useAutoRefresh";
import {
  fetchSpanMetrics,
  formatCompact,
  formatDurationMsInLanguage,
  formatPercent,
  SpanMetrics,
} from "../../../Components/TelemetryResource/telemetryMetrics";
import { SERVERLESS_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/ServerlessMetricDescriptions";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * What Security Events found about the record downloads when its card
 * draws (#12636), as a monitor's does (#12616): the card's API reads the
 * setup model, which brings the detection rule library with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

const DEFAULT_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_HOUR,
};

const ServerlessFunctionOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [serverlessFunction, setServerlessFunction] =
    useState<ServerlessFunction | null>(null);
  const [instanceCount, setInstanceCount] = useState<number | null>(null);
  const [metrics, setMetrics] = useState<SpanMetrics | null>(null);
  const [metricsLoading, setMetricsLoading] = useState<boolean>(true);
  const [chartWindow, setChartWindow] = useState<{
    start: Date;
    end: Date;
  } | null>(null);
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_RANGE);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);
  const [error, setError] = useState<string>("");
  // Bumped by a refresh; the span metrics reload when it changes.
  const [metricsRefreshCount, setMetricsRefreshCount] = useState<number>(0);
  // Set while the span metrics for the current window are still loading.
  const metricsInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const fetchModel: (showLoader: boolean) => Promise<void> = async (
    showLoader: boolean,
  ): Promise<void> => {
    if (showLoader) {
      setIsLoading(true);
      setError("");
    } else {
      setIsRefreshing(true);
    }
    try {
      const item: ServerlessFunction | null = await ModelAPI.getItem({
        modelType: ServerlessFunction,
        id: modelId,
        select: {
          name: true,
          description: true,
          functionIdentifier: true,
          otelCollectorStatus: true,
          lastSeenAt: true,
          cloudPlatform: true,
          cloudProvider: true,
          cloudRegion: true,
          cloudAccountId: true,
          functionVersion: true,
          runtimeName: true,
          runtimeVersion: true,
          agentVersion: true,
          labels: { name: true, color: true },
        },
      });

      if (!item?.functionIdentifier) {
        if (showLoader) {
          setError("Serverless function not found.");
        }
        setIsLoading(false);
        setIsRefreshing(false);
        return;
      }

      setServerlessFunction(item);
      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
      setIsLoading(false);
      setIsRefreshing(false);

      ModelAPI.count({
        modelType: ServerlessFunctionInstance,
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        query: { serverlessFunctionId: modelId } as any,
      })
        .then(setInstanceCount)
        .catch(() => {
          return setInstanceCount(0);
        });
    } catch (err) {
      /*
       * Keep stale data visible on a background refresh; only the initial
       * load surfaces a page-level error.
       */
      if (showLoader) {
        setError(API.getFriendlyMessage(err));
      }
      setIsLoading(false);
      setIsRefreshing(false);
    }
  };

  useEffect(() => {
    fetchModel(true).catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  /*
   * The metrics follow the function's identity, not the model object:
   * fetchModel stores a new object on every refresh, and an effect keyed on
   * it re-ran on every tick, cancelling a load still running for the same
   * window. A refresh reloads them through metricsRefreshCount instead.
   */
  const functionIdentifier: string =
    (serverlessFunction?.functionIdentifier as string | undefined) || "";

  useEffect(() => {
    const fn: ServerlessFunction | null = serverlessFunction;
    if (!fn?.functionIdentifier) {
      return;
    }
    setMetricsLoading(true);
    const range: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    const start: Date = range.startValue;
    const end: Date = range.endValue;
    setChartWindow({ start, end });

    /*
     * Staleness guard: a chart zoom, its reset, the picker and Refresh can
     * each start a fetch while another is in flight. A slow response for
     * the window the reader just left must not land on the charts after the
     * newer one (a double-click right after a drag is exactly that race).
     */
    let ignore: boolean = false;
    metricsInFlightRef.current = true;
    fetchSpanMetrics({
      attributes: { "resource.faas.name": fn.functionIdentifier as string },
      start,
      end,
    })
      .then((m: SpanMetrics) => {
        if (ignore) {
          return;
        }
        metricsInFlightRef.current = false;
        setMetrics(m);
        setMetricsLoading(false);
      })
      .catch(() => {
        if (ignore) {
          return;
        }
        metricsInFlightRef.current = false;
        setMetricsLoading(false);
      });

    return () => {
      ignore = true;
    };
  }, [functionIdentifier, timeRange, metricsRefreshCount]);

  /*
   * A refresh reloads the model and the span metrics. The auto-refresh tick
   * lets a metrics load that is still running land instead of replacing it
   * with one for the same window: when the span aggregates outlast the
   * interval, the tiles and charts would otherwise never load.
   */
  const refresh: (options: { isAutoRefresh: boolean }) => void = (options: {
    isAutoRefresh: boolean;
  }): void => {
    fetchModel(false).catch(() => {});

    if (options.isAutoRefresh && metricsInFlightRef.current) {
      return;
    }

    setMetricsRefreshCount((count: number): number => {
      return count + 1;
    });
  };

  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: "serverless-overview-auto-refresh-interval",
    onRefresh: (): void => {
      refresh({ isAutoRefresh: true });
    },
  });

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!serverlessFunction) {
    return <ErrorMessage message="Serverless function not found." />;
  }

  const fn: ServerlessFunction = serverlessFunction;
  // The hero's pill, read as the connection card under it reads the record.
  const status: ServerlessFunctionStatusDescription =
    describeServerlessFunctionStatus({
      otelCollectorStatus: fn.otelCollectorStatus,
      lastSeenAt: fn.lastSeenAt,
    });
  const m: SpanMetrics | null = metrics;
  const runtime: string = [fn.runtimeName, fn.runtimeVersion]
    .filter((s: string | undefined): boolean => {
      return Boolean(s);
    })
    .join(" ");

  const chips: Array<ResourceOverviewChip> = [];
  if (fn.cloudPlatform) {
    chips.push({ icon: IconProp.Cloud, label: String(fn.cloudPlatform) });
  }
  if (fn.cloudRegion) {
    chips.push({ icon: IconProp.Globe, label: String(fn.cloudRegion) });
  }
  if (runtime) {
    chips.push({ icon: IconProp.Code, label: runtime });
  }

  const populate: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, { modelId });
  };

  const tiles: Array<ResourceOverviewTile> = [
    {
      title: "Invocations",
      value: m ? formatCompact(m.total, translator) : undefined,
      icon: IconProp.Bolt,
      iconColor: "blue",
      loading: metricsLoading,
      sublabel: "selected range",
      description: SERVERLESS_METRIC_DESCRIPTIONS.invocations,
    },
    {
      title: "Error rate",
      value: m ? formatPercent(m.errorRatePercent, translator) : undefined,
      icon: IconProp.Alert,
      iconColor: "rose",
      loading: metricsLoading,
      sublabel: m
        ? translator.translateTemplate("{{errors}} errored", {
            errors: formatCompact(m.errors, translator),
          })
        : undefined,
      percent: m ? m.errorRatePercent : null,
      thresholds: { warn: 1, danger: 5 },
      // The invocations it counts that failed: every span of the function.
      to: getFailedSpansRoute({
        tracesRoute: populate(PageMap.SERVERLESS_FUNCTION_VIEW_TRACES),
        timeRange: timeRange,
        spanType: TraceSpanType.All,
      }),
      description: SERVERLESS_METRIC_DESCRIPTIONS.errorRate,
    },
    {
      title: "p95 duration",
      value: m
        ? formatDurationMsInLanguage(m.p95DurationMs, translator)
        : undefined,
      icon: IconProp.Clock,
      iconColor: "violet",
      loading: metricsLoading,
      sublabel: "selected range",
      description: SERVERLESS_METRIC_DESCRIPTIONS.p95Duration,
    },
    {
      title: "Instances",
      value:
        instanceCount === null
          ? undefined
          : formatCompact(instanceCount, translator),
      icon: IconProp.Cube,
      iconColor: "amber",
      loading: instanceCount === null,
      sublabel: "active",
      to: populate(PageMap.SERVERLESS_FUNCTION_VIEW_INSTANCES),
      description: SERVERLESS_METRIC_DESCRIPTIONS.instances,
    },
  ];

  const charts: ReactElement = (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
      <ChartCard
        title="Invocations"
        icon={IconProp.Bolt}
        iconColor="blue"
        series={
          [
            { seriesName: "Invocations", data: m?.countSeries ?? [] },
            { seriesName: "Errors", data: m?.errorSeries ?? [] },
          ] as Array<SeriesPoint>
        }
        windowStart={chartWindow?.start ?? null}
        windowEnd={chartWindow?.end ?? null}
        syncId={`serverless-${modelId.toString()}`}
        showLegend={true}
        loading={metricsLoading && !m}
        description={SERVERLESS_METRIC_DESCRIPTIONS.invocationsChart}
      />
      <ChartCard
        title="p95 duration"
        icon={IconProp.Clock}
        iconColor="violet"
        series={
          [
            { seriesName: "p95", data: m?.p95Series ?? [] },
          ] as Array<SeriesPoint>
        }
        windowStart={chartWindow?.start ?? null}
        windowEnd={chartWindow?.end ?? null}
        syncId={`serverless-${modelId.toString()}`}
        yLegend="ms"
        yFormatter={(n: number): string => {
          return formatDurationMsInLanguage(n, translator);
        }}
        loading={metricsLoading && !m}
        description={SERVERLESS_METRIC_DESCRIPTIONS.p95DurationChart}
      />
    </div>
  );

  const detailRows: Array<ResourceOverviewDetailRow> = [
    { label: "Function Name (faas.name)", value: fn.functionIdentifier },
    { label: "Cloud Platform", value: fn.cloudPlatform },
    { label: "Cloud Provider", value: fn.cloudProvider },
    { label: "Cloud Region", value: fn.cloudRegion },
    { label: "Cloud Account ID", value: fn.cloudAccountId },
    { label: "Function Version (faas.version)", value: fn.functionVersion },
    { label: "Runtime", value: runtime },
    {
      label: "Agent Version",
      value: fn.agentVersion,
      element: (
        <AgentVersion
          kind={AgentKind.ServerlessSdk}
          version={fn.agentVersion}
        />
      ),
    },
  ];

  /*
   * Issue #4105: a drag on either chart sets the page's range to the window
   * dragged out (the charts and the Invocations / Error rate / p95 tiles
   * refetch for it); a double-click on either chart, or Reset zoom beside
   * the picker in the hero, puts the range from before the zoom back.
   */
  return (
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      <ResourceOverview
        icon={IconProp.Bolt}
        title={(fn.name as string) || "Serverless Function"}
        identifier={(fn.functionIdentifier as string) || ""}
        identifierLabel="faas.name"
        status={fn.otelCollectorStatus}
        /*
         * Receiving data, No recent invocations or Waiting for data -
         * never "Disconnected": a function nothing has invoked for a while
         * is idle, not broken (ServerlessFunctionStatus, issue #6269).
         */
        statusLabel={status.label}
        statusTone={status.tone}
        statusDescription={status.description}
        lastSeenAt={fn.lastSeenAt}
        connectionGuide={
          <ResourceConnectionGuideCard
            status={fn.otelCollectorStatus as string | undefined}
            lastSeenAt={fn.lastSeenAt}
            guide={getServerlessFunctionConnectionGuide(
              (fn.functionIdentifier as string | undefined) ||
                (fn.name as string | undefined) ||
                "",
              fn.cloudPlatform as string | undefined,
            )}
            documentationRoute={RouteUtil.populateRouteParams(
              RouteMap[PageMap.SERVERLESS_FUNCTION_VIEW_DOCUMENTATION] as Route,
              { modelId: modelId },
            )}
          />
        }
        description={fn.description as string}
        chips={chips}
        tiles={tiles}
        charts={charts}
        controls={
          <AutoRefreshControl
            autoRefreshInterval={autoRefreshInterval}
            onAutoRefreshIntervalChange={setAutoRefreshInterval}
            onManualRefresh={(): void => {
              refresh({ isAutoRefresh: false });
            }}
            isRefreshing={isRefreshing}
            lastRefreshedAt={lastRefreshedAt}
            timeRangePicker={
              <TelemetryTimeRangePicker
                value={timeRange}
                onChange={(value: RangeStartAndEndDateTime): void => {
                  setTimeRange(value);
                }}
              />
            }
          />
        }
        detailRows={detailRows}
        detailsDescription={RESOURCE_OVERVIEW_DETAILS_DESCRIPTION}
        recordId={modelId.toString()}
        recordModelType={ServerlessFunction}
        settingsRoute={populate(PageMap.SERVERLESS_FUNCTION_VIEW_SETTINGS)}
        labels={fn.labels}
      />

      {/*
       * What Security Events read from its logs this week, for whoever
       * may read it (Components/SecurityConnections).
       */}
      <div className="mt-6">
        <Suspense fallback={<></>}>
          <ResourceSecurityCard
            kind={SecurityConnectionKind.ServerlessFunction}
            modelId={modelId}
            refreshToken={
              lastRefreshedAt ? lastRefreshedAt.getTime() : undefined
            }
          />
        </Suspense>
      </div>
    </TimeRangeZoomScope>
  );
};

export default ServerlessFunctionOverview;
