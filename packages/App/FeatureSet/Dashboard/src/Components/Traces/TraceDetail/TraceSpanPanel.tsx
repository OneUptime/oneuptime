import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Log from "Common/Models/AnalyticsModels/Log";
import Span, { SpanLink } from "Common/Models/AnalyticsModels/Span";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SpanSelfTime } from "Common/Utils/Traces/CriticalPath";
import { APP_API_URL } from "Common/UI/Config";
import CopyTextButton from "Common/UI/Components/CopyTextButton/CopyTextButton";
import AttributesJSONView from "Common/UI/Components/AttributesJSON/AttributesJSONView";
import AttributesViewToggle from "Common/UI/Components/AttributesJSON/AttributesViewToggle";
import CopyAttributesAsJSONButton from "Common/UI/Components/AttributesJSON/CopyAttributesAsJSONButton";
import {
  AttributesView,
  useAttributesView,
} from "Common/UI/Components/AttributesJSON/AttributesJSONPreferences";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import API from "Common/UI/Utils/API/API";
import AnalyticsModelAPI, {
  ListResult,
} from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import LlmSpanDisplayUtil from "../../../Utils/LlmSpanDisplay";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { resolveReplayMomentRouteForSession } from "../../../Utils/RumSessionLookup";
import SpanUtil from "../../../Utils/SpanUtil";
import { isEntrySpan } from "Common/Utils/Telemetry/EntrySpan";
import { TraceSpanType } from "Common/Types/Telemetry/TraceSpanType";
import {
  ProfilePresenceGate,
  buildExceptionsGroupRoute,
  buildTraceFlamegraphRequest,
  describeSpanProfileScope,
  getProfilePresenceGate,
} from "../../../Utils/TraceCorrelatedSignals";
import {
  ATTRIBUTE_COUNT,
  AttributeEntry,
  EXCEPTION_COUNT,
  SpanEventRow,
  SpanTiming,
  TraceServiceInfo,
  UNKNOWN_SERVICE_NAME,
  buildAttributeSearchQuery,
  buildSpanEventRows,
  buildSpanShareUrl,
  filterAttributeEntries,
  flattenSpanAttributes,
  formatDurationNano,
  formatOffsetNano,
  formatPercent,
  getLogSeverityClassName,
  getSpanTiming,
} from "../../../Utils/TraceDetailPresentation";
import { getPodNameFromSpanAttributes } from "../../../Utils/TracePodLogs";
import {
  TraceInfrastructureCues,
  TraceInfrastructureKind,
  TraceInfrastructureLink,
  TraceInfrastructureResolution,
  extractInfrastructureCuesFromAttributes,
  resolveTraceOwningInfrastructure,
} from "../../../Utils/TraceOwningInfrastructure";
import { SpanSubtreeIds, WaterfallSpan } from "../../../Utils/TraceWaterfall";
import { makeSpanSignalId } from "../../SessionReplay/Rail/ReplaySignalTypes";
import LlmSpanPanel from "../LlmSpanPanel";
import TraceScopedFlamegraph from "../TraceScopedFlamegraph";
import SpanPodExceptions from "./SpanPodExceptions";
import SpanPodLogs from "./SpanPodLogs";
import { getReaderNumberLocale } from "Common/Types/DateLanguage";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import { getTraceServiceRoute } from "../../../Utils/TelemetryEntityRoute";

export interface ComponentProps {
  traceId: string;
  span: WaterfallSpan;
  service: TraceServiceInfo;
  parentSpan: WaterfallSpan | null;
  parentService: TraceServiceInfo | null;
  childCount: number;
  /*
   * This span and the spans under it. The Profile tab covers them all:
   * profilers often link a request's samples to a child span instead.
   */
  subtree: SpanSubtreeIds;
  selfTime: SpanSelfTime | undefined;
  traceStartUnixNano: number;
  traceDurationUnixNano: number;
  isOnCriticalPath: boolean;
  onClose: () => void;
  onSelectSpan: (spanId: string) => void;
  onZoomToSpan: () => void;
}

type PanelTab =
  | "attributes"
  | "events"
  | "logs"
  | "exceptions"
  | "links"
  | "profile"
  | "ai";

const LOG_LIMIT: number = 200;
const EXCEPTION_LIMIT: number = 50;
const ATTRIBUTE_FILTER_THRESHOLD: number = 8;

const OPEN_INFRA_LABELS: Readonly<Record<TraceInfrastructureKind, string>> = {
  pod: translationKey("Open Kubernetes Pod"),
  host: translationKey("Open Host"),
  database: translationKey("Open Database"),
};

/*
 * Everything about one span, docked beside the waterfall: timing against the
 * trace, its place in the tree, and tabs for attributes, events, logs,
 * exceptions, links, profile samples and LLM details. The light waterfall row
 * renders the header at once; the full span and every tab load lazily.
 */
const TraceSpanPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { span } = props;
  const spanId: string = span.spanId;
  const translator: Translator = useTranslator();

  const [fullSpan, setFullSpan] = useState<Span | null>(null);
  const [isDetailLoading, setIsDetailLoading] = useState<boolean>(true);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<PanelTab>("attributes");
  const [attributeFilter, setAttributeFilter] = useState<string>("");
  const [attributesView, setAttributesView] = useAttributesView();

  const [logs, setLogs] = useState<Array<Log>>([]);
  const [logsLoading, setLogsLoading] = useState<boolean>(false);
  const [logsFetched, setLogsFetched] = useState<boolean>(false);
  const [logsError, setLogsError] = useState<string | null>(null);

  const [exceptions, setExceptions] = useState<Array<ExceptionInstance>>([]);
  const [exceptionsLoading, setExceptionsLoading] = useState<boolean>(false);
  const [exceptionsFetched, setExceptionsFetched] = useState<boolean>(false);
  const [exceptionsError, setExceptionsError] = useState<string | null>(null);

  const [profileSampleCount, setProfileSampleCount] = useState<number>(0);
  const [replayRoute, setReplayRoute] = useState<Route | null>(null);
  const [spanInfraLinks, setSpanInfraLinks] = useState<
    Array<TraceInfrastructureLink>
  >([]);

  const profileSpanIdsKey: string = props.subtree.spanIds.join(",");

  /*
   * Generation counters for the lazy tab fetches, bumped only when the span
   * changes or the panel unmounts, so a stale response never writes state and
   * a loading-state write never cancels the request that set it.
   */
  const logsLoadGenerationRef: React.MutableRefObject<number> =
    useRef<number>(0);
  const exceptionsLoadGenerationRef: React.MutableRefObject<number> =
    useRef<number>(0);

  // A different span reuses the panel: reset everything it loaded.
  useEffect(() => {
    setFullSpan(null);
    setIsDetailLoading(true);
    setDetailError(null);
    setActiveTab("attributes");
    setAttributeFilter("");
    setLogs([]);
    setLogsLoading(false);
    setLogsFetched(false);
    setLogsError(null);
    setExceptions([]);
    setExceptionsLoading(false);
    setExceptionsFetched(false);
    setExceptionsError(null);
    setProfileSampleCount(0);
    setReplayRoute(null);
    setSpanInfraLinks([]);
  }, [spanId]);

  useEffect(() => {
    let cancelled: boolean = false;

    const loadSpan: () => Promise<void> = async (): Promise<void> => {
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<Span> = await AnalyticsModelAPI.getList<Span>({
          modelType: Span,
          query: {
            ...(projectId ? { projectId } : {}),
            traceId: props.traceId,
            spanId,
          } as Query<Span>,
          select: {
            attributes: true,
            events: true,
            links: true,
            statusMessage: true,
            sessionId: true,
            startTime: true,
          } as Select<Span>,
          limit: 1,
          skip: 0,
          sort: {},
          requestOptions: {},
        });
        if (!cancelled) {
          setFullSpan(result.data[0] || null);
        }
      } catch (err) {
        if (!cancelled) {
          setDetailError(API.getFriendlyMessage(err));
        }
      } finally {
        if (!cancelled) {
          setIsDetailLoading(false);
        }
      }
    };

    void loadSpan();

    return () => {
      cancelled = true;
    };
  }, [props.traceId, spanId]);

  /*
   * The Profile tab only exists when this span, or a span under it, has
   * profile samples.
   */
  useEffect(() => {
    let cancelled: boolean = false;

    const checkProfile: () => Promise<void> = async (): Promise<void> => {
      const requestBody: JSONObject | null = buildTraceFlamegraphRequest({
        traceId: props.traceId,
        spanIds: props.subtree.spanIds,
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
        if (cancelled || response instanceof HTTPErrorResponse) {
          return;
        }
        const gate: ProfilePresenceGate = getProfilePresenceGate(
          response.data as JSONObject,
        );
        setProfileSampleCount(gate.sampleCount);
      } catch {
        // No samples to show; the tab stays hidden.
      }
    };

    void checkProfile();

    return () => {
      cancelled = true;
    };
  }, [props.traceId, spanId, profileSpanIdsKey]);

  const sessionId: string = fullSpan?.sessionId?.toString() || "";

  // Resolve owning Kubernetes Pod, Host, or Database links for span attributes (#11684).
  useEffect(() => {
    const attrs: JSONObject | undefined = fullSpan?.attributes as
      | JSONObject
      | undefined;
    if (!attrs) {
      return;
    }

    const cues: TraceInfrastructureCues =
      extractInfrastructureCuesFromAttributes(attrs);
    if (
      cues.pods.length === 0 &&
      cues.hosts.length === 0 &&
      cues.databases.length === 0
    ) {
      return;
    }

    let cancelled: boolean = false;
    void resolveTraceOwningInfrastructure({
      podEntityKeys: span.k8sPodEntityKey ? [span.k8sPodEntityKey] : undefined,
      attributesList: [attrs],
    }).then((resolution: TraceInfrastructureResolution) => {
      if (!cancelled) {
        setSpanInfraLinks(resolution.links);
      }
    });

    return () => {
      cancelled = true;
    };
  }, [fullSpan, span.k8sPodEntityKey]);

  const infraLinkByAttributeKey: Map<string, TraceInfrastructureLink> =
    useMemo(() => {
      const map: Map<string, TraceInfrastructureLink> = new Map();
      for (const link of spanInfraLinks) {
        for (const attrKey of link.attributeKeys) {
          if (!map.has(attrKey)) {
            map.set(attrKey, link);
          }
        }
      }
      return map;
    }, [spanInfraLinks]);

  // "Watch session at this span" for spans recorded inside a RUM session.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let cancelled: boolean = false;

    const resolve: () => Promise<void> = async (): Promise<void> => {
      try {
        const route: Route | undefined =
          await resolveReplayMomentRouteForSession({
            sessionId,
            at: Math.floor(span.startTimeUnixNano / 1000000),
            signal: makeSpanSignalId(spanId),
            rail: "traces",
          });
        if (!cancelled) {
          setReplayRoute(route || null);
        }
      } catch {
        // Without a recording there is simply no replay link.
      }
    };

    void resolve();

    return () => {
      cancelled = true;
    };
  }, [sessionId, spanId, span.startTimeUnixNano]);

  useEffect(() => {
    if (activeTab !== "logs" || logsFetched) {
      return;
    }

    logsLoadGenerationRef.current += 1;
    const generation: number = logsLoadGenerationRef.current;

    const loadLogs: () => Promise<void> = async (): Promise<void> => {
      setLogsLoading(true);
      setLogsError(null);
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<Log> = await AnalyticsModelAPI.getList<Log>({
          modelType: Log,
          query: {
            ...(projectId ? { projectId } : {}),
            traceId: props.traceId,
            spanId,
          } as Query<Log>,
          select: {
            time: true,
            severityText: true,
            body: true,
            spanId: true,
            traceId: true,
          } as Select<Log>,
          sort: { time: SortOrder.Ascending } as Record<string, SortOrder>,
          limit: LOG_LIMIT,
          skip: 0,
          requestOptions: {},
        });
        if (generation === logsLoadGenerationRef.current) {
          setLogs(result.data);
        }
      } catch (err) {
        if (generation === logsLoadGenerationRef.current) {
          setLogsError(API.getFriendlyMessage(err));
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
      logsLoadGenerationRef.current += 1;
    };
  }, [activeTab, logsFetched, spanId, props.traceId]);

  useEffect(() => {
    if (activeTab !== "exceptions" || exceptionsFetched) {
      return;
    }

    exceptionsLoadGenerationRef.current += 1;
    const generation: number = exceptionsLoadGenerationRef.current;

    const loadExceptions: () => Promise<void> = async (): Promise<void> => {
      setExceptionsLoading(true);
      setExceptionsError(null);
      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
        const result: ListResult<ExceptionInstance> =
          await AnalyticsModelAPI.getList<ExceptionInstance>({
            modelType: ExceptionInstance,
            query: {
              ...(projectId ? { projectId } : {}),
              spanId,
            } as Query<ExceptionInstance>,
            select: {
              message: true,
              exceptionType: true,
              stackTrace: true,
              fingerprint: true,
              time: true,
              escaped: true,
            } as Select<ExceptionInstance>,
            sort: { time: SortOrder.Descending } as Record<string, SortOrder>,
            limit: EXCEPTION_LIMIT,
            skip: 0,
            requestOptions: {},
          });
        if (generation === exceptionsLoadGenerationRef.current) {
          setExceptions(result.data);
        }
      } catch (err) {
        if (generation === exceptionsLoadGenerationRef.current) {
          setExceptionsError(API.getFriendlyMessage(err));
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
      exceptionsLoadGenerationRef.current += 1;
    };
  }, [activeTab, exceptionsFetched, spanId]);

  const timing: SpanTiming = getSpanTiming({
    span,
    selfTime: props.selfTime,
    traceStartUnixNano: props.traceStartUnixNano,
    traceDurationUnixNano: props.traceDurationUnixNano,
  });

  const attributes: Array<AttributeEntry> = useMemo(() => {
    return flattenSpanAttributes(
      fullSpan?.attributes as JSONObject | undefined,
    );
  }, [fullSpan]);

  const filteredAttributes: Array<AttributeEntry> = useMemo(() => {
    return filterAttributeEntries(attributes, attributeFilter);
  }, [attributes, attributeFilter]);

  const events: Array<SpanEventRow> = useMemo(() => {
    return buildSpanEventRows({
      events: fullSpan?.events,
      spanStartUnixNano: span.startTimeUnixNano,
      traceStartUnixNano: props.traceStartUnixNano,
    });
  }, [fullSpan, span.startTimeUnixNano, props.traceStartUnixNano]);

  const links: Array<SpanLink> = fullSpan?.links || [];

  const isLlmSpan: boolean = useMemo(() => {
    if (!fullSpan) {
      return false;
    }
    return LlmSpanDisplayUtil.parse({
      attributes: fullSpan.attributes as JSONObject | undefined,
      events: fullSpan.events,
    }).isLlmSpan;
  }, [fullSpan]);

  // A tab that disappears (no profile samples, not an LLM span) falls back.
  useEffect(() => {
    if (
      (activeTab === "profile" && profileSampleCount === 0) ||
      (activeTab === "ai" && !isLlmSpan && !isDetailLoading)
    ) {
      setActiveTab("attributes");
    }
  }, [activeTab, profileSampleCount, isLlmSpan, isDetailLoading]);

  /*
   * The pod the span ran in, when it ran in one: the Logs and Exceptions tabs
   * also read what that pod wrote and raised meanwhile, which is all an eBPF
   * span has.
   */
  const podEntityKey: string =
    span.startTimeUnixNano > 0 ? span.k8sPodEntityKey || "" : "";
  const podName: string = getPodNameFromSpanAttributes(
    fullSpan?.attributes as JSONObject | undefined,
  );

  const statusMessage: string = fullSpan?.statusMessage?.toString() || "";
  const exceptionEventCount: number = events.filter((event: SpanEventRow) => {
    return event.isException;
  }).length;

  const shareUrl: string =
    typeof window !== "undefined"
      ? buildSpanShareUrl(window.location.href, spanId)
      : "";

  // Each tab's name in English, a key of the locales: drawn in the reader's language.
  const tabs: Array<{ id: PanelTab; label: string; count: number | null }> = [
    {
      id: "attributes",
      label: "Attributes",
      count: isDetailLoading ? null : attributes.length,
    },
    {
      id: "events",
      label: "Events",
      count: isDetailLoading ? null : events.length,
    },
    { id: "logs", label: "Logs", count: logsFetched ? logs.length : null },
    {
      id: "exceptions",
      label: "Exceptions",
      count: exceptionsFetched ? exceptions.length : null,
    },
    {
      id: "links",
      label: "Links",
      count: isDetailLoading ? null : links.length,
    },
    /*
     * "Profile samples", as the trace's Related signals name the same tab:
     * the locales word "Profile" alone as a person's profile.
     */
    ...(profileSampleCount > 0
      ? [
          {
            id: "profile" as PanelTab,
            label: "Profile samples",
            count: profileSampleCount,
          },
        ]
      : []),
    ...(isLlmSpan ? [{ id: "ai" as PanelTab, label: "LLM", count: null }] : []),
  ];

  /*
   * The explorer lists entry spans unless told otherwise. A search from an
   * entry span finds its like there; one from a call or a step (a database
   * span's statement, a Redis command's key) is on no entry span, so it asks
   * for every span rather than land on an empty list.
   */
  const searchesEverySpan: boolean = !isEntrySpan({
    isRootSpan: !span.parentSpanId,
    kind: span.kind,
  });

  const getAttributeSearchRoute: (entry: AttributeEntry) => Route = (
    entry: AttributeEntry,
  ): Route => {
    const route: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.TRACES] as Route,
    );
    return new Route(route.toString()).addQueryParams({
      search: encodeURIComponent(
        buildAttributeSearchQuery(entry.key, entry.value),
      ),
      ...(searchesEverySpan ? { spanType: TraceSpanType.All } : {}),
    });
  };

  // A tab with nothing to show: its message is English, drawn in the reader's language.
  const renderEmpty: (message: string) => ReactElement = (
    message: string,
  ): ReactElement => {
    return (
      <div className="rounded-md border border-dashed border-gray-200 px-3 py-6 text-center text-xs text-gray-500">
        {translator.translateText(message)}
      </div>
    );
  };

  const renderLoader: () => ReactElement = (): ReactElement => {
    return (
      <div className="flex h-24 items-center justify-center">
        <DetailListSkeleton fields={4} />
      </div>
    );
  };

  // The exceptions recorded on this span.
  const renderLinkedExceptions: () => ReactElement = (): ReactElement => {
    return (
      <ul className="space-y-2" data-testid="span-exceptions">
        {exceptions.map(
          (exception: ExceptionInstance, index: number): ReactElement => {
            const groupRoute: Route | null = exception.fingerprint
              ? buildExceptionsGroupRoute({
                  exceptionsListRoute: RouteUtil.populateRouteParams(
                    RouteMap[PageMap.EXCEPTIONS_UNRESOLVED]!,
                  ),
                  fingerprint: exception.fingerprint.toString(),
                })
              : null;
            return (
              <li
                key={index}
                className="rounded-md border border-red-200 bg-red-50/60 px-3 py-2"
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0">
                    {exception.exceptionType && (
                      <div className="font-mono text-xs font-semibold text-red-700">
                        {exception.exceptionType}
                      </div>
                    )}
                    <div className="break-words text-xs text-gray-900">
                      {exception.message ||
                        translator.translateText("Exception")}
                    </div>
                  </div>
                  {groupRoute && (
                    <Link
                      to={groupRoute}
                      openInNewTab={true}
                      className="flex-none text-xs font-medium text-red-700 hover:underline"
                    >
                      {translator.translateText("View exception")}
                    </Link>
                  )}
                </div>
                {exception.stackTrace && (
                  <details className="mt-2">
                    <summary className="cursor-pointer text-xs font-medium text-red-700">
                      {translator.translateText("Stack trace")}
                    </summary>
                    <pre className="mt-1 max-h-60 overflow-auto whitespace-pre rounded bg-white p-2 font-mono text-[11px] text-gray-800">
                      {exception.stackTrace.replace(/\\n/g, "\n")}
                    </pre>
                  </details>
                )}
              </li>
            );
          },
        )}
      </ul>
    );
  };

  // The logs that carry this span's ID.
  const renderLinkedLogs: () => ReactElement = (): ReactElement => {
    return (
      <ul className="space-y-1" data-testid="span-logs">
        {logs.map((log: Log, index: number): ReactElement => {
          const severity: string = log.severityText?.toString() || "INFO";
          const time: Date | null = log.time
            ? OneUptimeDate.fromString(log.time as unknown as string)
            : null;
          return (
            <li
              key={index}
              className="flex items-start gap-2 rounded-md border border-gray-100 bg-white px-2 py-1.5 font-mono text-[11px]"
            >
              <span
                className={`flex-none rounded px-1 font-semibold uppercase ${getLogSeverityClassName(severity)}`}
              >
                {severity}
              </span>
              <span className="min-w-0 flex-1 break-words text-gray-800">
                {log.body?.toString() || ""}
              </span>
              {time && (
                <span className="flex-none text-gray-500">
                  {OneUptimeDate.getLocalTimeString(time, {
                    includeSeconds: true,
                  })}
                </span>
              )}
            </li>
          );
        })}
      </ul>
    );
  };

  const renderTab: () => ReactElement = (): ReactElement => {
    if (
      isDetailLoading &&
      (activeTab === "attributes" ||
        activeTab === "events" ||
        activeTab === "links")
    ) {
      return renderLoader();
    }

    if (
      detailError &&
      (activeTab === "attributes" ||
        activeTab === "events" ||
        activeTab === "links")
    ) {
      return (
        <div
          className="rounded-md bg-red-50 px-3 py-2 text-xs text-red-700"
          role="alert"
        >
          <ErrorInSentence message={detailError} showWhereToLook={true} />
        </div>
      );
    }

    switch (activeTab) {
      case "attributes":
        if (attributes.length === 0) {
          return renderEmpty(translationKey("This span has no attributes."));
        }
        return (
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2">
              {attributesView === "list" &&
              attributes.length > ATTRIBUTE_FILTER_THRESHOLD ? (
                <div className="relative min-w-[10rem] flex-1">
                  <Icon
                    icon={IconProp.Search}
                    className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-gray-400"
                  />
                  <input
                    type="search"
                    value={attributeFilter}
                    placeholder={translator.translatePlural(
                      {
                        one: "Filter {{count}} attribute",
                        other: "Filter {{count}} attributes",
                      },
                      attributes.length,
                    )}
                    aria-label={translator.translateText("Filter attributes")}
                    className="w-full rounded-md border border-gray-200 py-1.5 pl-8 pr-2 text-xs placeholder-gray-400 focus:border-indigo-400 focus:outline-none focus:ring-1 focus:ring-indigo-400"
                    onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                      setAttributeFilter(event.target.value);
                    }}
                  />
                </div>
              ) : (
                <span className="flex-1 text-xs text-gray-500">
                  {translator.translatePlural(
                    ATTRIBUTE_COUNT,
                    attributes.length,
                  )}
                </span>
              )}
              <div className="ml-auto flex items-center gap-1.5">
                <AttributesViewToggle
                  value={attributesView}
                  onChange={(view: AttributesView) => {
                    setAttributesView(view);
                  }}
                  dataTestId="trace-span-attributes-view-toggle"
                />
                <CopyAttributesAsJSONButton
                  attributes={fullSpan?.attributes}
                  dataTestId="trace-span-attributes-copy-json"
                />
              </div>
            </div>
            {attributesView === "json" ? (
              <AttributesJSONView
                attributes={fullSpan?.attributes}
                maxHeightClassName="max-h-none"
                dataTestId="trace-span-attributes-json"
              />
            ) : filteredAttributes.length === 0 ? (
              renderEmpty(translationKey("No attributes match this filter."))
            ) : (
              <dl
                className="divide-y divide-gray-100 overflow-hidden rounded-md border border-gray-200"
                data-testid="span-attributes"
              >
                {filteredAttributes.map(
                  (entry: AttributeEntry): ReactElement => {
                    const infraLink: TraceInfrastructureLink | undefined =
                      infraLinkByAttributeKey.get(entry.key);
                    return (
                      <div
                        key={entry.key}
                        className="group grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-3 px-3 py-1.5 text-xs hover:bg-gray-50"
                      >
                        <dt className="break-words font-mono text-gray-500">
                          {entry.key}
                        </dt>
                        <dd className="flex min-w-0 items-start justify-between gap-2">
                          {infraLink ? (
                            <Link
                              to={infraLink.route}
                              dataTestId={`span-attr-infra-link-${infraLink.kind}`}
                              className="inline-flex min-w-0 items-center gap-1 break-words font-mono text-indigo-600 hover:text-indigo-800 hover:underline"
                              title={translator.translateText(
                                OPEN_INFRA_LABELS[infraLink.kind],
                              )}
                              isTitleTranslated={true}
                            >
                              <span className="min-w-0 break-words">
                                {entry.value}
                              </span>
                              <Icon
                                icon={IconProp.ExternalLink}
                                className="h-3 w-3 flex-none"
                              />
                            </Link>
                          ) : (
                            <span className="min-w-0 break-words font-mono text-gray-900">
                              {entry.value}
                            </span>
                          )}
                          <span className="flex flex-none items-center gap-1 opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100">
                            <CopyTextButton
                              textToBeCopied={entry.value}
                              iconOnly={true}
                              size="xs"
                              title={translator.translateTemplate(
                                "Copy {{key}}",
                                { key: entry.key },
                              )}
                            />
                            <Link
                              to={getAttributeSearchRoute(entry)}
                              className="rounded border border-gray-200 p-0.5 text-gray-400 hover:bg-gray-100 hover:text-gray-700"
                              title="Find traces with this attribute value"
                            >
                              <Icon
                                icon={IconProp.Search}
                                className="h-3.5 w-3.5"
                              />
                            </Link>
                          </span>
                        </dd>
                      </div>
                    );
                  },
                )}
              </dl>
            )}
          </div>
        );

      case "events":
        if (events.length === 0) {
          return renderEmpty(
            translationKey("No events were recorded on this span."),
          );
        }
        return (
          <ol className="space-y-2" data-testid="span-events">
            {events.map((event: SpanEventRow, index: number): ReactElement => {
              return (
                <li
                  key={`${event.name}-${index}`}
                  className={`rounded-md border px-3 py-2 ${event.isException ? "border-red-200 bg-red-50/60" : "border-gray-200 bg-white"}`}
                >
                  <details>
                    <summary className="flex cursor-pointer list-none items-start justify-between gap-3">
                      <span className="min-w-0">
                        <span
                          className={`block break-words text-xs font-medium ${event.isException ? "text-red-700" : "text-gray-900"}`}
                        >
                          {event.isException
                            ? translator.translateTemplate(
                                "Exception: {{name}}",
                                { name: event.title },
                              )
                            : event.title}
                        </span>
                        {event.attributes.length > 0 && (
                          <span className="text-xs text-gray-500">
                            {translator.translatePlural(
                              ATTRIBUTE_COUNT,
                              event.attributes.length,
                            )}
                          </span>
                        )}
                      </span>
                      <span
                        className="flex-none rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-gray-600"
                        title={translator.translateTemplate(
                          "{{offset}} from the start of the trace",
                          {
                            offset: formatOffsetNano(
                              event.offsetFromTraceStartUnixNano,
                            ),
                          },
                        )}
                      >
                        {formatOffsetNano(event.offsetFromSpanStartUnixNano)}
                      </span>
                    </summary>
                    {event.attributes.length > 0 && (
                      <div className="mt-2 border-t border-gray-100 pt-2">
                        <div className="mb-1.5 flex items-center justify-between gap-2">
                          <span className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                            {translator.translateText("Event attributes")}
                          </span>
                          <CopyAttributesAsJSONButton
                            attributes={event.rawAttributes}
                            subject={translationKey("event attributes")}
                            dataTestId="span-event-attributes-copy-json"
                          />
                        </div>
                        <dl className="space-y-1">
                          {event.attributes.map(
                            (entry: AttributeEntry): ReactElement => {
                              return (
                                <div
                                  key={entry.key}
                                  className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-3 text-[11px]"
                                >
                                  <dt className="break-words font-mono text-gray-500">
                                    {entry.key}
                                  </dt>
                                  <dd className="break-words font-mono text-gray-900">
                                    {entry.value}
                                  </dd>
                                </div>
                              );
                            },
                          )}
                        </dl>
                      </div>
                    )}
                  </details>
                </li>
              );
            })}
          </ol>
        );

      case "logs":
        if (logsLoading || !logsFetched) {
          return renderLoader();
        }
        if (logsError) {
          return (
            <div
              className="rounded-md bg-red-50 px-3 py-2 text-xs text-red-700"
              role="alert"
            >
              <ErrorInSentence message={logsError} showWhereToLook={true} />
            </div>
          );
        }
        if (logs.length === 0 && !podEntityKey) {
          return renderEmpty(
            translationKey(
              "No logs were written inside this span. The trace's logs are listed below the waterfall.",
            ),
          );
        }
        return (
          <div className="space-y-4">
            {logs.length > 0 && renderLinkedLogs()}
            {podEntityKey && (
              <SpanPodLogs
                key={spanId}
                podEntityKey={podEntityKey}
                podName={podName}
                startTimeUnixNano={span.startTimeUnixNano}
                endTimeUnixNano={span.endTimeUnixNano}
                hasLinkedLogs={logs.length > 0}
              />
            )}
          </div>
        );

      case "exceptions":
        if (exceptionsLoading || !exceptionsFetched) {
          return renderLoader();
        }
        if (exceptionsError) {
          return (
            <div
              className="rounded-md bg-red-50 px-3 py-2 text-xs text-red-700"
              role="alert"
            >
              <ErrorInSentence
                message={exceptionsError}
                showWhereToLook={true}
              />
            </div>
          );
        }
        if (exceptions.length === 0 && !podEntityKey) {
          return renderEmpty(
            translationKey("No exceptions were recorded on this span."),
          );
        }
        return (
          <div className="space-y-4">
            {exceptions.length > 0 && renderLinkedExceptions()}
            {podEntityKey && (
              <SpanPodExceptions
                key={spanId}
                podEntityKey={podEntityKey}
                podName={podName}
                startTimeUnixNano={span.startTimeUnixNano}
                endTimeUnixNano={span.endTimeUnixNano}
                hasLinkedExceptions={exceptions.length > 0}
              />
            )}
          </div>
        );

      case "links":
        if (links.length === 0) {
          return renderEmpty(
            translationKey("This span does not link to other spans."),
          );
        }
        return (
          <ul className="space-y-2" data-testid="span-links">
            {links.map((link: SpanLink, index: number): ReactElement => {
              const route: Route = new Route(
                RouteUtil.populateRouteParams(RouteMap[PageMap.TRACE_VIEW]!, {
                  modelId: link.traceId,
                }).toString(),
              ).addQueryParams({ spanId: link.spanId });
              const linkAttributes: Array<AttributeEntry> =
                flattenSpanAttributes(link.attributes);
              return (
                <li
                  key={index}
                  className="rounded-md border border-gray-200 px-3 py-2 text-xs"
                >
                  <div className="flex items-center justify-between gap-3">
                    <div className="min-w-0 space-y-0.5 font-mono text-xs text-gray-700">
                      <div className="truncate">
                        {translator.translateTemplate("trace {{traceId}}", {
                          traceId: link.traceId,
                        })}
                      </div>
                      <div className="truncate">
                        {translator.translateTemplate("span {{spanId}}", {
                          spanId: link.spanId,
                        })}
                      </div>
                    </div>
                    <Link
                      to={route}
                      className="flex-none font-medium text-indigo-600 hover:underline"
                    >
                      {translator.translateText(
                        link.traceId === props.traceId
                          ? "Show span"
                          : "Open trace",
                      )}
                    </Link>
                  </div>
                  {linkAttributes.length > 0 && (
                    <div className="mt-2 border-t border-gray-100 pt-2">
                      <div className="mb-1.5 flex items-center justify-between gap-2">
                        <span className="text-xs font-semibold uppercase tracking-wide text-gray-500">
                          {translator.translateText("Link attributes")}
                        </span>
                        <CopyAttributesAsJSONButton
                          attributes={link.attributes}
                          subject={translationKey("link attributes")}
                          dataTestId="span-link-attributes-copy-json"
                        />
                      </div>
                      <dl className="space-y-1">
                        {linkAttributes.map(
                          (entry: AttributeEntry): ReactElement => {
                            return (
                              <div
                                key={entry.key}
                                className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-3 text-[11px]"
                              >
                                <dt className="break-words font-mono text-gray-500">
                                  {entry.key}
                                </dt>
                                <dd className="break-words font-mono text-gray-900">
                                  {entry.value}
                                </dd>
                              </div>
                            );
                          },
                        )}
                      </dl>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        );

      case "profile":
        return (
          <div data-testid="span-profile">
            <p className="mb-3 text-xs text-gray-500">
              {describeSpanProfileScope({
                sampleCount: profileSampleCount,
                subtree: props.subtree,
                translator,
              })}
            </p>
            <TraceScopedFlamegraph
              traceId={props.traceId}
              spanIds={props.subtree.spanIds}
            />
          </div>
        );

      case "ai":
        return (
          <LlmSpanPanel
            attributes={fullSpan?.attributes as JSONObject | undefined}
            events={fullSpan?.events}
            durationLabel={formatDurationNano(span.durationUnixNano)}
            traceId={props.traceId}
            spanId={spanId}
            startTimeUnixNano={span.startTimeUnixNano}
            endTimeUnixNano={span.endTimeUnixNano}
          />
        );

      default:
        return <></>;
    }
  };

  const spanServiceRoute: Route | undefined =
    props.service.name !== translator.translateTerm(UNKNOWN_SERVICE_NAME)
      ? getTraceServiceRoute(props.service.id)
      : undefined;

  return (
    <aside
      className="flex h-full min-h-0 flex-col overflow-hidden bg-white"
      aria-label={translator.translateText("Span details")}
      data-testid="trace-span-panel"
    >
      <header className="border-b border-gray-200 px-4 py-3">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-gray-500">
              <span className="inline-flex items-center gap-1.5 font-medium text-gray-700">
                <span
                  className="h-2.5 w-2.5 rounded-sm"
                  style={{ backgroundColor: props.service.color }}
                  aria-hidden="true"
                />
                {spanServiceRoute ? (
                  <Link
                    to={spanServiceRoute}
                    className="hover:text-indigo-600 hover:underline"
                    dataTestId="span-panel-service-link"
                  >
                    {props.service.name}
                  </Link>
                ) : (
                  props.service.name
                )}
              </span>
              {span.kind && (
                <span>
                  · {SpanUtil.getSpanKindFriendlyName(span.kind, translator)}
                </span>
              )}
            </div>
            <h3
              className="mt-1 break-words text-sm font-semibold leading-snug text-gray-900"
              data-testid="span-panel-title"
            >
              {span.name || translator.translateText("(unnamed span)")}
            </h3>
            <div className="mt-2 flex flex-wrap items-center gap-1.5">
              <Pill
                text={span.isError ? "Error" : "No error"}
                tone={span.isError ? PillTone.Danger : PillTone.Success}
                dataTestId="span-panel-status"
              />
              {props.isOnCriticalPath && (
                <span className="inline-flex items-center rounded-full bg-gray-900 px-2 py-0.5 text-[11px] font-medium text-white">
                  {translator.translateText("On critical path")}
                </span>
              )}
              {exceptionEventCount > 0 && (
                <Pill
                  text={translator.translatePlural(
                    EXCEPTION_COUNT,
                    exceptionEventCount,
                  )}
                  isUserContent={true}
                  tone={PillTone.Danger}
                />
              )}
            </div>
          </div>
          <div className="flex flex-none items-center gap-1">
            <CopyTextButton
              textToBeCopied={shareUrl}
              iconOnly={true}
              size="sm"
              title="Copy a link to this span"
            />
            <button
              type="button"
              className="flex h-7 w-7 items-center justify-center rounded-md text-gray-400 hover:bg-gray-100 hover:text-gray-700"
              aria-label={translator.translateText("Close span details")}
              data-testid="span-panel-close"
              onClick={props.onClose}
            >
              <Icon icon={IconProp.Close} className="h-4 w-4" />
            </button>
          </div>
        </div>
        {span.isError && statusMessage && (
          <div
            className="mt-3 rounded-md bg-red-50 px-3 py-2 text-xs text-red-700"
            data-testid="span-panel-status-message"
          >
            {statusMessage}
          </div>
        )}
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto">
        <section
          className="space-y-3 border-b border-gray-200 px-4 py-3"
          data-testid="span-panel-timing"
        >
          <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-xs">
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Duration")}
              </dt>
              <dd className="font-semibold tabular-nums text-gray-900">
                {formatDurationNano(timing.durationUnixNano)}
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Self time")}
              </dt>
              <dd className="font-semibold tabular-nums text-gray-900">
                {formatDurationNano(timing.selfTimeUnixNano)}
                <span className="ml-1 font-normal text-gray-500">
                  {formatPercent(timing.selfTimePercent)}
                </span>
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Starts")}
              </dt>
              <dd className="tabular-nums text-gray-900">
                {/*
                 * The offset where the language puts it, the words around it
                 * muted.
                 */}
                <TranslatedSentence
                  template="{{offset}} into the trace"
                  slots={{
                    offset: (
                      <span>{formatOffsetNano(timing.offsetUnixNano)}</span>
                    ),
                  }}
                  renderText={(text: string): ReactNode => {
                    return <span className="text-gray-500">{text}</span>;
                  }}
                />
              </dd>
            </div>
            <div>
              <dt className="text-gray-500">
                {translator.translateText("Children")}
              </dt>
              <dd className="tabular-nums text-gray-900">
                {props.childCount.toLocaleString(getReaderNumberLocale())}
              </dd>
            </div>
          </dl>
          <div
            className="relative h-1.5 w-full overflow-hidden rounded-full bg-gray-100"
            title={translator.translateText(
              "Where this span sits in the trace",
            )}
          >
            <div
              className="absolute inset-y-0 rounded-full"
              style={{
                left: `${timing.leftPercent}%`,
                width: `max(${timing.widthPercent}%, 3px)`,
                backgroundColor: span.isError ? "#ef4444" : props.service.color,
              }}
            />
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              className="inline-flex items-center gap-1 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-gray-700 hover:bg-gray-50"
              onClick={props.onZoomToSpan}
              data-testid="span-panel-zoom"
            >
              <Icon
                icon={IconProp.MagnifyingGlassPlus}
                className="h-3.5 w-3.5"
              />
              {translator.translateText("Zoom to span")}
            </button>
            {replayRoute && (
              <Link
                to={replayRoute}
                className="inline-flex items-center gap-1 rounded-md border border-gray-200 px-2 py-1 text-xs font-medium text-gray-700 hover:bg-gray-50"
                title="Open the session recording at the moment this span started"
              >
                <Icon icon={IconProp.Film} className="h-3.5 w-3.5" />
                {translator.translateText("Watch session")}
              </Link>
            )}
          </div>
          <dl className="space-y-1.5 text-xs">
            <div className="flex items-center justify-between gap-3">
              <dt className="text-gray-500">
                {translator.translateText("Span ID")}
              </dt>
              <dd className="flex min-w-0 items-center gap-1">
                <code
                  className="truncate font-mono text-xs text-gray-800"
                  data-testid="span-panel-id"
                >
                  {spanId}
                </code>
                <CopyTextButton
                  textToBeCopied={spanId}
                  iconOnly={true}
                  size="xs"
                  title="Copy span ID"
                />
              </dd>
            </div>
            <div className="flex items-center justify-between gap-3">
              <dt className="text-gray-500">
                {translator.translateText("Parent")}
              </dt>
              <dd className="min-w-0 truncate text-right">
                {props.parentSpan ? (
                  <button
                    type="button"
                    className="max-w-full truncate font-medium text-indigo-600 hover:underline"
                    title={translator.translateTemplate("Select {{name}}", {
                      name: props.parentSpan.name,
                    })}
                    data-testid="span-panel-parent"
                    onClick={() => {
                      props.onSelectSpan(props.parentSpan!.spanId);
                    }}
                  >
                    {props.parentSpan.name || props.parentSpan.spanId}
                    {props.parentService &&
                    props.parentService.id !== props.service.id
                      ? ` · ${props.parentService.name}`
                      : ""}
                  </button>
                ) : span.parentSpanId ? (
                  <span
                    className="text-amber-700"
                    title={translator.translateTemplate(
                      "Parent span {{spanId}} was not received",
                      { spanId: span.parentSpanId },
                    )}
                  >
                    {translator.translateTemplate("Missing ({{spanId}}…)", {
                      spanId: span.parentSpanId.slice(0, 8),
                    })}
                  </span>
                ) : (
                  <span className="text-gray-500">
                    {translator.translateText("None — root span")}
                  </span>
                )}
              </dd>
            </div>
          </dl>
        </section>

        <div className="sticky top-0 z-10 border-b border-gray-200 bg-white px-2">
          <div
            className="-mb-px flex flex-wrap gap-x-1"
            role="tablist"
            aria-label={translator.translateText("Span details")}
          >
            {tabs.map(
              (tab: {
                id: PanelTab;
                label: string;
                count: number | null;
              }): ReactElement => {
                const isActive: boolean = tab.id === activeTab;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    aria-selected={isActive}
                    data-testid={`span-panel-tab-${tab.id}`}
                    className={`flex flex-none items-center gap-1 border-b-2 px-2 py-2 text-xs font-medium ${
                      isActive
                        ? "border-indigo-500 text-indigo-700"
                        : "border-transparent text-gray-500 hover:border-gray-300 hover:text-gray-800"
                    }`}
                    onClick={() => {
                      setActiveTab(tab.id);
                    }}
                  >
                    {translator.translateText(tab.label)}
                    {tab.count !== null && (
                      <span
                        className={`rounded-full px-1.5 text-xs tabular-nums ${isActive ? "bg-indigo-100 text-indigo-700" : "bg-gray-100 text-gray-600"}`}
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
        <div className="px-4 py-3" role="tabpanel">
          {renderTab()}
        </div>
      </div>
    </aside>
  );
};

export default TraceSpanPanel;
