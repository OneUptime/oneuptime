import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span from "Common/Models/AnalyticsModels/Span";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import API from "Common/UI/Utils/API/API";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  PluralTemplate,
  Translator,
  composedValue,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import {
  CrossSignalQueryParams,
  TelemetryCrossSignalScope,
  toMetricsExplorerQueryParams,
} from "Common/Utils/Telemetry/CrossSignalScope";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import {
  ProfilePresenceGate,
  TraceCorrelatedMetricItem,
  TraceMetricSeries,
  buildTraceFlamegraphRequest,
  describeDroppedScopeFields,
  getProfilePresenceGate,
  groupMetricsForTrace,
} from "../../../Utils/TraceCorrelatedSignals";
import { LockedEntityKeyDisplayMap } from "../../../Utils/LockedEntityKeyChips";
import {
  TraceInfrastructureKind,
  TraceInfrastructureLink,
  TraceInfrastructureResolution,
  resolveTraceOwningInfrastructure,
} from "../../../Utils/TraceOwningInfrastructure";
import {
  POD_LOGS_OTHER_REQUESTS,
  PodLogWindow,
  TRACE_LOGS_LINKED_DESCRIPTION,
  TRACE_LOG_SCOPE_LABEL,
  TRACE_LOG_SCOPE_LINKED,
  TraceLogScope,
  buildTracePodEntityKeyDisplays,
  buildTracePodLogQuery,
  describeTracePodLogScope,
  getDefaultTraceLogScope,
  getPodLogWindow,
  getTracePodLogScopeLabel,
} from "../../../Utils/TracePodLogs";
import { formatNameList } from "../../AiAccess/AiAccessModes";
import ExceptionInstanceTable from "../../Exceptions/ExceptionInstanceTable";
import ExceptionSegmentedControl from "../../Exceptions/ExceptionSegmentedControl";
import { InventoryEntityKeyDisplaySource } from "../../Inventory/InventoryTelemetryScope";
import DashboardLogsViewer from "../../Logs/LogsViewer";
import {
  TRACE_ID_QUERY_PARAM,
  TRACE_TIME_QUERY_PARAM,
} from "../../Metrics/Utils/TraceMetricMarker";
import {
  SpanMetrics,
  TimePoint,
  fetchMetricSeries,
  fetchSpanMetrics,
  formatBytes,
  formatCompact,
  formatDurationMsInLanguage,
  formatPercent,
} from "../../TelemetryResource/telemetryMetrics";
import TraceScopedFlamegraph from "../TraceScopedFlamegraph";
import TraceProfilerLink from "./TraceProfilerLink";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import {
  formatReaderFigure,
  formatReaderNumber,
  getReaderNumberLocale,
} from "Common/Types/DateLanguage";

export type CorrelatedSignalTab = "logs" | "exceptions" | "metrics" | "profile";

export interface ComponentProps {
  traceId: string;
  // The trace's wall-clock window; null until spans load.
  traceWindow: { startTime: Date; endTime: Date } | null;
  /*
   * The service of the trace's root span, and its name: the Profiler is
   * offered for it, around the trace's time, when it was profiled then.
   */
  rootServiceId?: string | null | undefined;
  rootServiceName?: string | null | undefined;
  /*
   * The pods the trace's spans ran in (their k8sPodEntityKey), at most
   * TRACE_POD_LIMIT, and how many the spans name in all. With any, the Logs
   * tab can also show what they wrote while the trace ran.
   */
  podEntityKeys?: Array<string> | undefined;
  podCount?: number | undefined;
}

// Server-enforced cap on POST /telemetry/metrics/for-trace.
const METRICS_FOR_TRACE_LIMIT: number = 500;
// Metric links widen the trace's window so near-instant traces still chart.
export const TRACE_METRIC_WINDOW_PADDING_MINUTES: number = 5;
const MAX_SAMPLED_METRIC_VALUES: number = 5;
const TRACE_INFRA_SPAN_SAMPLE_LIMIT: number = 20;

interface InfraResourceReading {
  id: string;
  labelKey: string;
  metricName: string;
  targetName: string;
  formattedValue: string;
  attributes?: Record<string, string> | undefined;
}

const INFRA_KIND_LABELS: Readonly<Record<TraceInfrastructureKind, string>> = {
  pod: translationKey("Kubernetes Pod"),
  host: translationKey("Host"),
  database: translationKey("Database"),
};

const INFRA_KIND_ICONS: Readonly<Record<TraceInfrastructureKind, IconProp>> = {
  pod: IconProp.Cube,
  host: IconProp.Server,
  database: IconProp.Database,
};

function getPeakMetricValue(points: Array<TimePoint>): number | null {
  if (points.length === 0) {
    return null;
  }

  let peak: number = points[0]!.y;
  for (const point of points) {
    if (point.y > peak) {
      peak = point.y;
    }
  }
  return Number.isFinite(peak) ? peak : null;
}

function formatUtilizationReading(
  value: number,
  translator: Translator,
): string {
  // OTel utilization metrics are typically 0..1 ratios; values > 1 are already percentages.
  const percent: number = value <= 1 ? value * 100 : value;
  return formatPercent(percent, translator);
}

// The line above the trace's flame graph, by the number of its samples.
const TRACE_PROFILE_SCOPE: PluralTemplate = {
  one: "Flame graph built from the {{count}} profile sample linked to the spans of this trace.",
  other:
    "Flame graph built from the {{count}} profile samples linked to the spans of this trace.",
};

/*
 * Whether to offer the Metrics tab. Metrics are read with their own
 * permission, not the trace one, so the tab is left out for somebody who
 * may read this trace but not metrics, rather than offered and then
 * refused. It asks what POST /telemetry/metrics/for-trace asks: the Metric
 * model's own read gate (PermissionGate.check) - one of its read
 * permissions or the Read All Operational Resources wildcard, held as an
 * allow, with no team block on any of them. Offered while the permission
 * snapshot is still loading: the server has the last word.
 */
function canOfferTraceMetrics(): boolean {
  if (!PermissionGate.hasPermissionSnapshot()) {
    return true;
  }

  return PermissionGate.check(new Metric(), ModelAction.Read).isAllowed;
}

