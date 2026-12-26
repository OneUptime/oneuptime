import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ReactFlow, {
  Background,
  BackgroundVariant,
  Controls,
  Edge,
  FitViewOptions,
  MarkerType,
  MiniMap,
  Node,
  NodeChange,
  NodeProps,
  ReactFlowInstance,
  Viewport,
} from "reactflow";
import "reactflow/dist/style.css";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Icon from "Common/UI/Components/Icon/Icon";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import Input from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import IconProp from "Common/Types/Icon/IconProp";
import Route from "Common/Types/API/Route";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import { isTopologyInfrastructureType } from "Common/Types/Topology/TopologyTypeRules";
import useTranslateValue from "Common/UI/Utils/Translation";
import {
  PluralTemplate,
  Translator,
  composedValue,
  formatInline,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getTranslatedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { TOPOLOGY_LINE_LABEL_DROPDOWN_CLASS_NAME } from "./TopologyToolbarPicker";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import {
  getReadingDirection,
  setApartInSentence,
} from "Common/Types/ReadingDirection";
import Navigation from "Common/UI/Utils/Navigation";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import EntityDetailPanel, { EntityTrafficSummary } from "./EntityDetailPanel";
import EdgeDetailPanel from "./EdgeDetailPanel";
import FlowViewportGuard from "./FlowViewportGuard";
import {
  FlowExtent,
  FlowViewportPosition,
  UNBOUNDED_FLOW_EXTENT,
  hasViewportMoved,
  noticeOffsetInCanvas,
} from "./FlowViewport";
import TopologyNodeCard, {
  TOPOLOGY_NODE_HEIGHT,
  TOPOLOGY_NODE_WIDTH,
  TopologyNodeStat,
} from "./TopologyNodeCard";
import {
  ServiceOperationalStatus,
  fetchServiceOperationalStatuses,
} from "./OperationalOverlay";
import {
  SERVICE_STATUS_LABELS,
  ServiceMapEdge,
  ServiceMapEntry,
  ServiceMapLayout,
  ServiceMapModel,
  ServiceMapNodeKind,
  ServiceMapStatus,
  ServiceMapVisibility,
  buildServiceMapModel,
  detailLabelInLanguage,
  entryLabelInLanguage,
  layoutServiceMap,
  resolveServiceMapVisibility,
  summarizeRunsOn,
} from "./ServiceMapViewModel";
import {
  EntityDetailTarget,
  TopologyEntity,
  TopologyRelationship,
  TopologyRunsOnCounts,
} from "./TopologyData";
import {
  HEALTH_COLORS,
  NO_CALLS_LATELY,
  SERVICE_MAP_TOLERATED_ERROR_RATE,
  edgeWidthForCalls,
  formatCallRate,
  formatDurationMs,
  formatErrorRate,
  metaForEntityType,
} from "./TopologyMeta";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";

/*
 * Service Map: the project's services and everything they call — other
 * services, databases, remote APIs — drawn left to right in the direction a
 * request travels. Node color is the health of the calls a node answered;
 * edge width is call volume and edge color its error rate.
 *
 * Every figure is the latest ~15-minute window computed by the
 * ComputeServiceDependencies worker; the edge drawer has the history.
 */

const COLUMN_GAP: number = TOPOLOGY_NODE_WIDTH + 110;
const ROW_GAP: number = TOPOLOGY_NODE_HEIGHT + 20;
const ROWS_PER_PAGE: number = 40;
/* Every fit of the map frames it the same way: the guard, the toolbar, the controls. */
export const SERVICE_MAP_FIT_VIEW_OPTIONS: FitViewOptions = {
  padding: 0.18,
  maxZoom: 1,
};
/*
 * How far past the outermost cards the view may be moved, in flow units: a
 * card's height of slack. It must stay smaller than the visible area at the
 * closest zoom (a 460 px canvas at 1.5x shows about 300 units), or the view
 * could come to rest wholly inside the slack, off the drawing's bounding
 * box. (Inside the box a view zoomed in on an empty corner of the layout
 * can still show no card; the out-of-view notice covers that.)
 */
export const SERVICE_MAP_PAN_MARGIN: number = TOPOLOGY_NODE_HEIGHT;
/*
 * How long the map must show nothing before it says so. A new drawing is
 * hidden for a frame or two while React Flow measures it; that is not worth
 * a notice.
 */
export const OUT_OF_VIEW_NOTICE_DELAY_MS: number = 800;
/* The notice's distance from the canvas edges, in pixels. */
export const OUT_OF_VIEW_NOTICE_INSET_PX: number = 16;
/*
 * Past this many nodes a whole-project drawing stops being readable, so the
 * view opens as a table and the map is one search or focus away.
 */
export const MAX_NODES_FOR_DEFAULT_MAP: number = 60;
/* Show the collapsible overview minimap once the map holds this many nodes. */
export const MIN_NODES_FOR_MINIMAP: number = 8;
const MINIMAP_MASK_COLOR: string = "var(--ou-flow-mask,rgba(241,245,249,0.7))";

export interface ComponentProps {
  /** Every service, plus everything a service calls. */
  entities: Array<TopologyEntity>;
  /** The `depends-on` rows between them. */
  relationships: Array<TopologyRelationship>;
  /*
   * What each service runs on, counted by the server. Without it the
   * "Runs on" summaries come from runs-on / hosted-on rows in
   * `relationships`.
   */
  runsOnCounts?: TopologyRunsOnCounts | undefined;
  /** Seconds the depends-on metrics were aggregated over (cron window). */
  metricsWindowSeconds: number;
  /** The page's picked range — drives the edge drill-down history query. */
  timeRange: RangeStartAndEndDateTime;
  /*
   * Start of the loaded range (the server's echo); services silent since
   * then are inactive, and the drawer reads connections from it.
   */
  rangeStart?: Date | null | undefined;
  includeInactive?: boolean | undefined;
  /** Show where a service runs in the Infrastructure view. */
  onOpenInfrastructure?: ((resourceKey: string) => void) | undefined;
}

type ServiceView = "list" | "map";
type ConnectionMetric = "none" | "calls" | "errors" | "latency";

const INCIDENT_FALLBACK_COLOR: string = "#dc2626";
const ALERT_FALLBACK_COLOR: string = "#f59e0b";

export const STATUS_COLORS: Record<ServiceMapStatus, string> = {
  healthy: HEALTH_COLORS.healthy,
  degraded: HEALTH_COLORS.degraded,
  critical: HEALTH_COLORS.critical,
  entry: "#6366f1",
  isolated: HEALTH_COLORS.unknown,
};

const KIND_ICONS: Record<ServiceMapNodeKind, IconProp> = {
  service: IconProp.SquareStack,
  database: IconProp.Database,
  remote: IconProp.Globe,
  external: IconProp.ExternalLink,
};

export function statusColorForEntry(entry: ServiceMapEntry): string {
  if (entry.incidentCount > 0) {
    return entry.incidentColor || INCIDENT_FALLBACK_COLOR;
  }
  if (entry.alertCount > 0) {
    return entry.alertColor || ALERT_FALLBACK_COLOR;
  }
  return STATUS_COLORS[entry.status];
}

/*
 * EVERY WORD OF THE SERVICE MAP IN THE READER'S LANGUAGE (#7725).
 *
 * A card's status line ("3 active incidents"), its subtitle ("Service ·
 * Node.js"), its stats ("600/min in") and a connection's label ("10.0%
 * errors") were built in English at run time and then looked up whole as
 * a key. A string with a number or a name in it is no key, so every
 * language read them in English, with English plurals. Each is now a
 * sentence or a word of the locale, filled with figures written the
 * reader's way, in the form the reader's language takes for the count.
 */
const ACTIVE_INCIDENTS: PluralTemplate = {
  one: "{{count}} active incident",
  other: "{{count}} active incidents",
};

const ACTIVE_ALERTS: PluralTemplate = {
  one: "{{count}} active alert",
  other: "{{count}} active alerts",
};

const CALLERS: PluralTemplate = {
  one: "{{count}} caller",
  other: "{{count}} callers",
};

const DEPENDENCIES: PluralTemplate = {
  one: "{{count}} dependency",
  other: "{{count}} dependencies",
};

const SHOWN_OF_ITEMS: PluralTemplate = {
  one: "{{shown}} of {{count}} item",
  other: "{{shown}} of {{count}} items",
};

const CONNECTED_FOR_CONTEXT: PluralTemplate = {
  one: "{{count}} connected for context",
  other: "{{count}} connected for context",
};

const INACTIVE_NOT_SHOWN: PluralTemplate = {
  one: "{{count}} inactive not shown",
  other: "{{count}} inactive not shown",
};

// A card's stats: what its traffic is, beside each figure.
export const STAT_INBOUND: string = translationKey("in");
export const STAT_OUTBOUND: string = translationKey("out");
export const STAT_ERRORS: string = translationKey("errors");
export const STAT_AVERAGE: string = translationKey("avg");

const ERROR_RATE_LABEL: string = translationKey("{{rate}} errors");

// A word of the locale, or the English word where it has none.
function wordOf(text: string, translator: Translator): string {
  return translator.translateText(text) || text;
}

export function statusLabelForEntry(
  entry: ServiceMapEntry,
  translator: Translator,
): string {
  if (entry.incidentCount > 0) {
    return translator.translatePlural(ACTIVE_INCIDENTS, entry.incidentCount);
  }
  if (entry.alertCount > 0) {
    return translator.translatePlural(ACTIVE_ALERTS, entry.alertCount);
  }
  return wordOf(SERVICE_STATUS_LABELS[entry.status], translator);
}

/*
 * What a node is, and the language or engine it reports when it does:
 * "Service · Node.js", "Datenbank · PostgreSQL". On a page read from the
 * right the name is set apart, so a name in Latin letters never takes the
 * separator into its run. A browser service's runtime is the one detail
 * that is a word, not a product's name, and reads in the reader's
 * language: "سرویس • مرورگر" (#8260).
 */
export function subtitleForEntry(
  entry: ServiceMapEntry,
  translator: Translator,
): string {
  const typeText: string = wordOf(entry.typeLabel, translator);
  if (!entry.detailLabel) {
    return typeText;
  }
  return formatInline(
    [
      typeText,
      setApartInSentence(
        detailLabelInLanguage(entry.detailLabel, translator),
        getReadingDirection(translator.language),
      ),
    ],
    translator,
  );
}

// "3 callers · 1 dependency", each count in the form the language takes for it.
export function connectionsForEntry(
  entry: ServiceMapEntry,
  translator: Translator,
): string {
  return formatInline(
    [
      translator.translatePlural(CALLERS, entry.callers),
      translator.translatePlural(DEPENDENCIES, entry.dependencies),
    ],
    translator,
  );
}

// A connection's label: its rate, its share of errors or its latency.
export function edgeLabelForMetric(
  metric: "calls" | "errors" | "latency",
  edge: ServiceMapEdge,
  windowSeconds: number,
  translator: Translator,
): string {
  if (metric === "calls") {
    return formatCallRate(edge.calls, windowSeconds, translator);
  }
  if (metric === "errors") {
    return translator.translateTemplate(ERROR_RATE_LABEL, {
      rate: formatErrorRate(edge.calls, edge.errors, translator),
    });
  }
  return formatDurationMs(edge.avgDurationMs ?? undefined, translator);
}

/*
 * A card's last line, in the reader's language: where a service runs
 * ("Runs on 12 pods · 3 hosts"), or how many services call what it calls.
 */
export function footerForEntry(
  entry: ServiceMapEntry,
  translator: Translator,
): string | undefined {
  if (entry.kind !== "service") {
    return translator.translatePlural(
      {
        one: "Called by {{count}} service",
        other: "Called by {{count}} services",
      },
      entry.callers,
    );
  }
  if (summarizeRunsOn(entry.runsOn) === null) {
    return undefined;
  }
  return translator.translateTemplate("Runs on {{resources}}", {
    resources: composedValue((sentence: Translator): string => {
      return summarizeRunsOn(entry.runsOn, sentence) || "";
    }),
  });
}

/* A card, every line of it already in the reader's language. */
interface ServiceNodeData {
  entry: ServiceMapEntry;
  label: string;
  subtitle: string;
  statusLabel: string;
  stats: Array<TopologyNodeStat>;
  footer: string | undefined;
  dimmed: boolean;
  selected: boolean;
}

const ServiceMapCanvasNode: FunctionComponent<NodeProps<ServiceNodeData>> = (
  props: NodeProps<ServiceNodeData>,
): ReactElement => {
  const entry: ServiceMapEntry = props.data.entry;
  return (
    <TopologyNodeCard
      testId={`service-map-node-${entry.key}`}
      title={props.data.label}
      subtitle={props.data.subtitle}
      icon={KIND_ICONS[entry.kind]}
      color={metaForEntityType(entry.entity.entityType).color}
      statusColor={statusColorForEntry(entry)}
      statusLabel={props.data.statusLabel}
      stats={props.data.stats}
      footer={props.data.footer}
      dimmed={props.data.dimmed}
      selected={props.data.selected}
    />
  );
};

const NODE_TYPES: Record<
  string,
  FunctionComponent<NodeProps<ServiceNodeData>>
> = {
  serviceMapNode: ServiceMapCanvasNode,
};

/*
 * A card's stats, worded and written for the reader where they are built:
 * TopologyNodeCard draws a stat as it is given, for every map that draws
 * one (the message queue topology words its own).
 */
export function statsForEntry(
  entry: ServiceMapEntry,
  windowSeconds: number,
  translator: Translator,
): Array<TopologyNodeStat> {
  const served: boolean = entry.inbound.calls > 0;
  const traffic: ServiceMapEntry["inbound"] = served
    ? entry.inbound
    : entry.outbound;
  if (traffic.calls <= 0) {
    return [];
  }
  const errorRate: number = traffic.errors / traffic.calls;
  return [
    {
      label: wordOf(served ? STAT_INBOUND : STAT_OUTBOUND, translator),
      value: formatCallRate(traffic.calls, windowSeconds, translator),
    },
    {
      label: wordOf(STAT_ERRORS, translator),
      value: formatErrorRate(traffic.calls, traffic.errors, translator),
      color:
        errorRate >= 0.05
          ? HEALTH_COLORS.critical
          : errorRate > SERVICE_MAP_TOLERATED_ERROR_RATE
            ? "#b45309"
            : undefined,
    },
    {
      label: wordOf(STAT_AVERAGE, translator),
      value:
        traffic.avgDurationMs === null
          ? undefined
          : formatDurationMs(traffic.avgDurationMs, translator),
    },
  ];
}

const ServiceMapGraph: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const t: (value: string) => string = (value: string): string => {
    return translateString(value) || value;
  };
  const translator: Translator = useTranslator();

  /*
   * The services list's columns as wide as a person makes them (Common's
   * Table/ColumnResize): a name gives way to 10rem, a count or a rate never.
   */
  const serviceListColumns: ResizableColumns = useResizableColumns({
    tableKey: "service-map-list",
    columns: [
      { id: "name", cellNumber: 1 },
      { id: "status", cellNumber: 2 },
      { id: "requests", cellNumber: 3 },
      { id: "errorRate", cellNumber: 4 },
      { id: "avgLatency", cellNumber: 5 },
      { id: "connections", cellNumber: 6 },
    ],
  });

  const [searchText, setSearchTextState] = useState<string>(
    Navigation.getQueryStringByName("search") || "",
  );
  const initialView: string | null =
    Navigation.getQueryStringByName("serviceView");
  const [viewChoice, setViewChoice] = useState<ServiceView | null>(
    initialView === "map" || initialView === "list" ? initialView : null,
  );
  const [attentionOnly, setAttentionOnly] = useState<boolean>(false);
  const [page, setPage] = useState<number>(0);
  const [connectionMetric, setConnectionMetric] =
    useState<ConnectionMetric>("none");
  // The connection-label picker's choices, in the reader's language.
  const connectionMetricOptions: Array<DropdownOption> = [
    getTranslatedDropdownOption("none", t("On hover")),
    getTranslatedDropdownOption("calls", t("Request rate")),
    getTranslatedDropdownOption("errors", t("Error rate")),
    getTranslatedDropdownOption("latency", t("Average latency")),
  ];
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [showMiniMap, setShowMiniMap] = useState<boolean>(true);
  /*
   * What the drawer is open on: usually a node of the map, but the drawer
   * can also open on something the map does not draw — an inactive service
   * or anything else a connection row points at.
   */
  const [selectedTarget, setSelectedTarget] =
    useState<EntityDetailTarget | null>(null);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const selectedKey: string | null = selectedTarget?.entityKey || null;
  const [focusKey, setFocusKeyState] = useState<string | null>(
    Navigation.getQueryStringByName("focus"),
  );

  /*
   * Debounce the URL mirror: per-keystroke replaceState trips Safari's rate
   * limit; React state stays the source of truth.
   */
  const searchUrlTimeout: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);
  const setSearchText: (value: string) => void = (value: string): void => {
    setSearchTextState(value);
    if (searchUrlTimeout.current) {
      clearTimeout(searchUrlTimeout.current);
    }
    searchUrlTimeout.current = setTimeout(() => {
      Navigation.setQueryString({ search: value || null });
    }, 250);
  };
  const setFocusKey: (value: string | null) => void = (
    value: string | null,
  ): void => {
    setFocusKeyState(value);
    Navigation.setQueryString({ focus: value });
  };
  /* The React Flow on screen, or null while none is (see FlowViewportGuard). */
  const flowInstance: React.MutableRefObject<ReactFlowInstance | null> =
    useRef<ReactFlowInstance | null>(null);
  /* The view is the automatic framing until the user pans or zooms it. */
  const autoFrame: React.MutableRefObject<boolean> = useRef<boolean>(true);
  /* Where the view was when the current pan or zoom gesture began. */
  const gestureStart: React.MutableRefObject<FlowViewportPosition | null> =
    useRef<FlowViewportPosition | null>(null);
  /*
   * The size React Flow measured for each node. React Flow keeps a node's
   * size only if the node it is handed carries one: a new nodes array
   * without sizes sends every node back to "unmeasured" (hidden, with no
   * edges) until it is measured again — and when two arrays land in quick
   * succession that second measurement can be skipped for good, leaving the
   * whole map blank (issue #4117). Handing the sizes back keeps every drawn
   * node drawn.
   */
  const measuredSizes: React.MutableRefObject<
    Map<string, { width: number; height: number }>
  > = useRef<Map<string, { width: number; height: number }>>(
    new Map<string, { width: number; height: number }>(),
  );
  const onNodesChange: (changes: Array<NodeChange>) => void = useCallback(
    (changes: Array<NodeChange>): void => {
      for (const change of changes) {
        if (
          change.type === "dimensions" &&
          change.dimensions &&
          change.dimensions.width > 0 &&
          change.dimensions.height > 0
        ) {
          measuredSizes.current.set(change.id, {
            width: change.dimensions.width,
            height: change.dimensions.height,
          });
        }
      }
    },
    [],
  );
  const [panExtent, setPanExtent] = useState<FlowExtent>(UNBOUNDED_FLOW_EXTENT);
  const [drawingInView, setDrawingInView] = useState<boolean>(true);
  const [showOutOfView, setShowOutOfView] = useState<boolean>(false);
  const canvasRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const noticeRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  /* Bumped to draw the canvas again from scratch (see fitToScreen). */
  const [canvasGeneration, setCanvasGeneration] = useState<number>(0);
  const onFlowInstance: (instance: ReactFlowInstance | null) => void =
    useCallback((instance: ReactFlowInstance | null): void => {
      flowInstance.current = instance;
    }, []);

  useEffect(() => {
    return () => {
      if (searchUrlTimeout.current) {
        clearTimeout(searchUrlTimeout.current);
      }
    };
  }, []);

  const [operationalStatuses, setOperationalStatuses] = useState<
    Map<string, ServiceOperationalStatus>
  >(new Map<string, ServiceOperationalStatus>());

  const modelOptions: {
    rangeStart: Date | undefined;
    includeInactive: boolean;
    runsOnCounts: TopologyRunsOnCounts | undefined;
  } = {
    rangeStart: props.rangeStart || undefined,
    includeInactive: Boolean(props.includeInactive),
    runsOnCounts: props.runsOnCounts,
  };
  const baseModel: ServiceMapModel = useMemo(() => {
    return buildServiceMapModel(props.entities, props.relationships, {
      ...modelOptions,
    });
  }, [
    props.entities,
    props.relationships,
    props.runsOnCounts,
    props.rangeStart,
    props.includeInactive,
  ]);
  const model: ServiceMapModel = useMemo(() => {
    return buildServiceMapModel(props.entities, props.relationships, {
      ...modelOptions,
      statuses: operationalStatuses,
    });
  }, [
    props.entities,
    props.relationships,
    props.runsOnCounts,
    props.rangeStart,
    props.includeInactive,
    operationalStatuses,
  ]);

  const serviceNames: string = useMemo(() => {
    return baseModel.entries
      .filter((entry: ServiceMapEntry): boolean => {
        return entry.kind === "service";
      })
      .map((entry: ServiceMapEntry): string => {
        return entry.label;
      })
      .join("\n");
  }, [baseModel]);

  useEffect(() => {
    let cancelled: boolean = false;
    const names: Array<string> = serviceNames
      ? serviceNames.split("\n").filter(Boolean)
      : [];
    if (names.length === 0) {
      setOperationalStatuses(new Map<string, ServiceOperationalStatus>());
      return undefined;
    }
    fetchServiceOperationalStatuses(names)
      .then((statuses: Map<string, ServiceOperationalStatus>) => {
        if (!cancelled) {
          setOperationalStatuses(statuses);
        }
      })
      .catch((err: unknown) => {
        /*
         * Best-effort overlay — the map is still useful without it — but
         * keep the failure observable instead of fully silent.
         */
        // eslint-disable-next-line no-console
        console.error("Service Map operational overlay failed to load:", err);
      });
    return () => {
      cancelled = true;
    };
  }, [serviceNames]);

  const visibility: ServiceMapVisibility = useMemo(() => {
    return resolveServiceMapVisibility({
      model,
      search: searchText,
      focusKey,
      attentionOnly,
    });
  }, [model, searchText, focusKey, attentionOnly]);
  const effectiveFocusKey: string | null = visibility.effectiveFocusKey;

  /*
   * The default follows the size of the whole map, never the current filter:
   * typing in the search box must not flip the view out from under the user.
   */
  const view: ServiceView =
    viewChoice ||
    (model.entries.length <= MAX_NODES_FOR_DEFAULT_MAP ? "map" : "list");

  const matchedEntries: Array<ServiceMapEntry> = model.entries.filter(
    (entry: ServiceMapEntry): boolean => {
      return visibility.matchedKeys.has(entry.key);
    },
  );
  const serviceCount: number = model.entries.filter(
    (entry: ServiceMapEntry): boolean => {
      return entry.kind === "service";
    },
  ).length;
  const dependencyCount: number = model.entries.length - serviceCount;
  const attentionCount: number = model.entries.filter(
    (entry: ServiceMapEntry): boolean => {
      return entry.needsAttention;
    },
  ).length;
  const pageCount: number = Math.max(
    1,
    Math.ceil(matchedEntries.length / ROWS_PER_PAGE),
  );
  const currentPage: number = Math.min(page, pageCount - 1);
  const pageEntries: Array<ServiceMapEntry> = matchedEntries.slice(
    currentPage * ROWS_PER_PAGE,
    (currentPage + 1) * ROWS_PER_PAGE,
  );
  useEffect(() => {
    setPage(0);
  }, [searchText, effectiveFocusKey, attentionOnly]);

  const changeView: (value: ServiceView) => void = (
    value: ServiceView,
  ): void => {
    setViewChoice(value);
    Navigation.setQueryString({ serviceView: value });
  };
  const resetFilters: () => void = (): void => {
    setSearchText("");
    setFocusKey(null);
    setAttentionOnly(false);
  };
  const focusOn: (key: string) => void = (key: string): void => {
    setSelectedTarget(null);
    setSelectedEdgeId(null);
    setSearchText("");
    setAttentionOnly(false);
    setFocusKey(key);
    changeView("map");
  };
  const selectNode: (key: string) => void = (key: string): void => {
    const entry: ServiceMapEntry | undefined = model.entryByKey.get(key);
    setSelectedEdgeId(null);
    setSelectedTarget(
      entry
        ? {
            entityKey: entry.key,
            entityType: entry.entity.entityType,
            displayName: entry.entity.displayName,
          }
        : { entityKey: key },
    );
  };
  /*
   * Where a connection row in the drawer leads: a node of this map is
   * selected on it, infrastructure opens in its own view, and anything else
   * (an inactive service, an unknown type) opens in this drawer.
   */
  const selectFromDrawer: (target: EntityDetailTarget) => void = (
    target: EntityDetailTarget,
  ): void => {
    if (model.entryByKey.has(target.entityKey)) {
      selectNode(target.entityKey);
      return;
    }
    if (
      props.onOpenInfrastructure &&
      isTopologyInfrastructureType(target.entityType)
    ) {
      setSelectedTarget(null);
      props.onOpenInfrastructure(target.entityKey);
      return;
    }
    setSelectedEdgeId(null);
    setSelectedTarget(target);
  };
  /* "Runs on" rows: the drawer closes as the Infrastructure view opens. */
  const openInfrastructureFromDrawer:
    | ((entityKey: string) => void)
    | undefined = props.onOpenInfrastructure
    ? (entityKey: string): void => {
        setSelectedTarget(null);
        props.onOpenInfrastructure?.(entityKey);
      }
    : undefined;

  // The table never draws, so a large catalog never pays for a layout.
  const layout: ServiceMapLayout = useMemo(() => {
    if (view !== "map") {
      return {
        positions: new Map<string, { x: number; y: number }>(),
        unconnectedKeys: [],
      };
    }
    return layoutServiceMap({
      visibleKeys: visibility.visibleKeys,
      edges: model.edges,
      columnGap: COLUMN_GAP,
      rowGap: ROW_GAP,
    });
  }, [visibility, model, view]);

  /*
   * Hover blast-radius spotlighting: hovering a node keeps that node, its
   * direct upstream callers, downstream dependencies, and connecting edges
   * bright while gently dimming unrelated nodes and edges.
   */
  const effectiveHoveredNodeId: string | null =
    hoveredNodeId && view === "map" && layout.positions.has(hoveredNodeId)
      ? hoveredNodeId
      : null;

  const hoveredAdjacentNodeIds: Set<string> | null = useMemo(() => {
    if (!effectiveHoveredNodeId) {
      return null;
    }
    const adjacent: Set<string> = new Set<string>([effectiveHoveredNodeId]);
    for (const edge of model.edges) {
      if (!layout.positions.has(edge.from) || !layout.positions.has(edge.to)) {
        continue;
      }
      if (edge.from === effectiveHoveredNodeId) {
        adjacent.add(edge.to);
      } else if (edge.to === effectiveHoveredNodeId) {
        adjacent.add(edge.from);
      }
    }
    return adjacent;
  }, [effectiveHoveredNodeId, model.edges, layout.positions]);

  /*
   * Nodes and edges are built apart: hovering or selecting a connection
   * changes edges only. Each new nodes array costs React Flow a pass over
   * every card, and rebuilding all of them per edge the pointer crossed is
   * what used to strand the whole map unmeasured (issue #4117).
   */
  const nodes: Array<Node<ServiceNodeData>> = useMemo((): Array<
    Node<ServiceNodeData>
  > => {
    if (view !== "map") {
      return [];
    }
    const builtNodes: Array<Node<ServiceNodeData>> = [];
    for (const [key, position] of layout.positions) {
      const entry: ServiceMapEntry | undefined = model.entryByKey.get(key);
      if (!entry) {
        continue;
      }
      const size: { width: number; height: number } | undefined =
        measuredSizes.current.get(key);
      const isBlastRadiusDimmed: boolean = Boolean(
        hoveredAdjacentNodeIds && !hoveredAdjacentNodeIds.has(key),
      );
      builtNodes.push({
        id: key,
        type: "serviceMapNode",
        position,
        className: isBlastRadiusDimmed
          ? "opacity-35 transition-opacity duration-150"
          : "transition-opacity duration-150",
        ...(size ? { width: size.width, height: size.height } : {}),
        data: {
          entry,
          // An unnamed node in the reader's words (#8260).
          label: entryLabelInLanguage(entry, translator),
          subtitle: subtitleForEntry(entry, translator),
          statusLabel: statusLabelForEntry(entry, translator),
          stats: statsForEntry(entry, props.metricsWindowSeconds, translator),
          footer: footerForEntry(entry, translator),
          dimmed: visibility.contextKeys.has(key),
          selected: selectedKey === key,
        },
      });
    }
    return builtNodes;
  }, [
    translator.language,
    layout,
    model,
    visibility,
    selectedKey,
    hoveredAdjacentNodeIds,
    props.metricsWindowSeconds,
    view,
  ]);

  const edges: Array<Edge> = useMemo((): Array<Edge> => {
    if (view !== "map") {
      return [];
    }
    return model.edges
      .filter((edge: ServiceMapEdge): boolean => {
        return layout.positions.has(edge.from) && layout.positions.has(edge.to);
      })
      .map((edge: ServiceMapEdge): Edge => {
        const color: string =
          edge.health === "unknown" ? "#94a3b8" : HEALTH_COLORS[edge.health];
        const hasMetrics: boolean = edge.calls > 0;
        const metric: ConnectionMetric =
          connectionMetric !== "none"
            ? connectionMetric
            : hoveredEdgeId === edge.id
              ? "calls"
              : "none";
        // A connection without calls says so under the pointer, not on the map.
        const label: string | undefined = hasMetrics
          ? metric !== "none"
            ? edgeLabelForMetric(
                metric,
                edge,
                props.metricsWindowSeconds,
                translator,
              )
            : undefined
          : hoveredEdgeId === edge.id
            ? wordOf(NO_CALLS_LATELY, translator)
            : undefined;
        const isConnectedToHoveredNode: boolean =
          effectiveHoveredNodeId !== null &&
          (edge.from === effectiveHoveredNodeId ||
            edge.to === effectiveHoveredNodeId);
        const edgeOpacity: number =
          effectiveHoveredNodeId !== null
            ? isConnectedToHoveredNode
              ? 1
              : 0.35
            : visibility.contextKeys.has(edge.from) &&
                visibility.contextKeys.has(edge.to)
              ? 0.35
              : 1;
        return {
          id: edge.id,
          source: edge.from,
          target: edge.to,
          type: "default",
          animated: false,
          label,
          /*
           * Keep the metric chip readable in both themes. A fixed slate fill
           * becomes dark text on the dark surface, which makes the label all
           * but disappear. The opaque, bordered background also separates a
           * label from the several colored edges that can cross behind it.
           */
          labelShowBg: true,
          labelStyle: {
            fontSize: 11,
            fill: "var(--ou-text-secondary, #4b5563)",
            fontWeight: 600,
          },
          labelBgStyle: {
            fill: "var(--ou-surface-primary, #ffffff)",
            fillOpacity: 1,
            stroke: "var(--ou-border-default, #e5e7eb)",
            strokeWidth: 1,
          },
          labelBgPadding: [6, 3],
          labelBgBorderRadius: 6,
          markerEnd: { type: MarkerType.ArrowClosed, color },
          style: {
            stroke: color,
            strokeWidth:
              edgeWidthForCalls(edge.calls) +
              (selectedEdgeId === edge.id
                ? 1.5
                : isConnectedToHoveredNode
                  ? 0.5
                  : 0),
            opacity: edgeOpacity,
          },
        };
      });
  }, [
    translator.language,
    layout,
    model,
    visibility,
    connectionMetric,
    hoveredEdgeId,
    effectiveHoveredNodeId,
    selectedEdgeId,
    props.metricsWindowSeconds,
    view,
  ]);

  /*
   * Size the canvas to the drawing, within bounds: a three-node map should
   * not float in a screen of dots, and a long column of callers should not
   * be shrunk until its text is unreadable.
   */
  let drawingHeight: number = 0;
  for (const position of layout.positions.values()) {
    drawingHeight = Math.max(drawingHeight, position.y + TOPOLOGY_NODE_HEIGHT);
  }
  const canvasHeight: number = Math.round(
    Math.min(880, Math.max(460, drawingHeight * 0.85 + 120)),
  );

  /*
   * What React Flow is given to draw. FlowViewportGuard fits the view to it
   * whenever it changes (and once React Flow has drawn it).
   */
  const drawingKey: string = nodes
    .map((node: Node<ServiceNodeData>): string => {
      return node.id;
    })
    .join("|");

  /*
   * Say so when nothing of the map is on the canvas, rather than leaving an
   * empty box — but not for the frame or two a new drawing takes to measure.
   * A hidden tab measures nothing (the browser runs no ResizeObserver for
   * it), so a map that finished loading in the background is only judged
   * once it can be seen: it is measured in the first frame back.
   */
  useEffect(() => {
    if (drawingInView || view !== "map") {
      setShowOutOfView(false);
      return undefined;
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    const judgeWhenSeen: () => void = (): void => {
      if (document.visibilityState === "hidden") {
        return;
      }
      document.removeEventListener("visibilitychange", judgeWhenSeen);
      timer = setTimeout(() => {
        setShowOutOfView(true);
      }, OUT_OF_VIEW_NOTICE_DELAY_MS);
    };
    document.addEventListener("visibilitychange", judgeWhenSeen);
    judgeWhenSeen();
    return () => {
      document.removeEventListener("visibilitychange", judgeWhenSeen);
      if (timer) {
        clearTimeout(timer);
      }
    };
  }, [drawingInView, view]);

  /*
   * Keep the notice where it can be read: in the middle of the part of the
   * canvas on screen. The canvas can be taller than the window, and now that
   * the wheel scrolls the page over it, either end of it may be off screen.
   * Written straight to the notice's style, before the first paint and on
   * every scroll frame after it, so following the page never re-renders the
   * map. The placement depends on the notice's own height, which is only
   * final once its styles are: the Dashboard's Tailwind generates the CSS
   * for a class it has not seen before a moment after the element appears.
   * So the notice is placed again whenever its size changes, after layout
   * and before paint.
   */
  useLayoutEffect(() => {
    if (!showOutOfView) {
      return undefined;
    }
    let frame: number = 0;
    const place: () => void = (): void => {
      const canvas: HTMLDivElement | null = canvasRef.current;
      const notice: HTMLDivElement | null = noticeRef.current;
      if (!canvas || !notice) {
        return;
      }
      const box: DOMRect = canvas.getBoundingClientRect();
      notice.style.top = `${noticeOffsetInCanvas(
        box.top,
        box.height,
        window.innerHeight,
        notice.offsetHeight,
        OUT_OF_VIEW_NOTICE_INSET_PX,
      )}px`;
    };
    const schedule: () => void = (): void => {
      if (!frame) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          place();
        });
      }
    };
    place();
    // Capture, so a scroll of whichever element scrolls the page counts.
    document.addEventListener("scroll", schedule, {
      capture: true,
      passive: true,
    });
    window.addEventListener("resize", schedule);
    const resized: ResizeObserver | null =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    if (resized && noticeRef.current) {
      resized.observe(noticeRef.current);
    }
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("scroll", schedule, { capture: true });
      window.removeEventListener("resize", schedule);
      resized?.disconnect();
    };
  }, [showOutOfView]);

  /*
   * Frame the whole drawing again. When React Flow cannot (it has no
   * measured node to frame), draw the canvas again from scratch: a fresh
   * React Flow measures every node and fits on its own. Either way the map
   * comes back without reloading the page.
   */
  const fitToScreen: () => void = (): void => {
    autoFrame.current = true;
    const instance: ReactFlowInstance | null = flowInstance.current;
    if (
      instance &&
      instance.fitView({ ...SERVICE_MAP_FIT_VIEW_OPTIONS, duration: 300 })
    ) {
      return;
    }
    setShowOutOfView(false);
    setCanvasGeneration((value: number): number => {
      return value + 1;
    });
  };

  const selectedEntry: ServiceMapEntry | null =
    (selectedKey && model.entryByKey.get(selectedKey)) || null;

  if (serviceCount === 0 && baseModel.inactiveServiceCount === 0) {
    return (
      <EmptyState
        id="service-map-empty"
        icon={IconProp.SquareStack}
        title="No services discovered yet"
        description="Send traces from your services with OpenTelemetry and the call graph between them will appear here automatically — no configuration needed."
        footer={
          <Link
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.TRACES_DOCUMENTATION] as Route,
            )}
            className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
          >
            {t("View telemetry setup documentation to send OpenTelemetry data")}
          </Link>
        }
      />
    );
  }

  const unconnectedEntries: Array<ServiceMapEntry> = layout.unconnectedKeys
    .map((key: string): ServiceMapEntry | undefined => {
      return model.entryByKey.get(key);
    })
    .filter((entry: ServiceMapEntry | undefined): entry is ServiceMapEntry => {
      return Boolean(entry);
    })
    .sort((a: ServiceMapEntry, b: ServiceMapEntry): number => {
      return a.label.localeCompare(b.label);
    });

  const renderNoConnections: () => ReactElement = (): ReactElement => {
    return (
      <div
        className="border-b border-gray-200 bg-gradient-to-b from-indigo-50/60 to-white px-6 py-8"
        data-testid="service-map-no-connections"
      >
        <div className="mx-auto flex max-w-3xl flex-col gap-4 sm:flex-row">
          <span className="flex h-11 w-11 flex-shrink-0 items-center justify-center rounded-xl bg-indigo-100 text-indigo-600">
            <Icon icon={IconProp.FlowDiagram} className="h-5 w-5" />
          </span>
          <div className="min-w-0">
            <h3 className="text-base font-semibold text-gray-900">
              {t("No calls between services in this time range")}
            </h3>
            <p className="mt-1 text-sm text-gray-600">
              {t(
                "Your services are reporting, but OneUptime has not seen one call another yet. Connections are discovered from telemetry every 10 minutes when any of these is true:",
              )}
            </p>
            <ul className="mt-3 space-y-2 text-sm text-gray-600">
              <li className="flex gap-2">
                <span className="mt-2 h-1.5 w-1.5 flex-shrink-0 rounded-full bg-indigo-400" />
                <span>
                  {t(
                    "Requests carry W3C trace context (the traceparent header) from one instrumented service to the next. OpenTelemetry HTTP and gRPC instrumentations do this automatically.",
                  )}
                </span>
              </li>
              <li className="flex gap-2">
                <span className="mt-2 h-1.5 w-1.5 flex-shrink-0 rounded-full bg-indigo-400" />
                <span>
                  {t(
                    "Services report client spans for the databases and APIs they call (db.system.name, server.address). Those appear as dependencies even though they send no telemetry.",
                  )}
                </span>
              </li>
              <li className="flex gap-2">
                <span className="mt-2 h-1.5 w-1.5 flex-shrink-0 rounded-full bg-indigo-400" />
                <span>
                  {t(
                    "The OneUptime Kubernetes agent runs with eBPF enabled. It observes calls between pods without any code changes.",
                  )}
                </span>
              </li>
            </ul>
            <Link
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.TRACES_DOCUMENTATION] as Route,
              )}
              className="mt-4 inline-flex text-sm font-medium text-indigo-600 hover:text-indigo-800"
            >
              {t("Set up tracing")}{" "}
              <span aria-hidden={true}>
                &nbsp;
                <DirectionArrow />
              </span>
            </Link>
          </div>
        </div>
      </div>
    );
  };

  const renderUnconnected: () => ReactElement = (): ReactElement => {
    if (unconnectedEntries.length === 0) {
      return <></>;
    }
    return (
      <section
        className="border-t border-gray-200 px-5 py-4"
        aria-label={t("Not connected")}
        data-testid="service-map-unconnected"
      >
        <h4 className="text-xs font-semibold uppercase tracking-wide text-gray-500">
          {t(
            model.edges.length === 0
              ? "Services reporting"
              : "Not connected to anything in this view",
          )}{" "}
          <span className="font-normal normal-case text-gray-500">
            ({translator.formatNumber(unconnectedEntries.length)})
          </span>
        </h4>
        <div className="mt-3 grid gap-2 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
          {unconnectedEntries.map((entry: ServiceMapEntry): ReactElement => {
            const runsOn: string | null = summarizeRunsOn(
              entry.runsOn,
              translator,
            );
            return (
              <button
                key={entry.key}
                type="button"
                data-testid="service-map-unconnected-item"
                className={`flex min-w-0 items-center gap-3 rounded-lg border px-3 py-2.5 text-left transition-colors hover:border-indigo-300 hover:bg-indigo-50 focus:outline-none focus:ring-2 focus:ring-indigo-500 ${selectedKey === entry.key ? "border-indigo-300 bg-indigo-50" : "border-gray-200 bg-white"}`}
                onClick={() => {
                  selectNode(entry.key);
                }}
              >
                <span
                  className="flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md"
                  style={{
                    color: metaForEntityType(entry.entity.entityType).color,
                    background: `${metaForEntityType(entry.entity.entityType).color}1a`,
                  }}
                >
                  <Icon icon={KIND_ICONS[entry.kind]} className="h-4 w-4" />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm font-medium text-gray-900">
                    {entryLabelInLanguage(entry, translator)}
                  </span>
                  <span className="block truncate text-xs text-gray-500">
                    {runsOn
                      ? formatInline(
                          [subtitleForEntry(entry, translator), runsOn],
                          translator,
                        )
                      : subtitleForEntry(entry, translator)}
                  </span>
                </span>
                <span
                  className="h-2 w-2 flex-shrink-0 rounded-full"
                  style={{ backgroundColor: statusColorForEntry(entry) }}
                  aria-hidden={true}
                />
              </button>
            );
          })}
        </div>
      </section>
    );
  };

  const renderTable: () => ReactElement = (): ReactElement => {
    return (
      <div className="min-w-0 w-full max-w-full">
        <div
          className="relative min-w-0 w-full max-w-full overflow-x-auto"
          data-testid="service-map-table-scroll"
          role="region"
          aria-label={t("Service directory table")}
          tabIndex={0}
        >
          {serviceListColumns.styles}
          <table
            className={`${serviceListColumns.getTableWidthClassName("w-full")} text-left text-sm`}
            data-testid="service-map-list"
            {...serviceListColumns.tableAttributes}
          >
            <thead className="border-b border-gray-200 bg-gray-50 text-xs text-gray-500">
              <tr>
                <ResizableHeaderCell
                  scope="col"
                  className="px-5 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "name",
                    t("Name"),
                    ColumnWidthKind.Name,
                  )}
                >
                  <span>{t("Name")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  scope="col"
                  className="px-4 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "status",
                    t("Status"),
                    ColumnWidthKind.Text,
                  )}
                >
                  <span>{t("Status")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  scope="col"
                  className="px-4 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "requests",
                    t("Requests"),
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{t("Requests")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  scope="col"
                  className="px-4 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "errorRate",
                    t("Error rate"),
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{t("Error rate")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  scope="col"
                  className="px-4 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "avgLatency",
                    t("Avg latency"),
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{t("Avg latency")}</span>
                </ResizableHeaderCell>
                <ResizableHeaderCell
                  scope="col"
                  className="px-4 py-3 font-medium"
                  resize={serviceListColumns.getResize(
                    "connections",
                    t("Connections"),
                    ColumnWidthKind.Whole,
                  )}
                >
                  <span>{t("Connections")}</span>
                </ResizableHeaderCell>
                <th scope="col" className="px-5 py-3 font-medium">
                  <span className="sr-only">{t("Actions")}</span>
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100">
              {pageEntries.map((entry: ServiceMapEntry): ReactElement => {
                const color: string = statusColorForEntry(entry);
                const runsOn: string | null = summarizeRunsOn(
                  entry.runsOn,
                  translator,
                );
                return (
                  <tr
                    key={entry.key}
                    className="hover:bg-gray-50"
                    data-testid="service-map-list-row"
                  >
                    <td className="px-5 py-3">
                      <div className="flex items-center gap-3">
                        <span
                          className="flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-md"
                          style={{
                            color: metaForEntityType(entry.entity.entityType)
                              .color,
                            background: `${metaForEntityType(entry.entity.entityType).color}1a`,
                          }}
                          aria-hidden={true}
                        >
                          <Icon
                            icon={KIND_ICONS[entry.kind]}
                            className="h-4 w-4"
                          />
                        </span>
                        <span className="min-w-0">
                          <button
                            type="button"
                            className="max-w-xs break-words text-left font-semibold text-gray-900 hover:text-indigo-600"
                            onClick={() => {
                              selectNode(entry.key);
                            }}
                          >
                            {entryLabelInLanguage(entry, translator)}
                          </button>
                          <span
                            className="mt-0.5 block text-xs text-gray-500"
                            data-testid="service-map-list-row-kind"
                          >
                            {runsOn
                              ? formatInline(
                                  [subtitleForEntry(entry, translator), runsOn],
                                  translator,
                                )
                              : subtitleForEntry(entry, translator)}
                          </span>
                        </span>
                      </div>
                    </td>
                    <td className="px-4 py-3">
                      <div className="flex items-center gap-2 whitespace-nowrap text-xs text-gray-700">
                        <span
                          className="h-2 w-2 shrink-0 rounded-full"
                          style={{ backgroundColor: color }}
                          aria-hidden={true}
                        />
                        {statusLabelForEntry(entry, translator)}
                      </div>
                    </td>
                    <td className="whitespace-nowrap px-4 py-3 text-gray-700">
                      {entry.inbound.calls > 0 ? (
                        formatCallRate(
                          entry.inbound.calls,
                          props.metricsWindowSeconds,
                          translator,
                        )
                      ) : (
                        <TableEmptyValue />
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-3 text-gray-700">
                      {getValueOrQuietDash(
                        formatErrorRate(
                          entry.inbound.calls,
                          entry.inbound.errors,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-3 text-gray-700">
                      {getValueOrQuietDash(
                        entry.inbound.avgDurationMs === null ? (
                          <TableEmptyValue />
                        ) : (
                          formatDurationMs(
                            entry.inbound.avgDurationMs,
                            translator,
                          )
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-3 text-xs text-gray-500">
                      {connectionsForEntry(entry, translator)}
                    </td>
                    <td className="px-5 py-3 text-right">
                      <button
                        type="button"
                        className="whitespace-nowrap text-xs font-semibold text-indigo-600 hover:text-indigo-800"
                        aria-label={translator.translateTemplate(
                          "Show on map {{name}}",
                          { name: entryLabelInLanguage(entry, translator) },
                        )}
                        onClick={() => {
                          focusOn(entry.key);
                        }}
                      >
                        {t("Show on map")}{" "}
                        <DirectionArrow isDecorative={true} />
                      </button>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        {matchedEntries.length > ROWS_PER_PAGE && (
          <div
            className="flex flex-wrap items-center justify-between gap-3 border-t border-gray-200 px-5 py-3 text-xs text-gray-500"
            data-testid="service-map-pagination"
          >
            <p>
              {translator.translateTemplate(
                "Showing {{first}}–{{last}} of {{total}}",
                {
                  first: translator.formatNumber(
                    currentPage * ROWS_PER_PAGE + 1,
                  ),
                  last: translator.formatNumber(
                    Math.min(
                      (currentPage + 1) * ROWS_PER_PAGE,
                      matchedEntries.length,
                    ),
                  ),
                  total: translator.formatNumber(matchedEntries.length),
                },
              )}
            </p>
            <div className="flex items-center gap-3">
              <button
                type="button"
                aria-label={t("Previous page")}
                disabled={currentPage === 0}
                className={`rounded-md border border-gray-200 px-3 py-1.5 font-medium text-gray-700 ${getHandDrawnButtonStateClassName(
                  {
                    isLocked: currentPage === 0,
                    hoverClassName: "hover:bg-gray-50",
                  },
                )}`}
                onClick={() => {
                  setPage(currentPage - 1);
                }}
              >
                {t("Previous")}
              </button>
              <span>
                {translator.translateTemplate("Page {{current}} of {{total}}", {
                  current: translator.formatNumber(currentPage + 1),
                  total: translator.formatNumber(pageCount),
                })}
              </span>
              <button
                type="button"
                aria-label={t("Next page")}
                disabled={currentPage >= pageCount - 1}
                className={`rounded-md border border-gray-200 px-3 py-1.5 font-medium text-gray-700 ${getHandDrawnButtonStateClassName(
                  {
                    isLocked: currentPage >= pageCount - 1,
                    hoverClassName: "hover:bg-gray-50",
                  },
                )}`}
                onClick={() => {
                  setPage(currentPage + 1);
                }}
              >
                {t("Next")}
              </button>
            </div>
          </div>
        )}
      </div>
    );
  };

  const renderMap: () => ReactElement = (): ReactElement => {
    return (
      <>
        {model.edges.length === 0 ? (
          renderNoConnections()
        ) : layout.positions.size === 0 ? (
          <div
            className="border-b border-gray-200 px-6 py-10 text-center text-sm text-gray-500"
            data-testid="service-map-nothing-connected"
          >
            {t(
              "None of the services in this view are connected. Clear the filters to see the whole map.",
            )}
          </div>
        ) : (
          <>
            <div className="flex flex-wrap items-center gap-3 border-b border-gray-200 px-5 py-3">
              <div className="flex items-center gap-2 text-xs text-gray-600">
                <span aria-hidden={true}>{t("Connection labels")}</span>
                <Dropdown
                  className={TOPOLOGY_LINE_LABEL_DROPDOWN_CLASS_NAME}
                  options={connectionMetricOptions}
                  value={findDropdownOption(
                    connectionMetricOptions,
                    connectionMetric,
                  )}
                  isClearable={false}
                  ariaLabel={t("Connection labels")}
                  isAriaLabelTranslated={true}
                  onChange={(
                    next: DropdownValue | Array<DropdownValue> | null,
                  ): void => {
                    const picked: string | null = readPickedDropdownValue(next);

                    if (picked !== null) {
                      setConnectionMetric(picked as ConnectionMetric);
                    }
                  }}
                />
              </div>
              <div className="ml-auto flex flex-wrap items-center gap-3">
                <span
                  className="text-xs text-gray-500"
                  data-testid="service-map-zoom-hint"
                >
                  {t("Ctrl + scroll or pinch to zoom")}
                </span>
                {nodes.length >= MIN_NODES_FOR_MINIMAP && (
                  <button
                    type="button"
                    data-testid="service-map-minimap-toggle"
                    aria-pressed={showMiniMap}
                    className={`rounded-md border px-3 py-1.5 text-xs font-medium ${
                      showMiniMap
                        ? "border-indigo-200 bg-indigo-50 text-indigo-700"
                        : "border-gray-200 bg-white text-gray-600 hover:bg-gray-50"
                    }`}
                    onClick={() => {
                      setShowMiniMap((current: boolean): boolean => {
                        return !current;
                      });
                    }}
                  >
                    {t(showMiniMap ? "Hide minimap" : "Show minimap")}
                  </button>
                )}
                <button
                  type="button"
                  data-testid="service-map-fit"
                  className="rounded-md border border-gray-200 px-3 py-1.5 text-xs font-medium text-gray-600 hover:bg-gray-50"
                  onClick={fitToScreen}
                >
                  {t("Fit to screen")}
                </button>
              </div>
            </div>
            <div
              ref={canvasRef}
              style={{ height: canvasHeight, width: "100%" }}
              className="relative bg-slate-50"
              data-testid="service-map-canvas"
            >
              <ReactFlow
                key={canvasGeneration}
                nodes={nodes}
                edges={edges}
                nodeTypes={NODE_TYPES}
                onNodesChange={onNodesChange}
                minZoom={0.1}
                maxZoom={1.5}
                translateExtent={panExtent}
                /*
                 * A map inside a page. The wheel scrolls the page, as it does
                 * everywhere else on it; Ctrl + scroll or a pinch zooms. React
                 * Flow's defaults took every wheel event over the canvas and
                 * zoomed about the pointer, which on a large project's narrow
                 * column of cards zoomed the whole map out of view (#4117).
                 * A double-click no longer zooms, and cards are not dragged:
                 * they have nowhere to go, and holding one past the edge only
                 * panned the map away.
                 */
                zoomOnScroll={false}
                preventScrolling={false}
                zoomOnDoubleClick={false}
                nodesDraggable={false}
                proOptions={{ hideAttribution: true }}
                nodesConnectable={false}
                elementsSelectable={true}
                onMoveStart={(
                  _event: MouseEvent | TouchEvent,
                  viewport: Viewport,
                ) => {
                  gestureStart.current = viewport;
                }}
                onMoveEnd={(
                  _event: MouseEvent | TouchEvent,
                  viewport: Viewport,
                ) => {
                  /*
                   * Only a gesture that moved the view takes it from the
                   * automatic framing (see hasViewportMoved): a press on a
                   * fitted large map moves nothing yet is reported as a
                   * move, a floating-point ulp away, and the slip of a click
                   * pans a smaller map a pixel or two.
                   */
                  const start: FlowViewportPosition | null =
                    gestureStart.current;
                  gestureStart.current = null;
                  if (!start || hasViewportMoved(start, viewport)) {
                    autoFrame.current = false;
                  }
                }}
                onNodeClick={(_event: React.MouseEvent, node: Node) => {
                  selectNode(node.id);
                }}
                onNodeMouseEnter={(_event: React.MouseEvent, node: Node) => {
                  setHoveredNodeId(node.id);
                }}
                onNodeMouseLeave={() => {
                  setHoveredNodeId(null);
                }}
                onEdgeClick={(_event: React.MouseEvent, edge: Edge) => {
                  setSelectedTarget(null);
                  setSelectedEdgeId(edge.id);
                }}
                onEdgeMouseEnter={(_event: React.MouseEvent, edge: Edge) => {
                  setHoveredEdgeId(edge.id);
                }}
                onEdgeMouseLeave={() => {
                  setHoveredEdgeId(null);
                }}
              >
                <Controls
                  showInteractive={false}
                  fitViewOptions={SERVICE_MAP_FIT_VIEW_OPTIONS}
                  onZoomIn={() => {
                    autoFrame.current = false;
                  }}
                  onZoomOut={() => {
                    autoFrame.current = false;
                  }}
                  onFitView={() => {
                    autoFrame.current = true;
                  }}
                />
                {nodes.length >= MIN_NODES_FOR_MINIMAP && showMiniMap && (
                  <MiniMap
                    position="bottom-right"
                    pannable={true}
                    zoomable={true}
                    nodeStrokeWidth={3}
                    nodeColor={(node: Node<ServiceNodeData>): string => {
                      return node.data?.entry
                        ? statusColorForEntry(node.data.entry)
                        : STATUS_COLORS.isolated;
                    }}
                    maskColor={MINIMAP_MASK_COLOR}
                    ariaLabel={t("Service map minimap")}
                    style={{
                      backgroundColor: "var(--ou-surface-primary, #ffffff)",
                      border: "1px solid var(--ou-border-default, #e5e7eb)",
                      borderRadius: 8,
                    }}
                  />
                )}
                <Background
                  variant={BackgroundVariant.Dots}
                  gap={22}
                  size={1}
                  color="var(--ou-chart-grid, #cbd5e1)"
                />
                <FlowViewportGuard
                  drawingKey={drawingKey}
                  fitViewOptions={SERVICE_MAP_FIT_VIEW_OPTIONS}
                  autoFrame={autoFrame}
                  panMargin={SERVICE_MAP_PAN_MARGIN}
                  onInstance={onFlowInstance}
                  onExtentChange={setPanExtent}
                  onDrawingInViewChange={setDrawingInView}
                />
              </ReactFlow>
              {showOutOfView && (
                /*
                 * On the canvas's start side - its left, or its right on a
                 * page read right to left - clear of a drawer, which opens
                 * at the page's end, and as high as the part of the canvas
                 * on screen puts it (its top is set by the layout effect
                 * above).
                 */
                <div
                  className="pointer-events-none absolute inset-0 z-10 overflow-hidden"
                  data-testid="service-map-out-of-view"
                >
                  <div
                    ref={noticeRef}
                    role="status"
                    className="pointer-events-auto absolute flex flex-wrap items-center justify-center gap-3 rounded-lg border border-gray-200 bg-white px-4 py-3 text-sm text-gray-700 shadow-sm"
                    style={{
                      insetInlineStart: OUT_OF_VIEW_NOTICE_INSET_PX,
                      maxWidth: `calc(100% - ${2 * OUT_OF_VIEW_NOTICE_INSET_PX}px)`,
                    }}
                  >
                    <span>{t("The map is out of view.")}</span>
                    <Button
                      title="Fit to screen"
                      buttonStyle={ButtonStyleType.PRIMARY}
                      buttonSize={ButtonSize.Small}
                      onClick={fitToScreen}
                    />
                  </div>
                </div>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-x-5 gap-y-2 border-t border-gray-200 px-5 py-3 text-xs text-gray-500">
              {(
                [
                  "healthy",
                  "degraded",
                  "critical",
                  "entry",
                  "isolated",
                ] as Array<ServiceMapStatus>
              ).map((status: ServiceMapStatus): ReactElement => {
                return (
                  <span
                    key={status}
                    className="inline-flex items-center gap-1.5"
                  >
                    <span
                      className="h-2 w-2 rounded-full"
                      style={{ backgroundColor: STATUS_COLORS[status] }}
                      aria-hidden={true}
                    />
                    {t(SERVICE_STATUS_LABELS[status])}
                  </span>
                );
              })}
              <span className="ml-auto">
                {t(
                  "Arrows point from caller to callee · thicker lines carry more requests",
                )}
              </span>
            </div>
          </>
        )}
        {renderUnconnected()}
      </>
    );
  };

  const selectedEdge: ServiceMapEdge | undefined = selectedEdgeId
    ? model.edges.find((edge: ServiceMapEdge): boolean => {
        return edge.id === selectedEdgeId;
      })
    : undefined;

  const trafficFor: (entry: ServiceMapEntry) => EntityTrafficSummary = (
    entry: ServiceMapEntry,
  ): EntityTrafficSummary => {
    return {
      inbound: entry.inbound,
      outbound: entry.outbound,
      statusLabel: statusLabelForEntry(entry, translator),
      statusColor: statusColorForEntry(entry),
      subtitle: subtitleForEntry(entry, translator),
    };
  };

  const summaryTiles: Array<{
    label: string;
    value: number;
    detail: string;
    icon: IconProp;
    warnsWhenAny: boolean;
  }> = [
    {
      label: translationKey("Services"),
      value: serviceCount,
      detail:
        baseModel.inactiveServiceCount > 0 && !props.includeInactive
          ? translator.translatePlural(
              INACTIVE_NOT_SHOWN,
              baseModel.inactiveServiceCount,
            )
          : t("Reporting in this time range"),
      icon: IconProp.SquareStack,
      warnsWhenAny: false,
    },
    {
      label: translationKey("Dependencies"),
      value: dependencyCount,
      detail: t("Databases and APIs your services call"),
      icon: IconProp.Database,
      warnsWhenAny: false,
    },
    {
      label: translationKey("Connections"),
      value: model.edges.length,
      detail: t("Distinct caller → callee pairs"),
      icon: IconProp.FlowDiagram,
      warnsWhenAny: false,
    },
    {
      label: translationKey("Need attention"),
      value: attentionCount,
      detail: t("Errors, incidents or alerts"),
      icon: IconProp.Alert,
      warnsWhenAny: true,
    },
  ];

  return (
    <div
      className="min-w-0 w-full max-w-full"
      data-testid="service-map-explorer"
    >
      <div
        className="mb-5 grid min-w-0 w-full max-w-full grid-cols-2 gap-3 xl:grid-cols-4"
        data-testid="service-map-summary"
      >
        {summaryTiles.map(
          (stat: {
            label: string;
            value: number;
            detail: string;
            icon: IconProp;
            warnsWhenAny: boolean;
          }): ReactElement => {
            const warn: boolean = stat.warnsWhenAny && stat.value > 0;
            if (stat.warnsWhenAny) {
              return (
                <button
                  key={stat.label}
                  type="button"
                  aria-pressed={attentionOnly}
                  data-testid="service-map-attention-kpi"
                  className={`min-w-0 w-full rounded-xl border px-5 py-4 text-left transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    attentionOnly
                      ? "border-amber-300 bg-amber-50/70 ring-1 ring-amber-300"
                      : "border-gray-200 bg-white hover:border-amber-300 hover:bg-amber-50/30"
                  }`}
                  onClick={() => {
                    setAttentionOnly(!attentionOnly);
                  }}
                >
                  <span className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium text-gray-500">
                      {t(stat.label)}
                    </span>
                    <Icon
                      icon={stat.icon}
                      className={`h-4 w-4 ${warn || attentionOnly ? "text-amber-500" : "text-indigo-400"}`}
                    />
                  </span>
                  <span
                    className={`mt-2 block text-3xl font-semibold tracking-tight ${warn ? "text-amber-600" : "text-gray-900"}`}
                  >
                    {translator.formatNumber(stat.value)}
                  </span>
                  <span className="mt-1 block truncate text-xs text-gray-500">
                    {stat.detail}
                  </span>
                </button>
              );
            }
            return (
              <div
                key={stat.label}
                className="min-w-0 rounded-xl border border-gray-200 bg-white px-5 py-4"
              >
                <div className="flex items-center justify-between gap-2">
                  <p className="text-xs font-medium text-gray-500">
                    {t(stat.label)}
                  </p>
                  <Icon
                    icon={stat.icon}
                    className={`h-4 w-4 ${warn ? "text-amber-500" : "text-indigo-400"}`}
                  />
                </div>
                <p
                  className={`mt-2 text-3xl font-semibold tracking-tight ${warn ? "text-amber-600" : "text-gray-900"}`}
                >
                  {translator.formatNumber(stat.value)}
                </p>
                <p className="mt-1 truncate text-xs text-gray-500">
                  {stat.detail}
                </p>
              </div>
            );
          },
        )}
      </div>

      <div className="min-w-0 w-full max-w-full overflow-hidden rounded-xl border border-gray-200 bg-white">
        <div className="flex flex-col gap-4 border-b border-gray-200 px-5 py-4 lg:flex-row lg:items-center">
          <div className="min-w-0 flex-1">
            <h3 className="text-base font-semibold text-gray-900">
              {t("Service dependencies")}
            </h3>
            <p className="mt-1 text-sm text-gray-500">
              {t(
                "Who calls whom, how much, and how healthy those calls are. Select anything for details.",
              )}
            </p>
          </div>
          <div
            className="inline-flex max-w-full self-start rounded-lg bg-gray-100 p-1"
            role="group"
            aria-label={t("Service view")}
          >
            {(["map", "list"] as Array<ServiceView>).map(
              (option: ServiceView): ReactElement => {
                return (
                  <button
                    key={option}
                    type="button"
                    data-testid={`service-map-view-${option}`}
                    aria-pressed={view === option}
                    className={`flex min-w-0 items-center gap-2 rounded-md px-3 py-2 text-sm font-medium transition-colors sm:px-4 ${view === option ? "bg-white text-indigo-700 shadow-sm" : "text-gray-600 hover:text-gray-900"}`}
                    onClick={() => {
                      changeView(option);
                    }}
                  >
                    <Icon
                      icon={
                        option === "map"
                          ? IconProp.FlowDiagram
                          : IconProp.TableCells
                      }
                      className="h-4 w-4"
                    />
                    {t(option === "map" ? "Map" : "Table")}
                  </button>
                );
              },
            )}
          </div>
        </div>

        <div className="flex flex-col gap-3 border-b border-gray-200 px-5 py-3 md:flex-row md:items-center">
          <div className="min-w-0 w-full md:w-80">
            <Input
              isSearchOrFilter={true}
              dataTestId="service-map-search"
              ariaLabel={t("Search services")}
              placeholder="Search services and dependencies"
              value={searchText}
              onChange={(value: string) => {
                setSearchText(value);
              }}
            />
          </div>
          <button
            type="button"
            data-testid="service-map-attention-filter"
            aria-pressed={attentionOnly}
            className={`inline-flex items-center justify-center gap-2 rounded-lg border px-3 py-2 text-sm font-medium ${attentionOnly ? "border-amber-300 bg-amber-50 text-amber-800" : "border-gray-200 bg-white text-gray-600 hover:bg-gray-50"}`}
            onClick={() => {
              setAttentionOnly(!attentionOnly);
            }}
          >
            <span
              className="h-2 w-2 rounded-full bg-amber-500"
              aria-hidden={true}
            />
            {t("Needs attention")}
            <span className="rounded bg-gray-100 px-1.5 text-xs text-gray-600">
              {translator.formatNumber(attentionCount)}
            </span>
          </button>
          {(searchText.trim() || effectiveFocusKey || attentionOnly) && (
            <button
              type="button"
              className="text-sm font-medium text-indigo-600 hover:text-indigo-800"
              onClick={resetFilters}
              data-testid="service-map-reset-filters"
            >
              {t("Reset filters")}
            </button>
          )}
          <p
            className="text-xs text-gray-500 md:ml-auto"
            role="status"
            aria-live="polite"
            data-testid="service-map-result-count"
          >
            {formatInline(
              [
                translator.translatePlural(
                  SHOWN_OF_ITEMS,
                  model.entries.length,
                  { shown: translator.formatNumber(matchedEntries.length) },
                ),
                ...(view === "map" && visibility.contextKeys.size > 0
                  ? [
                      translator.translatePlural(
                        CONNECTED_FOR_CONTEXT,
                        visibility.contextKeys.size,
                      ),
                    ]
                  : []),
              ],
              translator,
            )}
          </p>
        </div>

        {effectiveFocusKey && (
          <div className="flex flex-wrap items-center gap-2 border-b border-indigo-100 bg-indigo-50 px-5 py-3 text-sm text-indigo-800">
            <span data-testid="service-map-focus-sentence">
              <TranslatedSentence
                template="Direct connections of {{name}}"
                slots={{
                  name: (
                    <strong>
                      {model.entryByKey.get(effectiveFocusKey)?.label ||
                        effectiveFocusKey}
                    </strong>
                  ),
                }}
              />
            </span>
            <button
              type="button"
              data-testid="service-map-clear-focus"
              className="ml-auto font-medium hover:underline"
              onClick={() => {
                setFocusKey(null);
              }}
            >
              {t("Show everything")}
            </button>
          </div>
        )}

        {view === "list" &&
          !viewChoice &&
          model.entries.length > MAX_NODES_FOR_DEFAULT_MAP && (
            <div className="border-b border-gray-200 bg-gray-50 px-5 py-2 text-xs text-gray-500">
              {t(
                "This project has too many services to draw at once. Search, or use “Show on map” on a row, to see a readable map of part of it.",
              )}
            </div>
          )}

        {matchedEntries.length === 0 ? (
          <div
            className="px-6 py-16 text-center"
            data-testid="service-map-no-results"
          >
            <h3 className="text-base font-semibold text-gray-900">
              {t("No services match your filters")}
            </h3>
            <p className="mt-2 text-sm text-gray-500">
              {t(
                serviceCount === 0
                  ? "No service reported in the selected time range. Pick a longer range or show inactive resources."
                  : "Try a different name or clear your filters to see everything.",
              )}
            </p>
            {(searchText.trim() || effectiveFocusKey || attentionOnly) && (
              <Button
                title="Clear filters"
                buttonStyle={ButtonStyleType.PRIMARY}
                className="mt-5"
                onClick={resetFilters}
              />
            )}
          </div>
        ) : view === "list" ? (
          renderTable()
        ) : (
          renderMap()
        )}
      </div>

      {selectedTarget && (
        <EntityDetailPanel
          entity={selectedTarget}
          rangeStart={props.rangeStart}
          traffic={selectedEntry ? trafficFor(selectedEntry) : undefined}
          incidentStatus={
            selectedEntry && selectedEntry.kind === "service"
              ? operationalStatuses.get(selectedEntry.label.toLowerCase()) ||
                null
              : null
          }
          metricsWindowSeconds={props.metricsWindowSeconds}
          onSelectEntity={selectFromDrawer}
          onClose={() => {
            setSelectedTarget(null);
          }}
          onFocus={
            /* Only a node of the map can be focused on it. */
            selectedEntry
              ? (entityKey: string) => {
                  focusOn(entityKey);
                }
              : undefined
          }
          focusButtonLabel={translationKey("Show its connections")}
          onOpenInfrastructure={openInfrastructureFromDrawer}
        />
      )}

      {selectedEdge &&
        model.entryByKey.get(selectedEdge.from) &&
        model.entryByKey.get(selectedEdge.to) && (
          <EdgeDetailPanel
            key={selectedEdge.id}
            fromEntity={model.entryByKey.get(selectedEdge.from)!.entity}
            toEntity={model.entryByKey.get(selectedEdge.to)!.entity}
            relationship={selectedEdge.relationship}
            timeRange={props.timeRange}
            metricsWindowSeconds={props.metricsWindowSeconds}
            onClose={() => {
              setSelectedEdgeId(null);
            }}
          />
        )}
    </div>
  );
};

export default ServiceMapGraph;
