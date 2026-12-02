import PageComponentProps from "../../PageComponentProps";
import DatabasePerspectiveBar from "../../../Components/DatabaseCrossLinks/DatabasePerspectiveBar";
import DatabaseServerTablesCard from "../../../Components/DataObservability/DatabaseServerTablesCard";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import IconProp from "Common/Types/Icon/IconProp";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DatabaseServerEndpoint from "Common/Models/DatabaseModels/DatabaseServerEndpoint";
import Service from "Common/Models/DatabaseModels/Service";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Includes from "Common/Types/BaseDatabase/Includes";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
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
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import { getDatabaseServerDiscoverySourceLabel } from "Common/Types/DatabaseServer/DatabaseServerDiscoverySource";
import {
  DatabaseServerMetricDefinition,
  getDatabaseServerMetrics,
} from "Common/Types/DatabaseServer/DatabaseServerMetricCatalog";
import ResourceOverview, {
  ResourceOverviewChip,
  ResourceOverviewDetailRow,
  ResourceOverviewTile,
} from "../../../Components/TelemetryResource/ResourceOverview";
import ChartCard from "../../../Components/TelemetryResource/ChartCard";
import {
  getCountedSpansRoute,
  getFailedSpansRoute,
} from "../../../Components/TelemetryResource/FailedSpansRoute";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";
import { SpanKind } from "Common/Models/AnalyticsModels/Span";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../../../Components/TelemetryResource/useAutoRefresh";
import DatabaseServerUnscopedBanner from "../../../Components/DatabaseServer/DatabaseServerUnscopedBanner";
import DatabaseCallingServicesCard from "../../../Components/DatabaseServer/DatabaseCallingServicesCard";
import DatabaseEngineMetricsSection from "../../../Components/DatabaseServer/DatabaseEngineMetricsSection";
import DatabaseRuntimeSection from "../../../Components/DatabaseServer/DatabaseRuntimeSection";
import { DatabaseRunsOnLink } from "../../../Components/DatabaseServer/DatabaseRunsOnLink";
import { DATABASE_METRIC_DESCRIPTIONS } from "../../../Components/DatabaseServer/DatabaseMetricDescriptions";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
import ResourceAiAgentStatusSummaryCard from "../../../Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard";
import { getResourceAiAgentDescriptor } from "../../../Components/ResourceAiAgent/ResourceAiAgentDescriptors";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import { getDatabaseAgentEngine } from "../Utils/DocumentationMarkdown";
import {
  DatabaseServerScopeSource,
  getDatabaseServerEndpointScopeKeys,
  getDatabaseServerFormattedEndpoints,
  getDatabaseServerInstanceMemberKeys,
  getDatabaseServerMemberScopeKeys,
  getDatabaseServerScopeKeys,
  isDatabaseServerScoped,
  isDatabaseServerScopedByIdOnly,
} from "../Utils/DatabaseTelemetryScope";
import {
  DatabaseCallingService,
  DatabaseCallingServices,
  DatabaseEngineMetricResult,
  DatabaseQueryMetrics,
  DatabaseTimePoint,
  EMPTY_DATABASE_CALLING_SERVICES,
  EMPTY_DATABASE_QUERY_METRICS,
  fetchDatabaseCallingServices,
  fetchDatabaseEngineMetrics,
  fetchDatabaseMetricSeries,
  fetchDatabaseQueryMetrics,
} from "../Utils/DatabaseServerTelemetryQueries";
import {
  DATABASE_LIVENESS_DESCRIPTION,
  DATABASE_NOT_FOUND_MESSAGE,
  DATABASE_RUNTIME_METRICS,
  DatabaseEngineMetricsStatus,
  DatabaseHeaderIdentifier,
  DatabaseLivenessStatus,
  DatabaseRuntimePlatform,
  formatDatabaseCount,
  formatDatabaseErrorRate,
  formatDatabaseLatencyMs,
  getDatabaseEngineLabel,
  getDatabaseEngineMetricsStatus,
  getDatabaseEngineMetricsStatusLabel,
  getDatabaseHeaderIdentifier,
  getDatabaseLivenessLabel,
  getDatabaseLivenessStatus,
  getDatabaseLivenessTone,
  getDatabaseRunsOnLabel,
  getDatabaseRuntimePlatform,
  getDatabaseWorkloadLabel,
  isDatabaseServerFound,
  isDatabaseServerLive,
} from "../Utils/DatabaseServerPresentation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  DatabaseHealthAssessment,
  assessDatabase,
} from "Common/Types/DatabaseServer/DatabaseHealth";
import {
  DatabaseAlertTemplate,
  getDatabaseAlertTemplates,
} from "Common/Types/Monitor/DatabaseAlertTemplates";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import NeedsAttentionCard from "../../../Components/ResourcePart/NeedsAttentionCard";
import ResourcePartAlertsCard from "../../../Components/ResourcePart/ResourcePartAlertsCard";
import RecommendationFilterUtil, {
  RECOMMENDATION_SELECTION_QUERY_PARAM,
} from "../../../Components/Recommendations/RecommendationFilterUtil";
import {
  getDatabaseHealthPill,
  getDatabaseHealthPillWithReasons,
  getDatabaseOwnAttentionItems,
} from "../Utils/DatabaseHealthPresentation";
import { ResourceAttentionItem } from "../../../Components/ResourcePart/ResourceAttention";