export function formatTraceMetricValue(value: number): string {
  if (!Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  if (Math.abs(value) >= 1000) {
    return Math.round(value).toLocaleString(getReaderNumberLocale());
  }
  if (Number.isInteger(value)) {
    return value.toLocaleString(getReaderNumberLocale());
  }
  return formatReaderFigure(value, { decimals: 2 });
}

/*
 * Every other signal this trace touched — its logs, the exceptions raised on
 * its spans, the metric datapoints that recorded it as an exemplar and, when
 * the trace was profiled, a flame graph of its samples.
 */
const TraceSignals: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { traceId } = props;

  const translator: Translator = useTranslator();
  const [activeSignalTab, setActiveSignalTab] =
    useState<CorrelatedSignalTab>("logs");

  /*
   * The trace's metrics' columns as wide as a person makes them (Common's
   * Table/ColumnResize): a metric's name gives way, its readings never.
   */
  const metricColumns: ResizableColumns = useResizableColumns({
    tableKey: "trace-metrics-table",
    columns: [
      { id: "metric", cellNumber: 1 },
      { id: "sampledValues", cellNumber: 2 },
      { id: "min", cellNumber: 3 },
      { id: "max", cellNumber: 4 },
      { id: "spans", cellNumber: 5 },
    ],
  });
  const [exceptionCount, setExceptionCount] = useState<number | null>(null);

  /*
   * The Logs tab of a trace that ran in pods has two views: the logs linked
   * by its ID, and what its pods wrote while it ran. Null until the reader
   * picks one; until then the count of linked logs decides.
   */
  const [chosenLogScope, setChosenLogScope] = useState<TraceLogScope | null>(
    null,
  );
  // Logs carrying this trace's ID around it: null while counting, undefined if that failed.
  const [linkedLogCount, setLinkedLogCount] = useState<
    number | null | undefined
  >(null);
  // The pods' Inventory items, which name them in the viewer's chips.
  const [podInventoryItems, setPodInventoryItems] = useState<
    Array<InventoryEntityKeyDisplaySource>
  >([]);

  /*
   * Profile-tab gate: sampleCount from POST /telemetry/profiles/
   * trace-presence, checked once per trace so the tab only exists when the
   * flame graph would have data.
   */
  const [profileSampleCount, setProfileSampleCount] = useState<number>(0);

  // Metrics tab: fetched lazily on first open.
  const [traceMetricSeries, setTraceMetricSeries] = useState<
    Array<TraceMetricSeries>
  >([]);
  const [metricsLoading, setMetricsLoading] = useState<boolean>(false);
  const [metricsFetched, setMetricsFetched] = useState<boolean>(false);
  const [metricsError, setMetricsError] = useState<string | null>(null);

  // Service RED metrics, Host/Pod CPU & Memory, and owning infrastructure links (#11684).
  const [serviceRedMetrics, setServiceRedMetrics] =
    useState<SpanMetrics | null>(null);
  const [infraReadings, setInfraReadings] = useState<
    Array<InfraResourceReading>
  >([]);
  const [owningInfraLinks, setOwningInfraLinks] = useState<
    Array<TraceInfrastructureLink>
  >([]);
  const [contextMetricsLoading, setContextMetricsLoading] =
    useState<boolean>(false);
  const [contextMetricsFetched, setContextMetricsFetched] =
    useState<boolean>(false);

  /*
   * Generation counter for the lazy metrics fetch (same pattern as
   * TraceScopedFlamegraph's loadGenerationRef): the effect's cleanup bumps
   * the counter only when the tab/trace actually changes or the card
   * unmounts, so a stale response can never write state — and the effect's
   * own loading-state writes can never cancel the in-flight request.
   */
  const metricsLoadGenerationRef: React.MutableRefObject<number> =
    useRef<number>(0);

  /*
   * Another trace starts from a clean slate. Not on the first mount: the
   * initial state already is one, and a reset that ran then - after the
   * first paint - could undo a tab the reader had already picked.
   */
  const shownTraceIdRef: React.MutableRefObject<string> =
    useRef<string>(traceId);

  useEffect(() => {
    if (shownTraceIdRef.current === traceId) {
      return;
    }
    shownTraceIdRef.current = traceId;

    setActiveSignalTab("logs");
    setExceptionCount(null);
    setChosenLogScope(null);
    setLinkedLogCount(null);
    setPodInventoryItems([]);
    setProfileSampleCount(0);
    setTraceMetricSeries([]);
    setMetricsLoading(false);
    setMetricsFetched(false);
    setMetricsError(null);
    setServiceRedMetrics(null);
    setInfraReadings([]);
    setOwningInfraLinks([]);
    setContextMetricsLoading(false);
    setContextMetricsFetched(false);
  }, [traceId]);

  /*
   * Checked eagerly per trace: the Profile tab must be gated up front. A
   * failed check hides the tab rather than crashing the card.
   */
  useEffect(() => {
    let cancelled: boolean = false;

    const checkProfilePresence: () => Promise<void> =
      async (): Promise<void> => {
        const requestBody: JSONObject | null = buildTraceFlamegraphRequest({
          traceId,
        });

        if (!requestBody) {
          return;
        }

        try {
          const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
            await API.post<JSONObject>({
              url: URL.fromString(APP_API_URL.toString()).addRoute(
                "/telemetry/profiles/trace-presence",
              ),
              data: requestBody,
              headers: ModelAPI.getCommonHeaders(),
            });

          if (cancelled) {
            return;
          }

          if (response instanceof HTTPErrorResponse) {
            throw response;
          }

          const gate: ProfilePresenceGate = getProfilePresenceGate(
            response.data as JSONObject,
          );
          setProfileSampleCount(gate.sampleCount);
        } catch {
          if (!cancelled) {
            setProfileSampleCount(0);
          }
        }
      };

    void checkProfilePresence();

    return () => {
      cancelled = true;
    };
  }, [traceId]);

  // The Exceptions tab label carries a count, so it is read up front.
  useEffect(() => {
    let cancelled: boolean = false;

    const countExceptions: () => Promise<void> = async (): Promise<void> => {
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const count: number = await AnalyticsModelAPI.count<ExceptionInstance>(
          ExceptionInstance,
          {
            ...(projectId ? { projectId } : {}),
            traceId,
          } as Query<ExceptionInstance>,
        );
        if (!cancelled) {
          setExceptionCount(count);
        }
      } catch {
        if (!cancelled) {
          setExceptionCount(null);
        }
      }
    };

    void countExceptions();

    return () => {
      cancelled = true;
    };
  }, [traceId]);

  // By value: the explorer hands over a new array as each batch of spans loads.
  const podEntityKeysKey: string = (props.podEntityKeys || []).join(",");
  const podEntityKeys: Array<string> = useMemo(() => {
    return podEntityKeysKey ? podEntityKeysKey.split(",") : [];
  }, [podEntityKeysKey]);
  const hasPods: boolean = podEntityKeys.length > 0;
  const podCount: number = Math.max(props.podCount || 0, podEntityKeys.length);
  const traceStartMs: number | undefined =
    props.traceWindow?.startTime.getTime();
  const traceEndMs: number | undefined = props.traceWindow?.endTime.getTime();

  /*
   * Whether any log carries this trace's ID, counted over the trace's window
   * padded as for the metric links: for a trace that ran in pods it decides
   * which view the Logs tab opens on. An eBPF trace's count is 0.
   */
  useEffect(() => {
    if (!hasPods || traceStartMs === undefined || traceEndMs === undefined) {
      return;
    }

    let cancelled: boolean = false;

    const countLinkedLogs: () => Promise<void> = async (): Promise<void> => {
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const count: number = await AnalyticsModelAPI.count<Log>(Log, {
          ...(projectId ? { projectId } : {}),
          traceId,
          time: new InBetween<Date>(
            OneUptimeDate.addRemoveMinutes(
              new Date(traceStartMs),
              -TRACE_METRIC_WINDOW_PADDING_MINUTES,
            ),
            OneUptimeDate.addRemoveMinutes(
              new Date(traceEndMs),
              TRACE_METRIC_WINDOW_PADDING_MINUTES,
            ),
          ),
        } as Query<Log>);
        if (!cancelled) {
          setLinkedLogCount(count);
        }
      } catch {
        if (!cancelled) {
          setLinkedLogCount(undefined);
        }
      }
    };

    void countLinkedLogs();

    return () => {
      cancelled = true;
    };
  }, [traceId, hasPods, traceStartMs, traceEndMs]);

  const logScope: TraceLogScope | null = hasPods
    ? chosenLogScope ||
      getDefaultTraceLogScope({
        podCount: podEntityKeys.length,
        linkedLogCount,
      })
    : "trace";

  const podLogWindow: PodLogWindow | null = useMemo(() => {
    if (traceStartMs === undefined || traceEndMs === undefined) {
      return null;
    }

    return getPodLogWindow({
      startTimeUnixNano: traceStartMs * 1000000,
      endTimeUnixNano: traceEndMs * 1000000,
    });
  }, [traceStartMs, traceEndMs]);

  const podLogQuery: Query<Log> | null = useMemo(() => {
    if (!podLogWindow) {
      return null;
    }

    return buildTracePodLogQuery({ podEntityKeys, window: podLogWindow });
  }, [podEntityKeys, podLogWindow]);

  const canReadMetrics: boolean = canOfferTraceMetrics();

  /*
   * Which tabs are offered: Metrics to who may read metrics, Profile only
   * when the trace was profiled. The tab list, the panels and the fallback
   * below all ask this one question.
   */
  const isTabOffered: (tab: CorrelatedSignalTab) => boolean = (
    tab: CorrelatedSignalTab,
  ): boolean => {
    if (tab === "metrics") {
      return canReadMetrics;
    }

    if (tab === "profile") {
      return profileSampleCount > 0;
    }

    return true;
  };

  const isActiveTabOffered: boolean = isTabOffered(activeSignalTab);

  /*
   * The tab shown. If a tab's gate closes while it is selected (a trace
   * without profile samples, or a permission snapshot that arrives without
   * the metric read), the default tab is shown in the same render that
   * takes the tab away, so the list is never left with no tab selected and
   * no panel under it.
   */
  const shownSignalTab: CorrelatedSignalTab = isActiveTabOffered
    ? activeSignalTab
    : "logs";

  /*
   * And the pick falls back too, so a gate that opens again later does not
   * bring the tab back.
   */
  useEffect(() => {
    if (!isActiveTabOffered) {
      setActiveSignalTab("logs");
    }
  }, [isActiveTabOffered]);

  const isPodLogViewShown: boolean =
    shownSignalTab === "logs" && logScope === "pods" && podLogQuery !== null;

  // The pods' names for the viewer's chips, once their view is shown.
  useEffect(() => {
    if (!isPodLogViewShown) {
      return;
    }

    let cancelled: boolean = false;

    const loadPodNames: () => Promise<void> = async (): Promise<void> => {
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<InventoryItem> =
          await ModelAPI.getList<InventoryItem>({
            modelType: InventoryItem,
            query: {
              ...(projectId ? { projectId } : {}),
              entityKey: new Includes(podEntityKeys),
            } as Query<InventoryItem>,
            select: {
              entityKey: true,
              entityType: true,
              displayName: true,
              identifyingAttributes: true,
              descriptiveAttributes: true,
            },
            limit: podEntityKeys.length,
            skip: 0,
            sort: {},
          });
        if (!cancelled) {
          setPodInventoryItems(
            result.data.map(
              (item: InventoryItem): InventoryEntityKeyDisplaySource => {
                return {
                  entityKey: item.entityKey,
                  entityType: item.entityType,
                  displayName: item.displayName,
                  identifyingAttributes: item.identifyingAttributes,
                  descriptiveAttributes: item.descriptiveAttributes,
                };
              },
            ),
          );
        }
      } catch {
        // The chips keep naming the pods by their keys.
      }
    };

    void loadPodNames();

    return () => {
      cancelled = true;
    };
  }, [isPodLogViewShown, podEntityKeys]);

  const podEntityKeyDisplays: LockedEntityKeyDisplayMap = useMemo(() => {
    return buildTracePodEntityKeyDisplays({
      podEntityKeys,
      items: podInventoryItems,
    });
  }, [podEntityKeys, podInventoryItems]);

  // Metrics tab: reverse exemplar lookup, fetched on first open only.
  useEffect(() => {
    // Never asked of the server by somebody it would refuse.
    if (!canReadMetrics) {
      return;
    }

    if (activeSignalTab !== "metrics" || metricsFetched) {
      return;
    }

    metricsLoadGenerationRef.current += 1;
    const generation: number = metricsLoadGenerationRef.current;

    const loadTraceMetrics: () => Promise<void> = async (): Promise<void> => {
      if (!traceId) {
        setMetricsFetched(true);
        return;
      }

      setMetricsLoading(true);
      setMetricsError(null);

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/metrics/for-trace",
            ),
            data: {
              traceId: traceId,
              limit: METRICS_FOR_TRACE_LIMIT,
            },
            headers: ModelAPI.getCommonHeaders(),
          });

        if (generation !== metricsLoadGenerationRef.current) {
          return;
        }

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }

        const items: Array<TraceCorrelatedMetricItem> = ((
          response.data as JSONObject
        )["items"] || []) as unknown as Array<TraceCorrelatedMetricItem>;
        setTraceMetricSeries(groupMetricsForTrace(items));
      } catch (err) {
        if (generation === metricsLoadGenerationRef.current) {
          setMetricsError(API.getFriendlyMessage(err));
          setTraceMetricSeries([]);
        }
      } finally {
        if (generation === metricsLoadGenerationRef.current) {
          setMetricsLoading(false);
          setMetricsFetched(true);
        }
      }
    };

    void loadTraceMetrics();

    return () => {
      // Invalidate in-flight responses when the tab/trace changes or on unmount.
      metricsLoadGenerationRef.current += 1;
    };
  }, [activeSignalTab, metricsFetched, traceId]);

  /*
   * Non-exemplar context metrics & owning infrastructure (#11684):
   * Always load owning service RED metrics, host/pod CPU & Memory metrics,
   * and owning Pod/Host/Database links around the trace's padded window so
   * the Metrics tab is useful even when the service emits zero OTel exemplars.
   */
  useEffect(() => {
    if (
      !canReadMetrics ||
      activeSignalTab !== "metrics" ||
      contextMetricsFetched ||
      !props.traceWindow ||
      !traceId
    ) {
      return;
    }

    let cancelled: boolean = false;
    const paddedStart: Date = OneUptimeDate.addRemoveMinutes(
      props.traceWindow.startTime,
      -TRACE_METRIC_WINDOW_PADDING_MINUTES,
    );
    const paddedEnd: Date = OneUptimeDate.addRemoveMinutes(
      props.traceWindow.endTime,
      TRACE_METRIC_WINDOW_PADDING_MINUTES,
    );

    const loadContextMetrics: () => Promise<void> = async (): Promise<void> => {
      setContextMetricsLoading(true);

      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        // 1. Owning service RED metrics around the trace window.
        const redPromise: Promise<SpanMetrics | null> =
          props.rootServiceId && ObjectID.isValidUUID(props.rootServiceId)
            ? fetchSpanMetrics({
                primaryEntityId: new ObjectID(props.rootServiceId),
                entrySpansOnly: true,
                start: paddedStart,
                end: paddedEnd,
              }).catch(() => {
                return null;
              })
            : Promise.resolve(null);

        // 2. Sample span attributes to discover owning Pod, Host, and Database links.
        const infraPromise: Promise<TraceInfrastructureResolution> =
          (async () => {
            let attributesList: Array<JSONObject | undefined> = [];

            try {
              const spanSample: ListResult<Span> =
                await AnalyticsModelAPI.getList<Span>({
                  modelType: Span,
                  query: {
                    ...(projectId ? { projectId } : {}),
                    traceId,
                  } as Query<Span>,
                  select: {
                    attributes: true,
                  } as Select<Span>,
                  limit: TRACE_INFRA_SPAN_SAMPLE_LIMIT,
                  skip: 0,
                  sort: {},
                });
              attributesList = (spanSample.data || []).map(
                (s: Span): JSONObject | undefined => {
                  return s.attributes as JSONObject | undefined;
                },
              );
            } catch {
              // Fall back to podEntityKeys alone when attribute sampling fails.
            }

            return resolveTraceOwningInfrastructure({
              podEntityKeys,
              attributesList,
            });
          })();

        const [redResult, infraResult] = await Promise.all([
          redPromise,
          infraPromise,
        ]);

        if (cancelled) {
          return;
        }

        if (redResult && !redResult.failed) {
          setServiceRedMetrics(redResult);
        }
        setOwningInfraLinks(infraResult.links);

        // 3. Host / Pod CPU & Memory metrics around the trace's window.
        const readings: Array<InfraResourceReading> = [];
        const primaryPod: string | undefined = infraResult.podNames[0];
        const primaryHost: string | undefined = infraResult.hostNames[0];

        const metricTasks: Array<Promise<void>> = [];

        if (primaryPod) {
          metricTasks.push(
            fetchMetricSeries({
              name: "k8s.pod.cpu.utilization",
              attributes: { "k8s.pod.name": primaryPod },
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `pod-cpu-${primaryPod}`,
                  labelKey: translationKey("Pod CPU"),
                  metricName: "k8s.pod.cpu.utilization",
                  targetName: primaryPod,
                  formattedValue: formatUtilizationReading(peak, translator),
                  attributes: { "k8s.pod.name": primaryPod },
                });
              }
            }),
          );
          metricTasks.push(
            fetchMetricSeries({
              name: "k8s.pod.memory.usage",
              attributes: { "k8s.pod.name": primaryPod },
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `pod-mem-${primaryPod}`,
                  labelKey: translationKey("Pod Memory"),
                  metricName: "k8s.pod.memory.usage",
                  targetName: primaryPod,
                  formattedValue: formatBytes(peak, translator),
                  attributes: { "k8s.pod.name": primaryPod },
                });
              }
            }),
          );
        }

        if (primaryHost) {
          metricTasks.push(
            fetchMetricSeries({
              name: "system.cpu.utilization",
              attributes: { "host.name": primaryHost },
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `host-cpu-${primaryHost}`,
                  labelKey: translationKey("Host CPU"),
                  metricName: "system.cpu.utilization",
                  targetName: primaryHost,
                  formattedValue: formatUtilizationReading(peak, translator),
                  attributes: { "host.name": primaryHost },
                });
              }
            }),
          );
          metricTasks.push(
            fetchMetricSeries({
              name: "system.memory.utilization",
              attributes: { "host.name": primaryHost },
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `host-mem-${primaryHost}`,
                  labelKey: translationKey("Host Memory"),
                  metricName: "system.memory.utilization",
                  targetName: primaryHost,
                  formattedValue: formatUtilizationReading(peak, translator),
                  attributes: { "host.name": primaryHost },
                });
              }
            }),
          );
        }

        if (
          !primaryPod &&
          !primaryHost &&
          props.rootServiceId &&
          ObjectID.isValidUUID(props.rootServiceId)
        ) {
          const serviceOid: ObjectID = new ObjectID(props.rootServiceId);
          const targetLabel: string = props.rootServiceName || "";
          metricTasks.push(
            fetchMetricSeries({
              name: "process.cpu.utilization",
              primaryEntityId: serviceOid,
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `proc-cpu-${props.rootServiceId}`,
                  labelKey: translationKey("Process CPU"),
                  metricName: "process.cpu.utilization",
                  targetName: targetLabel,
                  formattedValue: formatUtilizationReading(peak, translator),
                });
              }
            }),
          );
          metricTasks.push(
            fetchMetricSeries({
              name: "process.memory.usage",
              primaryEntityId: serviceOid,
              aggregationType: AggregationType.Avg,
              start: paddedStart,
              end: paddedEnd,
            }).then((points: Array<TimePoint>) => {
              const peak: number | null = getPeakMetricValue(points);
              if (peak !== null) {
                readings.push({
                  id: `proc-mem-${props.rootServiceId}`,
                  labelKey: translationKey("Process Memory"),
                  metricName: "process.memory.usage",
                  targetName: targetLabel,
                  formattedValue: formatBytes(peak, translator),
                });
              }
            }),
          );
        }

        if (metricTasks.length > 0) {
          await Promise.all(metricTasks);
        }

        if (!cancelled) {
          setInfraReadings(readings);
        }
      } finally {
        if (!cancelled) {
          setContextMetricsLoading(false);
          setContextMetricsFetched(true);
        }
      }
    };

    void loadContextMetrics();

    return () => {
      cancelled = true;
    };
  }, [
    canReadMetrics,
    activeSignalTab,
    contextMetricsFetched,
    props.traceWindow,
    props.rootServiceId,
    props.rootServiceName,
    traceId,
    podEntityKeys,
  ]);

  /*
   * The scope every metric link carries: this trace over its padded window.
   * The serializer cannot express a trace filter in the metric explorer's
   * grammar; its `dropped` report is surfaced above the table so the
   * narrowing is never silent.
   */
  const metricScope: TelemetryCrossSignalScope | null = useMemo(() => {
    if (!props.traceWindow) {
      return null;
    }
    return {
      traceIds: [traceId],
      startTime: OneUptimeDate.addRemoveMinutes(
        props.traceWindow.startTime,
        -TRACE_METRIC_WINDOW_PADDING_MINUTES,
      ),
      endTime: OneUptimeDate.addRemoveMinutes(
        props.traceWindow.endTime,
        TRACE_METRIC_WINDOW_PADDING_MINUTES,
      ),
    };
  }, [props.traceWindow, traceId]);

  const metricLinkDroppedHints: Array<string> = useMemo(() => {
    if (!metricScope) {
      return [];
    }
    return describeDroppedScopeFields(
      toMetricsExplorerQueryParams(metricScope).dropped,
    );
  }, [metricScope]);

  const getMetricExplorerUrl: (
    metricName: string,
    options?: {
      attributes?: Record<string, string> | undefined;
      includeRootService?: boolean | undefined;
    },
  ) => URL | null = (
    metricName: string,
    options?: {
      attributes?: Record<string, string> | undefined;
      includeRootService?: boolean | undefined;
    },
  ): URL | null => {
    if (!metricScope || !props.traceWindow) {
      return null;
    }

    const scoped: TelemetryCrossSignalScope = {
      ...metricScope,
      ...(options?.attributes ? { attributes: options.attributes } : {}),
      ...(options?.includeRootService && props.rootServiceId
        ? { serviceIds: [props.rootServiceId] }
        : {}),
    };

    const serialized: CrossSignalQueryParams = toMetricsExplorerQueryParams(
      scoped,
      metricName,
    );

    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.METRIC_VIEW] as Route,
    );
    const currentUrl: URL = Navigation.getCurrentURL();
    const targetUrl: URL = new URL(
      currentUrl.protocol,
      currentUrl.hostname,
      route,
    );

    for (const paramName of Object.keys(serialized.params)) {
      targetUrl.addQueryParam(
        paramName,
        serialized.params[paramName] as string,
        true,
      );
    }

    // Carry the trace's exact timestamp so Metric Explorer draws a marker on the spike (#11684).
    targetUrl.addQueryParam(
      TRACE_TIME_QUERY_PARAM,
      props.traceWindow.startTime.toISOString(),
      true,
    );
    if (traceId) {
      targetUrl.addQueryParam(TRACE_ID_QUERY_PARAM, traceId, true);
    }

    return targetUrl;
  };

  const tabs: Array<{
    id: CorrelatedSignalTab;
    label: string;
    count: number | null;
  }> = [
    { id: "logs", label: "Logs", count: null },
    { id: "exceptions", label: "Exceptions", count: exceptionCount },
    ...(isTabOffered("metrics")
      ? [
          {
            id: "metrics" as CorrelatedSignalTab,
            label: "Metrics",
            count: metricsFetched ? traceMetricSeries.length : null,
          },
        ]
      : []),
    ...(isTabOffered("profile")
      ? [
          {
            id: "profile" as CorrelatedSignalTab,
            label: "Profile samples",
            count: profileSampleCount,
          },
        ]
      : []),
  ];

  return (
    <section
      className="overflow-hidden rounded-xl border border-gray-200 bg-white shadow-sm"
      id="trace-correlated-signals"
      data-testid="trace-signals"
    >
      <div className="flex flex-col gap-3 border-b border-gray-200 px-5 pt-4 sm:flex-row sm:items-end sm:justify-between">
        <div className="pb-3 sm:pb-3">
          <h2 className="text-base font-semibold text-gray-900">
            {translator.translateText("Related signals")}
          </h2>
          <p className="text-xs text-gray-500">
            {translator.translateText(
              "Logs, exceptions, metrics and profiles recorded during this trace.",
            )}
          </p>
          {props.traceWindow && props.rootServiceId ? (
            <TraceProfilerLink
              serviceId={props.rootServiceId}
              serviceName={props.rootServiceName || null}
              traceStart={props.traceWindow.startTime}
            />
          ) : (
            <></>
          )}
        </div>
        <div
          className="-mb-px flex gap-1 overflow-x-auto"
          role="tablist"
          aria-label={translator.translateText("Related signals")}
        >
          {tabs.map(
            (tab: {
              id: CorrelatedSignalTab;
              label: string;
              count: number | null;
            }): ReactElement => {
              const isActive: boolean = shownSignalTab === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={isActive}
                  data-testid={`trace-signal-tab-${tab.id}`}
                  onClick={() => {
                    setActiveSignalTab(tab.id);
                  }}
                  className={`flex flex-none items-center gap-1.5 border-b-2 px-3 py-2.5 text-sm font-medium ${
                    isActive
                      ? "border-indigo-500 text-indigo-700"
                      : "border-transparent text-gray-500 hover:border-gray-300 hover:text-gray-800"
                  }`}
                >
                  <span>{translator.translateText(tab.label)}</span>
                  {tab.count !== null && (
                    <span
                      className={`rounded-full px-1.5 text-xs tabular-nums ${
                        isActive
                          ? "bg-indigo-100 text-indigo-700"
                          : "bg-gray-100 text-gray-600"
                      }`}
                    >
                      {tab.count.toLocaleString(getReaderNumberLocale())}
                    </span>
                  )}
                </button>
              );
            },
          )}
        </div>
      </div>

      <div className="p-4" role="tabpanel">
        {shownSignalTab === "logs" && (
          <div data-testid="trace-logs">
            {hasPods && logScope !== null && (
              <div className="mb-3 flex flex-col gap-2 md:flex-row md:items-start md:justify-between">
                <p
                  className="max-w-3xl text-xs text-gray-500"
                  data-testid="trace-logs-scope-description"
                >
                  {logScope === "pods" ? (
                    <>
                      {describeTracePodLogScope({
                        translator,
                        podCount,
                        shownPodCount: podEntityKeys.length,
                        paddingMs: podLogWindow?.paddingMs || 0,
                      })}{" "}
                      {translator.translateText(POD_LOGS_OTHER_REQUESTS)}
                    </>
                  ) : (
                    translator.translateText(TRACE_LOGS_LINKED_DESCRIPTION)
                  )}
                </p>
                <ExceptionSegmentedControl<TraceLogScope>
                  label={TRACE_LOG_SCOPE_LABEL}
                  testId="trace-logs-scope"
                  value={logScope}
                  onChange={(scope: TraceLogScope) => {
                    setChosenLogScope(scope);
                  }}
                  options={[
                    { value: "trace", label: TRACE_LOG_SCOPE_LINKED },
                    {
                      value: "pods",
                      label: getTracePodLogScopeLabel(podEntityKeys.length),
                    },
                  ]}
                />
              </div>
            )}
            {logScope === null ? (
              <div className="flex h-32 items-center justify-center">
                <TableSkeleton rows={3} hasHeader={false} />
              </div>
            ) : logScope === "pods" && podLogQuery ? (
              <DashboardLogsViewer
                // Another scope is another view: remount rather than merge.
                key="trace-pod-logs"
                id={"traces-pod-logs-viewer"}
                logQuery={podLogQuery}
                entityKeyDisplays={podEntityKeyDisplays}
                noLogsMessage={
                  podEntityKeys.length === 1
                    ? "This trace's pod wrote nothing while it ran."
                    : "This trace's pods wrote nothing while it ran."
                }
                enableRealtime={false}
              />
            ) : (
              <DashboardLogsViewer
                key="trace-linked-logs"
                id={"traces-logs-viewer"}
                noLogsMessage="Logs that carry this trace's ID appear here."
                traceIds={[traceId]}
                limit={LIMIT_PER_PROJECT}
                enableRealtime={false}
              />
            )}
          </div>
        )}

        {shownSignalTab === "exceptions" && (
          <ExceptionInstanceTable
            title="Exceptions for this Trace"
            description="Exception instances captured on this trace's spans."
            query={{ traceId: traceId } as Query<ExceptionInstance>}
            disableUrlState={true}
          />
        )}

        {shownSignalTab === "metrics" && (
          <div className="space-y-4" data-testid="trace-metrics">
            {owningInfraLinks.length > 0 && (
              <div
                className="rounded-lg border border-gray-200 bg-gray-50/70 p-3"
                data-testid="trace-owning-infrastructure"
              >
                <div className="mb-2 text-xs font-semibold text-gray-700">
                  {translator.translateText("Owning infrastructure")}
                </div>
                <div className="flex flex-wrap gap-2">
                  {owningInfraLinks.map(
                    (link: TraceInfrastructureLink): ReactElement => {
                      return (
                        <Link
                          key={`${link.kind}:${link.route.toString()}`}
                          to={link.route}
                          dataTestId={`trace-infra-link-${link.kind}`}
                          className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-white px-2.5 py-1.5 text-xs font-medium text-indigo-700 shadow-sm hover:border-indigo-300 hover:bg-indigo-50"
                        >
                          <Icon
                            icon={INFRA_KIND_ICONS[link.kind]}
                            className="h-3.5 w-3.5 text-indigo-600"
                          />
                          <span className="text-gray-500">
                            {translator.translateText(
                              INFRA_KIND_LABELS[link.kind],
                            )}
                          </span>
                          <span className="font-mono text-gray-900">
                            {link.name}
                          </span>
                          {link.subtitle && (
                            <span className="text-gray-500">
                              ({link.subtitle})
                            </span>
                          )}
                        </Link>
                      );
                    },
                  )}
                </div>
              </div>
            )}

            {props.rootServiceId && props.traceWindow && (
              <div
                className="rounded-lg border border-gray-200 bg-white p-3"
                data-testid="trace-service-red-metrics"
              >
                <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <h3 className="text-xs font-semibold text-gray-900">
                      {props.rootServiceName
                        ? translator.translateTemplate(
                            "Service metrics for {{service}} (±{{minutes}} min)",
                            {
                              service: props.rootServiceName,
                              minutes: translator.formatNumber(
                                TRACE_METRIC_WINDOW_PADDING_MINUTES,
                              ),
                            },
                          )
                        : translator.translateTemplate(
                            "Service metrics around this trace (±{{minutes}} min)",
                            {
                              minutes: translator.formatNumber(
                                TRACE_METRIC_WINDOW_PADDING_MINUTES,
                              ),
                            },
                          )}
                    </h3>
                  </div>
                  {(() => {
                    const serviceMetricUrl: URL | null = getMetricExplorerUrl(
                      "http.server.duration",
                      { includeRootService: true },
                    );
                    if (!serviceMetricUrl) {
                      return null;
                    }
                    return (
                      <Link
                        to={serviceMetricUrl}
                        openInNewTab={true}
                        dataTestId="trace-service-metrics-open-explorer"
                        className="text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                      >
                        {translator.translateText("Open in Metric Explorer")}
                      </Link>
                    );
                  })()}
                </div>

                {contextMetricsLoading && !serviceRedMetrics ? (
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                    {[0, 1, 2].map((index: number) => {
                      return (
                        <div
                          key={index}
                          className="h-14 animate-pulse rounded-md border border-gray-100 bg-gray-50"
                        />
                      );
                    })}
                  </div>
                ) : (
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                    <div
                      className="rounded-md border border-gray-200 bg-gray-50/50 px-3 py-2"
                      data-testid="trace-red-requests"
                    >
                      <div className="text-xs text-gray-500">
                        {translator.translateText("Requests")}
                      </div>
                      <div className="mt-0.5 font-mono text-sm font-semibold tabular-nums text-gray-900">
                        {serviceRedMetrics ? (
                          formatCompact(serviceRedMetrics.total, translator)
                        ) : (
                          <EmptyValue />
                        )}
                      </div>
                    </div>
                    <div
                      className="rounded-md border border-gray-200 bg-gray-50/50 px-3 py-2"
                      data-testid="trace-red-error-rate"
                    >
                      <div className="text-xs text-gray-500">
                        {translator.translateText("Error rate")}
                      </div>
                      <div className="mt-0.5 font-mono text-sm font-semibold tabular-nums text-gray-900">
                        {serviceRedMetrics &&
                        serviceRedMetrics.errorRatePercent !== null ? (
                          formatPercent(
                            serviceRedMetrics.errorRatePercent,
                            translator,
                          )
                        ) : (
                          <EmptyValue />
                        )}
                      </div>
                    </div>
                    <div
                      className="rounded-md border border-gray-200 bg-gray-50/50 px-3 py-2"
                      data-testid="trace-red-p95-latency"
                    >
                      <div className="text-xs text-gray-500">
                        {translator.translateText("p95 latency")}
                      </div>
                      <div className="mt-0.5 font-mono text-sm font-semibold tabular-nums text-gray-900">
                        {serviceRedMetrics &&
                        serviceRedMetrics.p95DurationMs !== null ? (
                          formatDurationMsInLanguage(
                            serviceRedMetrics.p95DurationMs,
                            translator,
                          )
                        ) : (
                          <EmptyValue />
                        )}
                      </div>
                    </div>
                  </div>
                )}
              </div>
            )}

            {infraReadings.length > 0 && (
              <div
                className="rounded-lg border border-gray-200 bg-white p-3"
                data-testid="trace-infra-metrics"
              >
                <h3 className="mb-2 text-xs font-semibold text-gray-900">
                  {translator.translateText("Host and pod resource metrics")}
                </h3>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4">
                  {infraReadings.map(
                    (reading: InfraResourceReading): ReactElement => {
                      const metricUrl: URL | null = getMetricExplorerUrl(
                        reading.metricName,
                        {
                          attributes: reading.attributes,
                          includeRootService: !reading.attributes,
                        },
                      );
                      return (
                        <div
                          key={reading.id}
                          className="rounded-md border border-gray-200 bg-gray-50/50 px-3 py-2"
                          data-testid={`trace-infra-metric-${reading.id}`}
                        >
                          <div className="text-xs text-gray-500">
                            {translator.translateText(reading.labelKey)}
                          </div>
                          <div className="mt-0.5 font-mono text-sm font-semibold tabular-nums text-gray-900">
                            {reading.formattedValue}
                          </div>
                          {metricUrl ? (
                            <Link
                              to={metricUrl}
                              openInNewTab={true}
                              className="mt-1 block truncate font-mono text-xs text-indigo-600 hover:text-indigo-700 hover:underline"
                            >
                              {reading.metricName}
                            </Link>
                          ) : (
                            <div className="mt-1 truncate font-mono text-xs text-gray-500">
                              {reading.metricName}
                            </div>
                          )}
                        </div>
                      );
                    },
                  )}
                </div>
              </div>
            )}

            {metricsLoading ? (
              <div className="flex h-32 items-center justify-center">
                <ChartSkeleton />
              </div>
            ) : metricsError ? (
              <ErrorMessage message={metricsError} />
            ) : traceMetricSeries.length === 0 ? (
              <div
                className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-2.5 text-xs text-gray-600"
                data-testid="trace-metrics-no-exemplars"
              >
                {translator.translateText(
                  "No metric datapoints reference this trace.",
                )}
              </div>
            ) : (
              <div className="space-y-3">
                {metricLinkDroppedHints.length > 0 && (
                  <div className="rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-700">
                    {translator.translateTemplate(
                      "Metric links open the explorer over this trace's time window (±{{minutes}} min). Not carried over: {{fields}}.",
                      {
                        minutes: translator.formatNumber(
                          TRACE_METRIC_WINDOW_PADDING_MINUTES,
                        ),
                        // What is left behind, in the sentence's language.
                        fields: composedValue(
                          (sentence: Translator): string => {
                            return formatNameList(
                              metricLinkDroppedHints.map(
                                (hint: string): string => {
                                  return sentence.translateTerm(hint, {
                                    inSentence: true,
                                  });
                                },
                              ),
                              "and",
                              sentence,
                            );
                          },
                        ),
                      },
                    )}
                  </div>
                )}
                <div className="overflow-x-auto rounded-lg border border-gray-200">
                  {metricColumns.styles}
                  <table
                    className={`${metricColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-200 text-xs`}
                    {...metricColumns.tableAttributes}
                  >
                    <thead className="bg-gray-50">
                      <tr>
                        <ResizableHeaderCell
                          scope="col"
                          className="px-3 py-2 text-left font-medium text-gray-500"
                          resize={metricColumns.getResize(
                            "metric",
                            translator.translateText("Metric") || "Metric",
                            ColumnWidthKind.Name,
                          )}
                        >
                          <span>{translator.translateText("Metric")}</span>
                        </ResizableHeaderCell>
                        <ResizableHeaderCell
                          scope="col"
                          className="px-3 py-2 text-left font-medium text-gray-500"
                          resize={metricColumns.getResize(
                            "sampledValues",
                            translator.translateText("Sampled values") ||
                              "Sampled values",
                            ColumnWidthKind.Text,
                          )}
                        >
                          <span>
                            {translator.translateText("Sampled values")}
                          </span>
                        </ResizableHeaderCell>
                        <ResizableHeaderCell
                          scope="col"
                          className="px-3 py-2 text-right font-medium text-gray-500"
                          resize={metricColumns.getResize(
                            "min",
                            translator.translateText("Min") || "Min",
                            ColumnWidthKind.Whole,
                          )}
                        >
                          <span>{translator.translateText("Min")}</span>
                        </ResizableHeaderCell>
                        <ResizableHeaderCell
                          scope="col"
                          className="px-3 py-2 text-right font-medium text-gray-500"
                          resize={metricColumns.getResize(
                            "max",
                            translator.translateText("Max") || "Max",
                            ColumnWidthKind.Whole,
                          )}
                        >
                          <span>{translator.translateText("Max")}</span>
                        </ResizableHeaderCell>
                        <ResizableHeaderCell
                          scope="col"
                          className="px-3 py-2 text-right font-medium text-gray-500"
                          resize={metricColumns.getResize(
                            "spans",
                            translator.translateText("Spans") || "Spans",
                            ColumnWidthKind.Whole,
                          )}
                        >
                          <span>{translator.translateText("Spans")}</span>
                        </ResizableHeaderCell>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-gray-100 bg-white">
                      {traceMetricSeries.map(
                        (series: TraceMetricSeries): ReactElement => {
                          const explorerUrl: URL | null = getMetricExplorerUrl(
                            series.name,
                          );
                          const sampledValues: string = series.points
                            .slice(-MAX_SAMPLED_METRIC_VALUES)
                            .map((point: TraceCorrelatedMetricItem): string => {
                              return formatTraceMetricValue(point.value);
                            })
                            .join(", ");
                          return (
                            <tr key={series.name}>
                              <td className="max-w-xs truncate px-3 py-2 font-mono text-gray-800">
                                {explorerUrl ? (
                                  <Link
                                    to={explorerUrl}
                                    openInNewTab={true}
                                    className="text-indigo-600 hover:text-indigo-700 hover:underline"
                                    title={translator.translateTemplate(
                                      "Open {{metric}} in the metric explorer over this trace's window",
                                      { metric: series.name },
                                    )}
                                    isTitleTranslated={true}
                                  >
                                    {series.name}
                                  </Link>
                                ) : (
                                  <span title={series.name}>{series.name}</span>
                                )}
                              </td>
                              <td className="px-3 py-2 font-mono text-gray-600">
                                {sampledValues}
                                {series.points.length >
                                  MAX_SAMPLED_METRIC_VALUES && (
                                  <span className="ml-1 text-gray-500">
                                    {translator.translateTemplate(
                                      "(of {{count}})",
                                      {
                                        count: translator.formatNumber(
                                          series.points.length,
                                        ),
                                      },
                                    )}
                                  </span>
                                )}
                              </td>
                              <td className="px-3 py-2 text-right font-mono tabular-nums text-gray-600">
                                {getValueOrQuietDash(
                                  formatTraceMetricValue(series.minValue),
                                )}
                              </td>
                              <td className="px-3 py-2 text-right font-mono tabular-nums text-gray-600">
                                {getValueOrQuietDash(
                                  formatTraceMetricValue(series.maxValue),
                                )}
                              </td>
                              <td className="px-3 py-2 text-right font-mono tabular-nums text-gray-600">
                                {formatReaderNumber(series.distinctSpanCount)}
                              </td>
                            </tr>
                          );
                        },
                      )}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </div>
        )}

        {shownSignalTab === "profile" && (
          <div data-testid="trace-profile">
            <p className="mb-3 text-xs text-gray-500">
              {translator.translatePlural(
                TRACE_PROFILE_SCOPE,
                profileSampleCount,
              )}
            </p>
            <TraceScopedFlamegraph traceId={traceId} />
          </div>
        )}
      </div>
    </section>
  );
};

export default TraceSignals;
