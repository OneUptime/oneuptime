import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import Span, {
  SpanEvent,
  SpanEventType,
  SpanKind,
  SpanStatus,
} from "Common/Models/AnalyticsModels/Span";
import Log from "Common/Models/AnalyticsModels/Log";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Service from "Common/Models/DatabaseModels/Service";
import Route from "Common/Types/API/Route";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import AttributesJSONView from "Common/UI/Components/AttributesJSON/AttributesJSONView";
import AttributesViewToggle from "Common/UI/Components/AttributesJSON/AttributesViewToggle";
import CopyAttributesAsJSONButton from "Common/UI/Components/AttributesJSON/CopyAttributesAsJSONButton";
import {
  AttributesView,
  useAttributesView,
} from "Common/UI/Components/AttributesJSON/AttributesJSONPreferences";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/UI/Components/Link/Link";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import SpanUtil from "../../Utils/SpanUtil";
import {
  SpanPanelLogQueryPlan,
  SpanPanelLogScope,
  buildExceptionsGroupRoute,
  buildSpanPanelLogQuery,
} from "../../Utils/TraceCorrelatedSignals";
import LlmSpanPanel from "./LlmSpanPanel";
import CompactStackTrace from "../Exceptions/CompactStackTrace";
import SpanPodExceptions from "./TraceDetail/SpanPodExceptions";
import SpanPodLogs from "./TraceDetail/SpanPodLogs";
import { getPodNameFromSpanAttributes } from "../../Utils/TracePodLogs";
import { resolveReplayMomentRouteForSession } from "../../Utils/RumSessionLookup";
import { makeSpanSignalId } from "../SessionReplay/Rail/ReplaySignalTypes";
import { ResolvedTelemetryEntity } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import { SpanEntityDisplay, getSpanEntityDisplay } from "./TracesEntityDisplay";
import {
  AttributeEntry,
  filterAttributeEntries,
  flattenSpanAttributes,
} from "../../Utils/TraceDetailPresentation";
import {
  SpanStatusPresentation,
  getSpanStatusPresentation,
} from "../../Utils/SpanStatusPresentation";
import { formatReaderNumber } from "Common/Types/DateLanguage";

export interface SpanDetailsPanelProps {
  span: Span;
  service?: Service | undefined;
  /*
   * The span's entity when it is not a loaded Service (a RUM application, a
   * host), resolved by the explorer. Its name and type label replace
   * "Service: unknown service".
   */
  entity?: ResolvedTelemetryEntity | undefined;
  // Base route to the span's full trace (without the spanId highlight query).
  traceRoute?: Route | undefined;
  // Adds an `attributes.<key>:<value>` chip to the parent explorer's filters.
  onFilterByAttribute?: ((key: string, value: string) => void) | undefined;
  // Excludes an `attributes.<key>:<value>` chip in the parent explorer's filters.
  onExcludeByAttribute?: ((key: string, value: string) => void) | undefined;
}

type PanelTabId = "details" | "logs" | "exceptions";

const LOG_FETCH_LIMIT: number = 200;
const ATTRIBUTE_FILTER_THRESHOLD: number = 8;