const DEFAULT_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_ONE_HOUR,
};

/*
 * A database's Overview, in three sections:
 *
 *   1. Queries from applications — rate, errors and p95 of the CLIENT spans
 *      that name one of its endpoints, and the services that send them.
 *   2. Runtime — for a database on Kubernetes / Docker / Podman: where it
 *      runs and its pods' / containers' CPU and memory.
 *   3. Engine metrics — the engine's own curated metrics (gauges, and
 *      counters as per-second rates), or a "not connected" card.
 *
 * Every query goes through Utils/DatabaseServerTelemetryQueries, scoped by
 * the database's entity keys. With no keys at all the page issues no
 * telemetry query and shows the "no telemetry scope yet" banner; a database
 * whose only key is its row key (no endpoint, no members) says above the
 * overview that only data sent with its id can show.
 */
const DatabaseServerOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [databaseServer, setDatabaseServer] = useState<DatabaseServer | null>(
    null,
  );
  const [endpoints, setEndpoints] = useState<Array<string>>([]);
  const [queryMetrics, setQueryMetrics] = useState<DatabaseQueryMetrics>(
    EMPTY_DATABASE_QUERY_METRICS,
  );
  const [callingServices, setCallingServices] =
    useState<DatabaseCallingServices>(EMPTY_DATABASE_CALLING_SERVICES);
  const [serviceNames, setServiceNames] = useState<Record<string, string>>({});
  const [engineMetrics, setEngineMetrics] = useState<
    Array<DatabaseEngineMetricResult>
  >([]);
  const [cpuSeries, setCpuSeries] = useState<Array<DatabaseTimePoint>>([]);
  const [memorySeries, setMemorySeries] = useState<Array<DatabaseTimePoint>>(
    [],
  );
  const [telemetryLoading, setTelemetryLoading] = useState<boolean>(true);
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
  // Bumped by a refresh; the telemetry reloads when it changes.
  const [telemetryRefreshCount, setTelemetryRefreshCount] = useState<number>(0);
  // Set while the telemetry for the current window is still loading.
  const telemetryInFlightRef: React.MutableRefObject<boolean> =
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
      const [item, endpointResult]: [
        DatabaseServer | null,
        ListResult<DatabaseServerEndpoint>,
      ] = await Promise.all([
        ModelAPI.getItem<DatabaseServer>({
          modelType: DatabaseServer,
          id: modelId,
          select: {
            name: true,
            description: true,
            projectId: true,
            dbSystem: true,
            dbVersion: true,
            serverAddress: true,
            serverPort: true,
            discoverySource: true,
            otelCollectorStatus: true,
            collectorLastSeenAt: true,
            // What its engine last reported, judged by its alerts' lines.
            engineReadings: true,
            engineReadingsAt: true,
            agentVersion: true,
            lastSeenAt: true,
            memberEntityKeys: true,
            instanceCount: true,
            kubernetesClusterId: true,
            kubernetesCluster: { name: true, clusterIdentifier: true },
            kubernetesNamespace: true,
            workloadKind: true,
            workloadName: true,
            dockerHostId: true,
            dockerHost: { name: true },
            podmanHostId: true,
            podmanHost: { name: true },
            labels: { name: true, color: true },
          },
        }),
        ModelAPI.getList<DatabaseServerEndpoint>({
          modelType: DatabaseServerEndpoint,
          query: { databaseServerId: modelId },
          select: { endpoint: true, isPrimary: true },
          sort: { isPrimary: SortOrder.Descending },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
        }),
      ]);

      // A deleted or unknown id comes back as an empty model, not null.
      if (!item || !isDatabaseServerFound(item)) {
        if (showLoader) {
          setError(DATABASE_NOT_FOUND_MESSAGE);
        }
        setIsLoading(false);
        setIsRefreshing(false);
        return;
      }

      setDatabaseServer(item);
      setEndpoints(
        (endpointResult.data || [])
          .map((row: DatabaseServerEndpoint): string => {
            return (row.endpoint || "").toString();
          })
          .filter((value: string): boolean => {
            return value.trim().length > 0;
          }),
      );
      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
    } catch (err) {
      /*
       * Keep stale data visible on a background refresh; only the initial
       * load surfaces a page-level error.
       */
      if (showLoader) {
        setError(API.getFriendlyMessage(err));
      }
    }
    setIsLoading(false);
    setIsRefreshing(false);
  };

  useEffect(() => {
    fetchModel(true).catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  /*
   * The telemetry follows what the database is scoped by, not the model
   * objects: fetchModel stores a new row and a new endpoint list on every
   * refresh, and an effect keyed on them re-ran on every tick, cancelling a
   * load still running for the same window. The entity keys, the engine's
   * metric catalog and the runtime charts are all worked out from these
   * fields. A refresh reloads it through telemetryRefreshCount instead.
   */
  const telemetryScope: string = databaseServer
    ? JSON.stringify({
        projectId: String(
          databaseServer.projectId || ProjectUtil.getCurrentProjectId() || "",
        ),
        dbSystem: databaseServer.dbSystem || "",
        /*
         * The pods / containers it runs as, not when each was last seen:
         * discovery re-stamps those times, and a time scopes no query.
         */
        memberEntityKeys: Object.keys(
          databaseServer.memberEntityKeys || {},
        ).sort(),
        platform: getDatabaseRuntimePlatform(databaseServer),
        endpoints: endpoints,
      })
    : "";

  useEffect(() => {
    const item: DatabaseServer | null = databaseServer;
    if (!item) {
      return;
    }

    const source: DatabaseServerScopeSource = {
      projectId: item.projectId || ProjectUtil.getCurrentProjectId(),
      // The row key: engine metrics linked by oneuptime.database.server.id.
      id: modelId,
      endpoints: endpoints,
      dbSystem: item.dbSystem,
      memberEntityKeys: item.memberEntityKeys,
    };
    const allKeys: Array<string> = getDatabaseServerScopeKeys(source);
    const endpointKeys: Array<string> =
      getDatabaseServerEndpointScopeKeys(source);
    const memberKeys: Array<string> = getDatabaseServerMemberScopeKeys(source);

    /*
     * No keys: nothing is this database's yet, and an unscoped query would
     * chart the whole project. Leave every section empty.
     */
    if (!isDatabaseServerScoped(allKeys)) {
      telemetryInFlightRef.current = false;
      setQueryMetrics(EMPTY_DATABASE_QUERY_METRICS);
      setCallingServices(EMPTY_DATABASE_CALLING_SERVICES);
      setEngineMetrics([]);
      setCpuSeries([]);
      setMemorySeries([]);
      setTelemetryLoading(false);
      return;
    }

    const range: InBetween<Date> =
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
    const start: Date = range.startValue;
    const end: Date = range.endValue;
    setChartWindow({ start, end });
    setTelemetryLoading(true);

    const projectId: ObjectID | null =
      item.projectId || ProjectUtil.getCurrentProjectId();
    const catalog: Array<DatabaseServerMetricDefinition> =
      getDatabaseServerMetrics(item.dbSystem);
    const platform: DatabaseRuntimePlatform | null =
      getDatabaseRuntimePlatform(item);

    /*
     * A slow wide-range fetch must not overwrite a newer one: a narrower
     * range (a zoom, its reset, the picker) or a Refresh.
     */
    let ignore: boolean = false;
    telemetryInFlightRef.current = true;

    Promise.all([
      fetchDatabaseQueryMetrics({ projectId, keys: endpointKeys, start, end }),
      fetchDatabaseCallingServices({
        projectId,
        keys: endpointKeys,
        start,
        end,
      }),
      fetchDatabaseEngineMetrics({
        projectId,
        keys: allKeys,
        start,
        end,
        metrics: catalog,
      }),
      platform
        ? fetchDatabaseMetricSeries({
            projectId,
            keys: memberKeys,
            start,
            end,
            metricName: DATABASE_RUNTIME_METRICS[platform].cpu.metricName,
            aggregationType: DATABASE_RUNTIME_METRICS[platform].cpu.aggregation,
          })
        : Promise.resolve([]),
      platform
        ? fetchDatabaseMetricSeries({
            projectId,
            keys: memberKeys,
            start,
            end,
            metricName: DATABASE_RUNTIME_METRICS[platform].memory.metricName,
            aggregationType:
              DATABASE_RUNTIME_METRICS[platform].memory.aggregation,
          })
        : Promise.resolve([]),
    ])
      .then(
        async ([queries, services, engine, cpu, memory]: [
          DatabaseQueryMetrics,
          DatabaseCallingServices,
          Array<DatabaseEngineMetricResult>,
          Array<DatabaseTimePoint>,
          Array<DatabaseTimePoint>,
        ]): Promise<void> => {
          if (ignore) {
            return;
          }
          telemetryInFlightRef.current = false;
          setQueryMetrics(queries);
          setCallingServices(services);
          setEngineMetrics(engine);
          setCpuSeries(cpu);
          setMemorySeries(memory);
          setTelemetryLoading(false);

          const ids: Array<string> = services.services.map(
            (service: DatabaseCallingService): string => {
              return service.serviceId;
            },
          );
          if (ids.length === 0) {
            return;
          }
          try {
            const result: ListResult<Service> = await ModelAPI.getList<Service>(
              {
                modelType: Service,
                query: {
                  _id: new Includes(
                    ids.map((id: string): ObjectID => {
                      return new ObjectID(id);
                    }),
                  ),
                },
                select: { _id: true, name: true },
                sort: {},
                skip: 0,
                limit: ids.length,
              },
            );
            if (ignore) {
              return;
            }
            const names: Record<string, string> = {};
            for (const service of result.data || []) {
              const id: string = service._id?.toString() || "";
              if (id && service.name) {
                names[id] = service.name;
              }
            }
            setServiceNames(names);
          } catch {
            // Names are decoration; the rows keep their ids.
          }
        },
      )
      .catch(() => {
        if (ignore) {
          return;
        }
        telemetryInFlightRef.current = false;
        setTelemetryLoading(false);
      });

    return () => {
      ignore = true;
    };
  }, [telemetryScope, timeRange, telemetryRefreshCount]);

  /*
   * A refresh reloads the row, its endpoints and the telemetry. The
   * auto-refresh tick lets a telemetry load that is still running land
   * instead of replacing it with one for the same window: when the queries
   * outlast the interval, the tiles, the charts and every section below
   * them would otherwise never load.
   */
  const refresh: (options: { isAutoRefresh: boolean }) => void = (options: {
    isAutoRefresh: boolean;
  }): void => {
    fetchModel(false).catch(() => {});

    if (options.isAutoRefresh && telemetryInFlightRef.current) {
      return;
    }

    setTelemetryRefreshCount((count: number): number => {
      return count + 1;
    });
  };

  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: "database-overview-auto-refresh-interval",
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

  if (!databaseServer) {
    return <ErrorMessage message={DATABASE_NOT_FOUND_MESSAGE} />;
  }

  const r: DatabaseServer = databaseServer;
  const m: DatabaseQueryMetrics = queryMetrics;
  const source: DatabaseServerScopeSource = {
    projectId: r.projectId || ProjectUtil.getCurrentProjectId(),
    id: modelId,
    endpoints: endpoints,
    dbSystem: r.dbSystem,
    memberEntityKeys: r.memberEntityKeys,
  };
  const isScoped: boolean = isDatabaseServerScoped(
    getDatabaseServerScopeKeys(source),
  );
  // Only its row key: only data sent with its id can show.
  const isIdOnly: boolean = isDatabaseServerScopedByIdOnly(source);
  /*
   * Pods / containers only: a Deployment-backed database also has its
   * Deployment's key among its members, which is no pod.
   */
  const memberCount: number = getDatabaseServerInstanceMemberKeys({
    ...source,
    kubernetesClusterIdentifier: r.kubernetesCluster?.clusterIdentifier,
    kubernetesNamespace: r.kubernetesNamespace,
    workloadKind: r.workloadKind,
    workloadName: r.workloadName,
  }).length;
  const formattedEndpoints: Array<string> =
    getDatabaseServerFormattedEndpoints(source);

  const engineLabel: string = getDatabaseEngineLabel(r.dbSystem);
  const engineStatus: DatabaseEngineMetricsStatus =
    getDatabaseEngineMetricsStatus(r);
  const platform: DatabaseRuntimePlatform | null =
    getDatabaseRuntimePlatform(r);
  const runsOn: string = getDatabaseRunsOnLabel(r);
  const workload: string = getDatabaseWorkloadLabel(r);
  // Its endpoint — or, for a workload with none, the workload, so labelled.
  const headerIdentifier: DatabaseHeaderIdentifier | null =
    getDatabaseHeaderIdentifier(r, formattedEndpoints);
  // Seen by any source lately — deliberately not the engine-metrics words.
  const liveness: DatabaseLivenessStatus = getDatabaseLivenessStatus(
    r.lastSeenAt,
  );
  const hasQueries: boolean = m.total > 0;
  /*
   * Where OneUptime found it and its engine metrics' status, in the
   * reader's language: the product's own words ("Application traces",
   * "Connected"), which the hero's chips and the Details rows used to draw
   * in English on every page.
   */
  const discoverySourceLabel: string = getDatabaseServerDiscoverySourceLabel(
    r.discoverySource,
  );
  const discoveredFrom: string =
    translator.translateText(discoverySourceLabel) || discoverySourceLabel;
  const engineStatusLabel: string =
    getDatabaseEngineMetricsStatusLabel(engineStatus);
  const engineMetricsWords: string =
    translator.translateText(engineStatusLabel) || engineStatusLabel;

  const populate: (page: PageMap) => Route = (page: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[page] as Route, { modelId });
  };

  /*
   * Its health, by the lines of its engine's recommended alerts against
   * what its engine last reported (DatabaseHealth) - the rules the
   * Databases list's Status follows, so the two never disagree.
   */
  const assessment: DatabaseHealthAssessment = assessDatabase(r, {
    now: OneUptimeDate.getCurrentDate(),
  });
  const alertTemplateIds: Array<string> = getDatabaseAlertTemplates(
    r.dbSystem,
  ).map((template: DatabaseAlertTemplate): string => {
    return template.id;
  });

  const chips: Array<ResourceOverviewChip> = [
    {
      icon: IconProp.Database,
      label: r.dbVersion ? `${engineLabel} ${r.dbVersion}` : engineLabel,
    },
    {
      icon: IconProp.Search,
      label: discoveredFrom,
    },
    {
      icon: IconProp.ChartBar,
      label: translator.translateTemplate("Engine metrics: {{status}}", {
        status: translatableTerm(engineStatusLabel),
      }),
    },
  ];
  if (platform) {
    chips.push({ icon: IconProp.Cube, label: runsOn });
  }

  const tiles: Array<ResourceOverviewTile> = [
    {
      title: "Queries",
      value: hasQueries ? formatDatabaseCount(m.total, translator) : undefined,
      icon: IconProp.Workflow,
      iconColor: "sky",
      loading: telemetryLoading,
      sublabel: "from applications, selected range",
      // The queries it counts: your applications' client calls to it.
      to: getCountedSpansRoute({
        tracesRoute: populate(PageMap.DATABASE_SERVER_VIEW_TRACES),
        timeRange: timeRange,
        spanType: TraceSpanType.All,
        kind: SpanKind.Client,
      }),
      description: DATABASE_METRIC_DESCRIPTIONS.queries,
    },
    {
      title: "Error rate",
      value: formatDatabaseErrorRate(m.errorRatePercent, translator),
      icon: IconProp.Alert,
      iconColor: "rose",
      loading: telemetryLoading,
      sublabel: hasQueries
        ? translator.translatePlural(
            {
              one: "{{count}} failed query",
              other: "{{count}} failed queries",
            },
            m.errors,
            { count: formatDatabaseCount(m.errors, translator) },
          )
        : undefined,
      percent: m.errorRatePercent,
      higherIsBetter: false,
      thresholds: { warn: 1, danger: 5 },
      // The queries it counts that failed, while it counted any.
      to: hasQueries
        ? getFailedSpansRoute({
            tracesRoute: populate(PageMap.DATABASE_SERVER_VIEW_TRACES),
            timeRange: timeRange,
            spanType: TraceSpanType.All,
            kind: SpanKind.Client,
          })
        : undefined,
      description: DATABASE_METRIC_DESCRIPTIONS.errorRate,
    },
    {
      title: "p95 query latency",
      value: formatDatabaseLatencyMs(m.p95DurationMs, translator),
      icon: IconProp.Clock,
      iconColor: "emerald",
      loading: telemetryLoading,
      sublabel: "every query in the range, as the applications measure it",
      description: DATABASE_METRIC_DESCRIPTIONS.p95Latency,
    },
    {
      title: "Calling services",
      value: telemetryLoading
        ? undefined
        : formatDatabaseCount(callingServices.total, translator),
      icon: IconProp.SquareStack,
      iconColor: "violet",
      loading: telemetryLoading,
      sublabel: "services that queried it",
      description: DATABASE_METRIC_DESCRIPTIONS.callingServices,
    },
  ];

  const charts: ReactElement = (
    <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
      <ChartCard
        title="Queries from applications"
        description={DATABASE_METRIC_DESCRIPTIONS.queriesChart}
        icon={IconProp.Workflow}
        iconColor="sky"
        series={
          [
            { seriesName: "Queries", data: m.countSeries },
            { seriesName: "Errors", data: m.errorSeries },
          ] as Array<SeriesPoint>
        }
        windowStart={chartWindow?.start ?? null}
        windowEnd={chartWindow?.end ?? null}
        syncId={`database-${modelId.toString()}`}
        showLegend={true}
        loading={telemetryLoading && m.countSeries.length === 0}
      />
      <ChartCard
        title="p95 query latency"
        description={DATABASE_METRIC_DESCRIPTIONS.p95Chart}
        icon={IconProp.Clock}
        iconColor="emerald"
        series={
          [{ seriesName: "p95", data: m.p95Series }] as Array<SeriesPoint>
        }
        windowStart={chartWindow?.start ?? null}
        windowEnd={chartWindow?.end ?? null}
        syncId={`database-${modelId.toString()}`}
        yLegend="ms"
        yFormatter={(value: number): string => {
          return formatDatabaseLatencyMs(value, translator);
        }}
        loading={telemetryLoading && m.p95Series.length === 0}
      />
    </div>
  );

  /*
   * Title Case, as every details card's labels are (a host's, a cluster's,
   * a service's): the database's and the queue's were the two Overviews
   * that read "Discovered from" and "Engine metrics".
   */
  const detailRows: Array<ResourceOverviewDetailRow> = [
    { label: "Engine (db.system.name)", value: r.dbSystem },
    { label: "Version", value: r.dbVersion },
    {
      label: "Discovered From",
      value: discoveredFrom,
      mono: false,
    },
    {
      label: "Endpoints",
      value: formattedEndpoints.join(", ") || undefined,
      mono: true,
    },
    {
      label: "Runs On",
      value: platform ? runsOn : undefined,
      // Linked to the cluster or host it runs on, as in the Runtime card.
      element: (
        <DatabaseRunsOnLink source={r} className="text-sm text-indigo-600" />
      ),
    },
    { label: "Workload", value: workload || undefined, mono: true },
    {
      label: "Engine Metrics",
      value: engineMetricsWords,
      mono: false,
    },
    {
      label: "Agent Version",
      value: r.agentVersion,
      /*
       * A sign beside an outdated Database agent opens how to upgrade it:
       * the install script, or the engine's files again with Docker Compose,
       * or the Deployment from the setup guide in Kubernetes.
       */
      element: (
        <AgentVersion
          kind={AgentKind.DatabaseAgent}
          version={r.agentVersion}
          setupGuideRoute={populate(PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION)}
          upgradeGuideContext={{
            databaseEngine: getDatabaseAgentEngine(r.dbSystem),
            databaseRunsInKubernetes:
              platform === DatabaseRuntimePlatform.Kubernetes,
          }}
        />
      ),
    },
    {
      label: "Engine Metrics Last Received",
      value: r.collectorLastSeenAt
        ? OneUptimeDate.getDateAsLocalFormattedString(r.collectorLastSeenAt)
        : undefined,
      mono: false,
    },
  ];

  /*
   * What on it needs someone: its Needs attention card's rows, and what its
   * health pill opens when it is Degraded or Unhealthy - one list, so the
   * two never disagree.
   */
  const attentionItems: Array<ResourceAttentionItem> =
    getDatabaseOwnAttentionItems({
      assessment: assessment,
      translator: translator,
      metricsRoute: populate(PageMap.DATABASE_SERVER_VIEW_METRICS),
      documentationRoute: populate(PageMap.DATABASE_SERVER_VIEW_DOCUMENTATION),
    });

  return (
    /*
     * One zoom for the whole page (issue #4105): a drag on any chart - the
     * query charts, the runtime charts or an engine metric chart - narrows
     * `timeRange`, and every tile, card and section below is fetched over
     * that one range; a double-click on any chart, or "Reset zoom" beside
     * the picker, puts the range back. The scope wraps the sections that
     * render after ResourceOverview too, so they zoom and reset with it.
     */
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      <DatabasePerspectiveBar
        className="mb-4"
        source={{
          active: "performance",
          databaseServerId: modelId,
          name: r.name || "",
          dbSystem: r.dbSystem,
          serverAddress: r.serverAddress,
          endpoints,
        }}
      />
      {!isScoped || isIdOnly ? (
        <div className="mb-6">
          <DatabaseServerUnscopedBanner
            modelId={modelId}
            variant={isScoped ? "id-only" : "unscoped"}
          />
        </div>
      ) : (
        <></>
      )}

      <ResourceOverview
        icon={IconProp.Database}
        title={(r.name as string) || engineLabel}
        identifier={headerIdentifier?.value || ""}
        identifierLabel={headerIdentifier?.label || "endpoint"}
        status={isDatabaseServerLive(r.lastSeenAt) ? "active" : "inactive"}
        statusLabel={getDatabaseLivenessLabel(liveness)}
        statusTone={getDatabaseLivenessTone(liveness)}
        statusDescription={DATABASE_LIVENESS_DESCRIPTION}
        health={getDatabaseHealthPillWithReasons(
          getDatabaseHealthPill(assessment),
          attentionItems,
        )}
        needsAttention={
          /*
           * What on it needs someone, the most urgent first, before any
           * number: each category of line crossed, or its engine metrics
           * stopping. Nothing to look at draws no card.
           */
          <NeedsAttentionCard
            testId="database-needs-attention"
            items={attentionItems}
            showKind={false}
          />
        }
        lastSeenAt={r.lastSeenAt}
        description={r.description as string}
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
        detailsDescription={translationKey(
          "Its engine and endpoints, where OneUptime found it, and its engine metrics.",
        )}
        recordId={modelId.toString()}
        recordModelType={DatabaseServer}
        labels={r.labels}
        settingsRoute={populate(PageMap.DATABASE_SERVER_VIEW_SETTINGS)}
      />

      <div className="mt-6">
        <ResourceActivityCards
          modelId={modelId}
          resourceQueryKey="databaseServers"
          refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
          incidentsRoute={populate(PageMap.DATABASE_SERVER_VIEW_INCIDENTS)}
          alertsRoute={populate(PageMap.DATABASE_SERVER_VIEW_ALERTS)}
          scheduledMaintenanceRoute={populate(
            PageMap.DATABASE_SERVER_VIEW_SCHEDULED_MAINTENANCE,
          )}
        />
      </div>

      {/*
       * Will anyone hear about it? Which of its engine's recommended alerts
       * watch it, and one step to turn on the rest - the lines its health
       * above is judged by. Offered once its engine metrics have arrived.
       */}
      {alertTemplateIds.length > 0 ? (
        <div className="mt-6">
          <ResourcePartAlertsCard
            testId="database-alerts"
            title="Database alerts"
            description="The alerts OneUptime recommends for this database's engine: which watch it, and one step to turn on the rest."
            resourceType={MonitorRecommendationResourceType.DatabaseServer}
            templateIds={alertTemplateIds}
            resourceId={modelId}
            resourceIdentifier={modelId.toString()}
            context={{
              databaseEngine: r.dbSystem || null,
              databaseEngineMetricsReported: Boolean(r.collectorLastSeenAt),
            }}
            refreshToken={
              lastRefreshedAt ? lastRefreshedAt.getTime() : undefined
            }
            getRecommendationsRoute={(
              recommendationIds: Array<string>,
            ): Route => {
              return populate(
                PageMap.DATABASE_SERVER_VIEW_RECOMMENDATIONS,
              ).addQueryParams({
                [RECOMMENDATION_SELECTION_QUERY_PARAM]:
                  RecommendationFilterUtil.toSelectionQuery(recommendationIds),
              });
            }}
            getMonitorRoute={(monitorId: ObjectID): Route => {
              return RouteUtil.populateRouteParams(
                RouteMap[PageMap.MONITOR_VIEW] as Route,
                { modelId: monitorId },
              );
            }}
          />
        </div>
      ) : (
        <></>
      )}

      <div className="mt-6">
        <DatabaseCallingServicesCard
          services={callingServices.services}
          totalServices={callingServices.total}
          serviceNames={serviceNames}
          isLoading={telemetryLoading}
        />
      </div>

      {platform ? (
        <div className="mt-6">
          <DatabaseRuntimeSection
            modelId={modelId}
            platform={platform}
            source={r}
            instanceCount={
              typeof r.instanceCount === "number" ? r.instanceCount : null
            }
            memberCount={memberCount}
            cpuSeries={cpuSeries}
            memorySeries={memorySeries}
            isLoading={telemetryLoading}
            windowStart={chartWindow?.start ?? null}
            windowEnd={chartWindow?.end ?? null}
          />
        </div>
      ) : (
        <></>
      )}

      <div className="mt-6">
        <DatabaseEngineMetricsSection
          modelId={modelId}
          engineLabel={engineLabel}
          status={engineStatus}
          hasCatalog={getDatabaseServerMetrics(r.dbSystem).length > 0}
          dbSystem={r.dbSystem}
          lastReceivedAt={
            r.collectorLastSeenAt ? new Date(r.collectorLastSeenAt) : null
          }
          results={engineMetrics}
          isLoading={telemetryLoading && isScoped}
          windowStart={chartWindow?.start ?? null}
          windowEnd={chartWindow?.end ?? null}
        />
      </div>

      <div className="mt-6">
        <DatabaseServerTablesCard databaseServerId={modelId} />
      </div>

      {/*
       * Last on the page: the Database AI agent's connection, whether AI may
       * investigate, and how fixes run, linking to AI → AI agent.
       */}
      <div className="mt-6">
        <ResourceAiAgentStatusSummaryCard
          descriptor={getResourceAiAgentDescriptor(
            AiResourceType.DatabaseServer,
          )}
          resourceId={modelId}
          refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
        />
      </div>
    </TimeRangeZoomScope>
  );
};

export default DatabaseServerOverview;