const SpanDetailsPanel: FunctionComponent<SpanDetailsPanelProps> = (
  props: SpanDetailsPanelProps,
): ReactElement => {
  const { span, service } = props;
  const translator: Translator = useTranslator();

  // The list row carries a light span; attributes/events come from a lazy fetch.
  const [fullSpan, setFullSpan] = useState<Span | null>(null);
  const [detailLoading, setDetailLoading] = useState<boolean>(false);

  const [activeTab, setActiveTab] = useState<PanelTabId>("details");
  const [attributeFilter, setAttributeFilter] = useState<string>("");

  // Logs / Exceptions tabs fetch lazily on first open (see effects below).
  const [relatedLogs, setRelatedLogs] = useState<Array<Log>>([]);
  const [logsScope, setLogsScope] = useState<SpanPanelLogScope | null>(null);
  const [logsLoading, setLogsLoading] = useState<boolean>(false);
  const [logsFetched, setLogsFetched] = useState<boolean>(false);
  const [exceptionInstances, setExceptionInstances] = useState<
    Array<ExceptionInstance>
  >([]);
  const [exceptionsLoading, setExceptionsLoading] = useState<boolean>(false);
  const [exceptionsFetched, setExceptionsFetched] = useState<boolean>(false);

  /*
   * Generation counters for the lazy tab fetches (same pattern as
   * TraceScopedFlamegraph's loadGenerationRef): each effect's cleanup bumps
   * its counter only when the tab/span actually changes or the panel
   * unmounts, so a stale response can never write state — and the effects'
   * own loading-state writes can never cancel the in-flight request.
   */
  const logsLoadGenerationRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const exceptionsLoadGenerationRef: React.MutableRefObject<number> =
    useRef<number>(0);

  const spanIdStr: string = span.spanId?.toString() || "";
  const traceIdStr: string = span.traceId?.toString() || "";
  /*
   * The RUM session this span ran in ("" on every span that predates the
   * recorder). The list row may not have selected it, so the lazily
   * fetched full span is the fallback source.
   */
  const sessionIdStr: string =
    span.sessionId?.toString() || fullSpan?.sessionId?.toString() || "";
  const spanStartUnixMs: number | null = span.startTime
    ? OneUptimeDate.fromString(span.startTime as unknown as string).getTime()
    : null;

  /*
   * "Watch session at this span": undefined while nothing is known or a
   * lookup is in flight, null when the session has no recording, a Route
   * once resolved. Resolved through the shared cached lookup, so the
   * application id costs one read per session for the whole page.
   */
  const [replayRoute, setReplayRoute] = useState<Route | null | undefined>(
    undefined,
  );

  useEffect(() => {
    setReplayRoute(undefined);

    if (!sessionIdStr) {
      return;
    }

    let cancelled: boolean = false;

    const resolve: () => Promise<void> = async (): Promise<void> => {
      try {
        const route: Route | undefined =
          await resolveReplayMomentRouteForSession({
            sessionId: sessionIdStr,
            ...(spanStartUnixMs !== null && Number.isFinite(spanStartUnixMs)
              ? { at: spanStartUnixMs }
              : {}),
            ...(spanIdStr ? { signal: makeSpanSignalId(spanIdStr) } : {}),
            rail: "traces",
          });

        if (!cancelled) {
          setReplayRoute(route || null);
        }
      } catch {
        /*
         * A failed lookup is left as "unknown" rather than "no recording":
         * the link is an aside here and must not assert an absence it did
         * not verify.
         */
        if (!cancelled) {
          setReplayRoute(undefined);
        }
      }
    };

    void resolve();

    return () => {
      cancelled = true;
    };
  }, [sessionIdStr, spanIdStr, spanStartUnixMs]);

  // Expanding a different row reuses the panel — reset the lazy tab state.
  useEffect(() => {
    setActiveTab("details");
    setAttributeFilter("");
    setRelatedLogs([]);
    setLogsScope(null);
    setLogsLoading(false);
    setLogsFetched(false);
    setExceptionInstances([]);
    setExceptionsLoading(false);
    setExceptionsFetched(false);
  }, [spanIdStr]);

  useEffect(() => {
    let cancelled: boolean = false;

    const loadDetail: () => Promise<void> = async (): Promise<void> => {
      if (!spanIdStr) {
        return;
      }
      setDetailLoading(true);
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<Span> = await AnalyticsModelAPI.getList<Span>({
          modelType: Span,
          query: {
            ...(projectId ? { projectId } : {}),
            spanId: spanIdStr,
          },
          limit: 1,
          skip: 0,
          select: {
            attributes: true,
            events: true,
            statusMessage: true,
            /* The list row is light; the replay link needs the session id. */
            sessionId: true,
            /*
             * And the Logs tab the span's pod and exact times: an eBPF span's
             * logs are read by pod and time (SpanPodLogs).
             */
            k8sPodEntityKey: true,
            startTimeUnixNano: true,
            endTimeUnixNano: true,
          } as Select<Span>,
          sort: {},
          requestOptions: {},
        });
        if (!cancelled) {
          setFullSpan(result.data[0] || null);
        }
      } catch {
        if (!cancelled) {
          setFullSpan(null);
        }
      } finally {
        if (!cancelled) {
          setDetailLoading(false);
        }
      }
    };

    void loadDetail();

    return () => {
      cancelled = true;
    };
  }, [spanIdStr]);

  /*
   * Logs tab: fetched on first open only. The query prefers the tight
   * span-scoped read; when that yields nothing (span-tagged logs are the
   * exception, not the rule) it widens to the whole trace so the tab still
   * shows the surrounding request context.
   */
  useEffect(() => {
    if (activeTab !== "logs" || logsFetched) {
      return;
    }

    logsLoadGenerationRef.current += 1;
    const generation: number = logsLoadGenerationRef.current;

    const loadLogs: () => Promise<void> = async (): Promise<void> => {
      const plan: SpanPanelLogQueryPlan | null = buildSpanPanelLogQuery({
        spanId: spanIdStr,
        traceId: traceIdStr,
      });

      if (!plan) {
        setLogsFetched(true);
        return;
      }

      setLogsLoading(true);

      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        const fetchByPlan: (
          fetchPlan: SpanPanelLogQueryPlan,
        ) => Promise<Array<Log>> = async (
          fetchPlan: SpanPanelLogQueryPlan,
        ): Promise<Array<Log>> => {
          const result: ListResult<Log> = await AnalyticsModelAPI.getList<Log>({
            modelType: Log,
            query: {
              ...(projectId ? { projectId } : {}),
              ...fetchPlan.query,
            } as Query<Log>,
            limit: LOG_FETCH_LIMIT,
            skip: 0,
            select: {
              time: true,
              severityText: true,
              body: true,
              spanId: true,
              traceId: true,
            } as Select<Log>,
            sort: { time: SortOrder.Ascending } as Record<string, SortOrder>,
            requestOptions: {},
          });
          return result.data;
        };

        let rows: Array<Log> = await fetchByPlan(plan);
        let scope: SpanPanelLogScope = plan.scope;

        if (rows.length === 0 && plan.scope === "span" && traceIdStr) {
          const fallbackPlan: SpanPanelLogQueryPlan | null =
            buildSpanPanelLogQuery({ traceId: traceIdStr });
          if (fallbackPlan) {
            rows = await fetchByPlan(fallbackPlan);
            scope = fallbackPlan.scope;
          }
        }

        if (generation === logsLoadGenerationRef.current) {
          setRelatedLogs(rows);
          setLogsScope(scope);
        }
      } catch {
        if (generation === logsLoadGenerationRef.current) {
          setRelatedLogs([]);
          setLogsScope(null);
        }
      } finally {
        if (generation === logsLoadGenerationRef.current) {
          setLogsLoading(false);
          setLogsFetched(true);
        }
      }
    };

    void loadLogs();

    return () => {
      // Invalidate in-flight responses when the tab/span changes or on unmount.
      logsLoadGenerationRef.current += 1;
    };
  }, [activeTab, logsFetched, spanIdStr, traceIdStr]);

  // Exceptions tab: the same span-scoped ExceptionInstance read TraceSpanPanel runs.
  useEffect(() => {
    if (activeTab !== "exceptions" || exceptionsFetched) {
      return;
    }

    exceptionsLoadGenerationRef.current += 1;
    const generation: number = exceptionsLoadGenerationRef.current;

    const loadExceptions: () => Promise<void> = async (): Promise<void> => {
      if (!spanIdStr) {
        setExceptionsFetched(true);
        return;
      }

      setExceptionsLoading(true);

      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<ExceptionInstance> =
          await AnalyticsModelAPI.getList<ExceptionInstance>({
            modelType: ExceptionInstance,
            query: {
              ...(projectId ? { projectId } : {}),
              spanId: spanIdStr,
            } as Query<ExceptionInstance>,
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              message: true,
              exceptionType: true,
              stackTrace: true,
              fingerprint: true,
              attributes: true,
              time: true,
              timeUnixNano: true,
            } as Select<ExceptionInstance>,
            sort: { time: SortOrder.Descending } as Record<string, SortOrder>,
            requestOptions: {},
          });

        if (generation === exceptionsLoadGenerationRef.current) {
          setExceptionInstances(result.data);
        }
      } catch {
        if (generation === exceptionsLoadGenerationRef.current) {
          setExceptionInstances([]);
        }
      } finally {
        if (generation === exceptionsLoadGenerationRef.current) {
          setExceptionsLoading(false);
          setExceptionsFetched(true);
        }
      }
    };

    void loadExceptions();

    return () => {
      // Invalidate in-flight responses when the tab/span changes or on unmount.
      exceptionsLoadGenerationRef.current += 1;
    };
  }, [activeTab, exceptionsFetched, spanIdStr]);

  const durationNano: number = Number(span.durationUnixNano || 0);
  const divisibilityFactor: ReturnType<typeof SpanUtil.getDivisibilityFactor> =
    SpanUtil.getDivisibilityFactor(durationNano);
  const durationLabel: string = SpanUtil.getSpanDurationAsString({
    divisibilityFactor,
    spanDurationInUnixNano: durationNano,
  });

  const entityDisplay: SpanEntityDisplay = getSpanEntityDisplay({
    service,
    entity: props.entity,
    translator,
  });
  const serviceName: string = entityDisplay.name;
  const serviceColor: string = entityDisplay.color || "#64748b";

  const status: SpanStatusPresentation = getSpanStatusPresentation(
    span.statusCode,
  );
  const isError: boolean = status.status === SpanStatus.Error;

  const startTimeDate: Date | null = span.startTime
    ? OneUptimeDate.fromString(span.startTime as unknown as string)
    : null;
  const endTimeDate: Date | null = span.endTime
    ? OneUptimeDate.fromString(span.endTime as unknown as string)
    : null;

  const kindLabel: string = SpanUtil.getSpanKindFriendlyName(
    (span.kind as SpanKind) ?? SpanKind.Internal,
    translator,
  );

  const statusMessage: string =
    (fullSpan?.statusMessage as unknown as string) ||
    (span.statusMessage as unknown as string) ||
    "";

  const attributeEntries: Array<AttributeEntry> = useMemo(() => {
    return flattenSpanAttributes(
      fullSpan?.attributes as JSONObject | undefined,
    );
  }, [fullSpan]);

  const filteredAttributeEntries: Array<AttributeEntry> = useMemo(() => {
    return filterAttributeEntries(attributeEntries, attributeFilter);
  }, [attributeEntries, attributeFilter]);

  const [attributesView, setAttributesView] = useAttributesView();

  // Exception events surfaced inline so error spans explain themselves.
  const exceptionMessages: Array<string> = useMemo(() => {
    const events: Array<SpanEvent> | undefined = fullSpan?.events;
    if (!events || events.length === 0) {
      return [];
    }
    return events
      .filter((event: SpanEvent): boolean => {
        return event.name === SpanEventType.Exception.toLowerCase();
      })
      .map((event: SpanEvent): string => {
        const attrs: JSONObject = (event.attributes as JSONObject) || {};
        return (
          attrs["exception.message"]?.toString() ||
          attrs["exception.type"]?.toString() ||
          translator.translateTerm("Exception")
        );
      });
  }, [fullSpan, translator.language]);

  /*
   * Recording an exception does not change a span's status, so an Unset span
   * can carry exceptions. Name the status plainly then: "no error" would
   * contradict the exceptions listed under it. The list row's hasException
   * answers before the full span loads (and if that fetch fails).
   */
  const hasExceptions: boolean =
    span.hasException === true || exceptionMessages.length > 0;
  const statusLabel: string = translator.translateTerm(
    hasExceptions ? status.label : status.displayLabel,
  );

  // Route to the full trace, highlighting this span via `?spanId=`.
  const fullTraceRoute: Route | undefined = useMemo(() => {
    if (!props.traceRoute) {
      return undefined;
    }
    const route: Route = new Route(props.traceRoute.toString());
    if (spanIdStr) {
      route.addQueryParams({ spanId: spanIdStr });
    }
    return route;
  }, [props.traceRoute, spanIdStr]);

  // Same trace/span link builders the logs product uses for its rows.
  const getLogRowRoute: (log: Log) => Route | undefined = (
    log: Log,
  ): Route | undefined => {
    const logTraceId: string | undefined = log.traceId?.toString();
    const logSpanId: string | undefined = log.spanId?.toString();

    if (!logTraceId) {
      return fullTraceRoute;
    }

    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.TRACE_VIEW]!,
      {
        modelId: logTraceId,
      },
    );

    if (!logSpanId) {
      return route;
    }

    const routeWithQuery: Route = new Route(route.toString());
    routeWithQuery.addQueryParams({ spanId: logSpanId });
    return routeWithQuery;
  };

  const getExceptionGroupRoute: (
    exception: ExceptionInstance,
  ) => Route | null = (exception: ExceptionInstance): Route | null => {
    if (!exception.fingerprint) {
      return null;
    }

    return buildExceptionsGroupRoute({
      exceptionsListRoute: RouteUtil.populateRouteParams(
        RouteMap[PageMap.EXCEPTIONS_UNRESOLVED]!,
      ),
      fingerprint: exception.fingerprint.toString(),
    });
  };

  const panelTabs: Array<{
    id: PanelTabId;
    label: string;
    count: number | null;
  }> = [
    { id: "details", label: "Details", count: null },
    {
      id: "logs",
      label: "Logs",
      count: logsFetched ? relatedLogs.length : null,
    },
    {
      id: "exceptions",
      label: "Exceptions",
      count: exceptionsFetched ? exceptionInstances.length : null,
    },
  ];

  /*
   * What the span's pod wrote meanwhile, read by pod and time: all an eBPF
   * span has, as its logs carry no trace context. Known once the full span
   * is in - the list row carries neither the pod nor the exact times - and
   * drawn once the tab's own reads have answered, which decide whether it
   * opens on its own.
   */
  const podEntityKey: string =
    fullSpan?.k8sPodEntityKey?.toString().trim() || "";
  const podStartTimeUnixNano: number = Number(fullSpan?.startTimeUnixNano);
  const podEndTimeUnixNano: number = Number(fullSpan?.endTimeUnixNano);
  const podLogsElement: ReactElement | null =
    logsFetched &&
    podEntityKey &&
    Number.isFinite(podStartTimeUnixNano) &&
    podStartTimeUnixNano > 0 ? (
      <SpanPodLogs
        key={spanIdStr}
        podEntityKey={podEntityKey}
        podName={getPodNameFromSpanAttributes(
          fullSpan?.attributes as JSONObject | undefined,
        )}
        startTimeUnixNano={podStartTimeUnixNano}
        endTimeUnixNano={
          Number.isFinite(podEndTimeUnixNano)
            ? podEndTimeUnixNano
            : podStartTimeUnixNano
        }
        hasLinkedLogs={relatedLogs.length > 0}
      />
    ) : null;

  // And what it raised meanwhile, by the same rule, under the Exceptions tab.
  const podExceptionsElement: ReactElement | null =
    exceptionsFetched &&
    podEntityKey &&
    Number.isFinite(podStartTimeUnixNano) &&
    podStartTimeUnixNano > 0 ? (
      <SpanPodExceptions
        key={spanIdStr}
        podEntityKey={podEntityKey}
        podName={getPodNameFromSpanAttributes(
          fullSpan?.attributes as JSONObject | undefined,
        )}
        startTimeUnixNano={podStartTimeUnixNano}
        endTimeUnixNano={
          Number.isFinite(podEndTimeUnixNano)
            ? podEndTimeUnixNano
            : podStartTimeUnixNano
        }
        hasLinkedExceptions={exceptionInstances.length > 0}
      />
    ) : null;

  const surfaceCardClass: string = "border-gray-200 bg-gray-50";
  const sectionHeaderClass: string =
    "text-[11px] uppercase tracking-wide text-gray-500";

  const overviewRows: Array<{ label: string; value: ReactElement | string }> = [
    { label: entityDisplay.typeLabel, value: serviceName },
    { label: "Status", value: statusLabel },
    { label: "Duration", value: durationLabel },
    { label: "Span Kind", value: kindLabel },
    ...(startTimeDate
      ? [
          {
            label: "Start Time",
            value:
              OneUptimeDate.getDateAsUserFriendlyFormattedString(startTimeDate),
          },
        ]
      : []),
    ...(endTimeDate
      ? [
          {
            label: "End Time",
            value:
              OneUptimeDate.getDateAsUserFriendlyFormattedString(endTimeDate),
          },
        ]
      : []),
  ];

  return (
    <div className="border-b border-gray-100 bg-gray-50/60 px-5 py-4">
      <div className="rounded-lg border border-gray-200 bg-white p-5 shadow-sm">
        {/* Header */}
        <div className="flex flex-col gap-4 border-b border-gray-200 pb-4 lg:flex-row lg:items-start lg:justify-between">
          <div className="flex flex-1 items-start gap-3">
            <span
              className="mt-1 h-3 w-3 flex-none rounded-full border border-gray-200"
              style={{ backgroundColor: serviceColor }}
              aria-hidden="true"
            />
            <div className="min-w-0 space-y-2">
              <div className="flex flex-wrap items-center gap-3">
                <h3 className="truncate font-mono text-base font-semibold text-gray-900">
                  {span.name || translator.translateText("(unnamed span)")}
                </h3>
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-xs font-semibold ${status.pillClassName}`}
                  title={translator.translateText(status.description)}
                  data-testid="span-details-status"
                >
                  <span
                    className="inline-block h-1.5 w-1.5 rounded-full"
                    style={{ backgroundColor: status.color }}
                    aria-hidden="true"
                  />
                  {statusLabel}
                </span>
              </div>
              <div className="font-mono text-xs text-gray-500">
                {serviceName} · {durationLabel}
              </div>
            </div>
          </div>

          <div className="flex flex-none flex-wrap items-center gap-2">
            {replayRoute && (
              <span data-testid="span-replay-link">
                <Link
                  to={replayRoute}
                  openInNewTab={false}
                  className="inline-flex flex-none items-center gap-1.5 rounded-md border border-gray-200 bg-white px-3 py-1.5 text-xs font-semibold text-gray-700 transition-colors hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700"
                  title="Open the session recording one second before this span started, with the span selected in the traces rail"
                >
                  <Icon icon={IconProp.Film} className="h-3.5 w-3.5" />
                  {translator.translateText("Watch session at this span")}
                </Link>
              </span>
            )}
            {sessionIdStr && replayRoute === null && (
              <span
                className="text-xs text-gray-500"
                data-testid="span-replay-missing"
                title={translator.translateTemplate(
                  "Session {{sessionId}} carried this span, but no recording of it was uploaded (sampled out, consent withheld, or not yet received).",
                  { sessionId: sessionIdStr },
                )}
              >
                {translator.translateTemplate(
                  "No recording of session {{sessionId}}…",
                  { sessionId: sessionIdStr.slice(0, 8) },
                )}
              </span>
            )}
            {fullTraceRoute && (
              <Link
                to={fullTraceRoute}
                openInNewTab={false}
                className="inline-flex flex-none items-center gap-1.5 rounded-md border border-indigo-200 bg-indigo-50 px-3 py-1.5 text-xs font-semibold text-indigo-700 transition-colors hover:border-indigo-300 hover:bg-indigo-100"
                title="Open this span in the full trace viewer"
              >
                {translator.translateText("See full trace")}
                <Icon icon={IconProp.ArrowRight} className="h-3.5 w-3.5" />
              </Link>
            )}
          </div>
        </div>

        {/* Correlated-signal tabs — Logs / Exceptions fetch on first open. */}
        <div className="mt-4 flex w-fit items-center space-x-1 rounded-lg bg-gray-100 p-0.5">
          {panelTabs.map(
            (tab: {
              id: PanelTabId;
              label: string;
              count: number | null;
            }): ReactElement => {
              return (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => {
                    setActiveTab(tab.id);
                  }}
                  className={`flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-all ${
                    activeTab === tab.id
                      ? "bg-white text-gray-800 shadow-sm"
                      : "text-gray-500 hover:text-gray-700"
                  }`}
                >
                  <span>{translator.translateText(tab.label)}</span>
                  {tab.count !== null && (
                    <span className="rounded bg-gray-100 px-1 text-xs font-semibold text-gray-500">
                      {formatReaderNumber(tab.count)}
                    </span>
                  )}
                </button>
              );
            },
          )}
        </div>

        {activeTab === "logs" && (
          <div className="mt-4">
            {logsLoading ? (
              <div className="flex h-24 items-center justify-center">
                <TableSkeleton rows={3} hasHeader={false} />
              </div>
            ) : relatedLogs.length === 0 && podLogsElement ? (
              podLogsElement
            ) : relatedLogs.length === 0 ? (
              <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-6 text-center text-xs text-gray-500">
                {translator.translateText(
                  "No logs found for this span or its trace.",
                )}
              </div>
            ) : (
              <div className="space-y-2">
                {logsScope === "trace" && spanIdStr && (
                  <div className="text-xs text-gray-500">
                    {translator.translateText(
                      "No logs are tagged with this span — showing logs from the whole trace.",
                    )}
                  </div>
                )}
                <ul className="max-h-80 space-y-1 overflow-auto">
                  {relatedLogs.map((log: Log, index: number): ReactElement => {
                    const severity: string =
                      (log.severityText as unknown as string) ||
                      translator.translateTerm("info");
                    const body: string = (log.body as unknown as string) || "";
                    const logTimeDate: Date | null = log.time
                      ? OneUptimeDate.fromString(log.time as unknown as string)
                      : null;
                    const logRoute: Route | undefined = getLogRowRoute(log);
                    const rowKey: string = `${
                      log.spanId?.toString() || "log"
                    }-${index}`;
                    const row: ReactElement = (
                      <div className="flex items-start gap-2 rounded-md border border-gray-100 bg-white px-2 py-1.5 font-mono text-[11px] hover:bg-gray-50">
                        <span className="w-16 flex-none truncate text-gray-500">
                          {severity}
                        </span>
                        <span
                          className="min-w-0 flex-1 truncate text-gray-700"
                          title={body}
                        >
                          {body}
                        </span>
                        {logTimeDate && (
                          <span className="flex-none text-gray-500">
                            {OneUptimeDate.getDateAsUserFriendlyFormattedString(
                              logTimeDate,
                            )}
                          </span>
                        )}
                      </div>
                    );
                    return (
                      <li key={rowKey}>
                        {logRoute ? (
                          <Link
                            to={logRoute}
                            openInNewTab={false}
                            className="block"
                          >
                            {row}
                          </Link>
                        ) : (
                          row
                        )}
                      </li>
                    );
                  })}
                </ul>
                {podLogsElement && <div className="pt-2">{podLogsElement}</div>}
              </div>
            )}
          </div>
        )}

        {activeTab === "exceptions" && (
          <div className="mt-4">
            {exceptionsLoading ? (
              <div className="flex h-24 items-center justify-center">
                <TableSkeleton rows={3} hasHeader={false} />
              </div>
            ) : exceptionInstances.length === 0 && podExceptionsElement ? (
              podExceptionsElement
            ) : exceptionInstances.length === 0 ? (
              <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-6 text-center text-xs text-gray-500">
                {translator.translateText(
                  "No exceptions were recorded on this span.",
                )}
              </div>
            ) : (
              <div className="space-y-2">
                <ul className="space-y-2">
                  {exceptionInstances.map(
                    (
                      exception: ExceptionInstance,
                      index: number,
                    ): ReactElement => {
                      const message: string =
                        exception.message ||
                        exception.exceptionType ||
                        translator.translateTerm("Exception");
                      const groupRoute: Route | null =
                        getExceptionGroupRoute(exception);
                      const exceptionTimeDate: Date | null = exception.time
                        ? OneUptimeDate.fromString(
                            exception.time as unknown as string,
                          )
                        : null;
                      return (
                        <li
                          key={index}
                          className="rounded-lg border border-red-100 bg-red-50 px-3 py-2"
                        >
                          <div className="flex items-start justify-between gap-3">
                            <div className="min-w-0 flex-1">
                              {fullTraceRoute ? (
                                <Link
                                  to={fullTraceRoute}
                                  openInNewTab={false}
                                  className="block truncate font-mono text-[12px] font-medium text-red-700 hover:underline"
                                  title={message}
                                  isTitleTranslated={true}
                                >
                                  {message}
                                </Link>
                              ) : (
                                <span
                                  className="block truncate font-mono text-[12px] font-medium text-red-700"
                                  title={message}
                                >
                                  {message}
                                </span>
                              )}
                              <div className="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-red-700">
                                {exception.exceptionType && (
                                  <span className="font-mono">
                                    {exception.exceptionType}
                                  </span>
                                )}
                                {exceptionTimeDate && (
                                  <span>
                                    {OneUptimeDate.getDateAsUserFriendlyFormattedString(
                                      exceptionTimeDate,
                                    )}
                                  </span>
                                )}
                              </div>
                            </div>
                            {groupRoute && (
                              <Link
                                to={groupRoute}
                                openInNewTab={true}
                                className="flex-none text-xs font-semibold text-red-600 hover:text-red-700 hover:underline"
                              >
                                {translator.translateText(
                                  "View exception group",
                                )}
                              </Link>
                            )}
                          </div>
                          {exception.stackTrace && (
                            <CompactStackTrace
                              stackTrace={exception.stackTrace}
                            />
                          )}
                        </li>
                      );
                    },
                  )}
                </ul>
                {podExceptionsElement && (
                  <div className="pt-2">{podExceptionsElement}</div>
                )}
              </div>
            )}
          </div>
        )}

        {activeTab === "details" && (
          <div className="mt-4 space-y-5 text-sm text-gray-700">
            {/* Overview */}
            <section className="space-y-3">
              <header className={sectionHeaderClass}>
                {translator.translateText("Overview")}
              </header>
              <dl
                className={`divide-y divide-gray-200 rounded-lg border ${surfaceCardClass} text-xs`}
              >
                {overviewRows.map(
                  (row: {
                    label: string;
                    value: ReactElement | string;
                  }): ReactElement => {
                    return (
                      <div
                        key={row.label}
                        className="flex items-center justify-between gap-4 px-3 py-2"
                      >
                        <dt className="text-gray-500">
                          {translator.translateText(row.label)}
                        </dt>
                        <dd className="truncate text-right font-medium text-gray-800">
                          {row.value}
                        </dd>
                      </div>
                    );
                  },
                )}
              </dl>
            </section>

            {/* IDs */}
            <section className="grid gap-4 md:grid-cols-2">
              {traceIdStr && (
                <div className={`rounded-lg border ${surfaceCardClass} p-4`}>
                  <div className="mb-2 flex items-center justify-between">
                    <span className={sectionHeaderClass}>
                      {translator.translateText("Trace ID")}
                    </span>
                    <CopyTextButton
                      textToBeCopied={traceIdStr}
                      size="xs"
                      variant="ghost"
                      iconOnly={true}
                      title="Copy trace id"
                    />
                  </div>
                  <span
                    className="block max-w-full truncate font-mono text-xs text-gray-700"
                    title={traceIdStr}
                  >
                    {traceIdStr}
                  </span>
                </div>
              )}

              {spanIdStr && (
                <div className={`rounded-lg border ${surfaceCardClass} p-4`}>
                  <div className="mb-2 flex items-center justify-between">
                    <span className={sectionHeaderClass}>
                      {translator.translateText("Span ID")}
                    </span>
                    <CopyTextButton
                      textToBeCopied={spanIdStr}
                      size="xs"
                      variant="ghost"
                      iconOnly={true}
                      title="Copy span id"
                    />
                  </div>
                  <span
                    className="block max-w-full truncate font-mono text-xs text-gray-700"
                    title={spanIdStr}
                  >
                    {spanIdStr}
                  </span>
                </div>
              )}
            </section>

            {/*
             * Status message. Red only for an Error span: ingest keeps the
             * message whatever the status, and a red box under a green
             * status would read as a failure that did not happen.
             */}
            {statusMessage && (
              <section className="space-y-3">
                <header className={sectionHeaderClass}>
                  {translator.translateText("Status Message")}
                </header>
                <div
                  data-testid="span-details-status-message"
                  className={`rounded-lg border p-4 font-mono text-[13px] leading-6 ${
                    isError
                      ? "border-red-100 bg-red-50 text-red-700"
                      : "border-gray-200 bg-gray-50 text-gray-700"
                  }`}
                >
                  {statusMessage}
                </div>
              </section>
            )}

            {/* Exceptions */}
            {exceptionMessages.length > 0 && (
              <section className="space-y-3">
                <header className={sectionHeaderClass}>
                  {translator.translateTemplate("Exceptions ({{count}})", {
                    count: translator.formatNumber(exceptionMessages.length),
                  })}
                </header>
                <ul className="space-y-2">
                  {exceptionMessages.map(
                    (message: string, index: number): ReactElement => {
                      return (
                        <li
                          key={index}
                          className="rounded-lg border border-red-100 bg-red-50 px-3 py-2 font-mono text-[12px] text-red-700"
                        >
                          {message}
                        </li>
                      );
                    },
                  )}
                </ul>
              </section>
            )}

            {/* AI / LLM call (only renders for gen_ai.* spans) */}
            <LlmSpanPanel
              attributes={fullSpan?.attributes as JSONObject | undefined}
              events={fullSpan?.events}
              durationLabel={durationLabel}
              traceId={traceIdStr}
              spanId={spanIdStr}
              startTimeUnixNano={
                fullSpan?.startTimeUnixNano ?? span.startTimeUnixNano
              }
              endTimeUnixNano={
                fullSpan?.endTimeUnixNano ?? span.endTimeUnixNano
              }
            />

            {/* Attributes */}
            <section className="space-y-3">
              <header className="flex flex-wrap items-center justify-between gap-2">
                <span
                  className={`flex items-center gap-1.5 ${sectionHeaderClass}`}
                >
                  {translator.translateText("Attributes")}
                  {attributeEntries.length > 0 && (
                    <span className="rounded-full bg-gray-100 px-1.5 py-px text-xs font-medium normal-case tracking-normal tabular-nums text-gray-500">
                      {formatReaderNumber(attributeEntries.length)}
                    </span>
                  )}
                </span>
                {attributeEntries.length > 0 && (
                  <div className="flex items-center gap-1.5">
                    <AttributesViewToggle
                      value={attributesView}
                      onChange={(view: AttributesView) => {
                        setAttributesView(view);
                      }}
                      dataTestId="span-attributes-view-toggle"
                    />
                    <CopyAttributesAsJSONButton
                      attributes={fullSpan?.attributes}
                      dataTestId="span-attributes-copy-json"
                    />
                  </div>
                )}
              </header>

              {attributesView === "list" &&
                attributeEntries.length > ATTRIBUTE_FILTER_THRESHOLD && (
                  <div className="group relative">
                    <span
                      aria-hidden="true"
                      className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-2.5 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
                    >
                      <Icon icon={IconProp.Search} className="h-3.5 w-3.5" />
                    </span>
                    <input
                      data-unsaved-changes-ignore
                      data-testid="span-attributes-filter-input"
                      type="search"
                      value={attributeFilter}
                      placeholder={translator.translatePlural(
                        {
                          one: "Filter {{count}} attribute",
                          other: "Filter {{count}} attributes",
                        },
                        attributeEntries.length,
                      )}
                      aria-label={translator.translateText("Filter attributes")}
                      className="w-full rounded-md border border-gray-200 bg-white py-1.5 ps-8 pe-2.5 text-xs text-gray-800 placeholder-gray-400 transition-colors focus:border-indigo-400 focus:outline-none focus:ring-1 focus:ring-indigo-400"
                      onChange={(
                        event: React.ChangeEvent<HTMLInputElement>,
                      ) => {
                        setAttributeFilter(event.target.value);
                      }}
                    />
                  </div>
                )}

              {detailLoading && attributeEntries.length === 0 ? (
                <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-6 text-center text-xs text-gray-500">
                  {translator.translateText("Loading attributes…")}
                </div>
              ) : attributeEntries.length === 0 ? (
                <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-6 text-center text-xs text-gray-500">
                  {translator.translateText("No attributes on this span.")}
                </div>
              ) : attributesView === "json" ? (
                <AttributesJSONView
                  attributes={fullSpan?.attributes}
                  dataTestId="span-attributes-json"
                />
              ) : filteredAttributeEntries.length === 0 ? (
                <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-6 text-center text-xs text-gray-500">
                  {translator.translateText("No attributes match this filter.")}
                </div>
              ) : (
                <div
                  className={`max-h-80 overflow-auto rounded-lg border ${surfaceCardClass}`}
                >
                  <ul className="divide-y divide-gray-200">
                    {filteredAttributeEntries.map(
                      (entry: AttributeEntry): ReactElement => {
                        return (
                          <li
                            key={entry.key}
                            className="group flex items-start gap-3 px-3 py-2 hover:bg-white"
                          >
                            <span
                              className="w-56 flex-none truncate font-mono text-[12px] text-gray-500"
                              title={entry.key}
                            >
                              {entry.key}
                            </span>
                            <span
                              className="min-w-0 flex-1 break-all font-mono text-[12px] text-gray-800"
                              title={entry.value}
                            >
                              {entry.value || (
                                <span className="italic text-gray-500">
                                  {translator.translateText("empty")}
                                </span>
                              )}
                            </span>
                            <div className="flex flex-none items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
                              {props.onFilterByAttribute && entry.value && (
                                <button
                                  type="button"
                                  className="rounded p-1 text-gray-500 hover:bg-indigo-50 hover:text-indigo-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                                  title={translator.translateTemplate(
                                    "Filter by {{key}}: {{value}}",
                                    { key: entry.key, value: entry.value },
                                  )}
                                  aria-label={translator.translateTemplate(
                                    "Filter by {{key}}: {{value}}",
                                    { key: entry.key, value: entry.value },
                                  )}
                                  onClick={() => {
                                    props.onFilterByAttribute!(
                                      entry.key,
                                      entry.value,
                                    );
                                  }}
                                >
                                  <Icon
                                    icon={IconProp.PlusCircle}
                                    className="h-3.5 w-3.5"
                                  />
                                </button>
                              )}
                              {props.onExcludeByAttribute && entry.value && (
                                <button
                                  type="button"
                                  className="rounded p-1 text-gray-500 hover:bg-red-50 hover:text-red-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-red-500"
                                  title={translator.translateTemplate(
                                    "Exclude {{key}}: {{value}}",
                                    { key: entry.key, value: entry.value },
                                  )}
                                  aria-label={translator.translateTemplate(
                                    "Exclude {{key}}: {{value}}",
                                    { key: entry.key, value: entry.value },
                                  )}
                                  onClick={() => {
                                    props.onExcludeByAttribute!(
                                      entry.key,
                                      entry.value,
                                    );
                                  }}
                                >
                                  <Icon
                                    icon={IconProp.MinusCircle}
                                    className="h-3.5 w-3.5"
                                  />
                                </button>
                              )}
                              <CopyTextButton
                                textToBeCopied={entry.value}
                                size="xs"
                                variant="ghost"
                                iconOnly={true}
                                title={translator.translateTemplate(
                                  "Copy {{key}}",
                                  { key: entry.key },
                                )}
                              />
                            </div>
                          </li>
                        );
                      },
                    )}
                  </ul>
                </div>
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  );
};

export default SpanDetailsPanel;
