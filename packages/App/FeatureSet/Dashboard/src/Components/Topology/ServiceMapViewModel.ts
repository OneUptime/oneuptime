import EntityRelationshipType from "Common/Types/Telemetry/EntityRelationshipType";
import EntityType from "Common/Types/Telemetry/EntityType";
import {
  PLACEMENT_RELATIONSHIP_TYPES,
  SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS,
} from "Common/Types/Topology/TopologyTypeRules";
import { Translator, translationKey } from "Common/Types/Translator";
import computeLayeredLayout, {
  LayoutPoint,
} from "../../Utils/LayeredGraphLayout";
import { ServiceOperationalStatus } from "./OperationalOverlay";
import { isEntityActive } from "./TopologyActivity";
import { countOfType, formatCountLine } from "./TopologyCounts";
import {
  TopologyEntity,
  TopologyRelationship,
  TopologyRunsOnCount,
  TopologyRunsOnCounts,
} from "./TopologyData";
import {
  SERVICE_MAP_TOLERATED_ERROR_RATE,
  TrafficHealth,
  healthForErrorRate,
  metaForEntityType,
} from "./TopologyMeta";

/*
 * The Service Map's view model: what the map is about, computed once from the
 * topology snapshot and never from what is currently filtered, so searching
 * or focusing can never change a node's health.
 *
 * Nodes are the project's services plus everything they were seen calling —
 * databases, remote APIs, brokers and manually registered external services.
 * A service map without its datastores hides exactly the dependency most
 * incidents are about.
 *
 * The page feeds it the Service Map payload of the Topology API: every
 * service, what services call, their depends-on rows and how many resources
 * of each type every service runs on — never the pods and hosts themselves.
 */

export type ServiceMapNodeKind = "service" | "database" | "remote" | "external";

/*
 * What a node is doing, in words a person can act on. A service nothing
 * calls is not "unknown" — a frontend or a scheduled job is supposed to have
 * no callers — so a node that only makes calls is an entry point.
 */
export type ServiceMapStatus =
  | "healthy"
  | "degraded"
  | "critical"
  | "entry"
  | "isolated";

// Each looked up where it is drawn (statusLabelForEntry, the legend).
export const SERVICE_STATUS_LABELS: Record<ServiceMapStatus, string> = {
  healthy: translationKey("Healthy"),
  degraded: translationKey("Some errors"),
  critical: translationKey("High error rate"),
  entry: translationKey("Entry point"),
  isolated: translationKey("No calls observed"),
};

// What the map calls a service, or a dependency, that reported no name.
export const UNNAMED_SERVICE: string = translationKey("Unnamed service");

export const UNNAMED_DEPENDENCY: string = translationKey("Unnamed dependency");

/*
 * A node's name as the map draws it: an unnamed service's or dependency's
 * in the reader's language, any other as the entity reported it.
 */
export function entryLabelInLanguage(
  entry: Pick<ServiceMapEntry, "label" | "isUnnamed">,
  translator: Translator,
): string {
  return entry.isUnnamed
    ? translator.translateText(entry.label) || entry.label
    : entry.label;
}

export interface TrafficTotals {
  calls: number;
  errors: number;
  /** Call-weighted average, or null when no call reported a duration. */
  avgDurationMs: number | null;
}

/** How many resources of one type a service runs on. */
export interface ServiceMapRunsOn {
  entityType: string;
  count: number;
}

export interface ServiceMapEntry {
  entity: TopologyEntity;
  key: string;
  label: string;
  kind: ServiceMapNodeKind;
  /** "Service", "Database", "Remote Service", ... */
  typeLabel: string;
  /** Language, database engine or protocol when known: "Node.js", "PostgreSQL". */
  detailLabel: string | null;
  /*
   * The attribute value detailLabel was resolved from, as reported
   * ("eventhubs", "aws.sns", "nodejs"). Search matches it as well as the
   * label: a broker node is named after its host, so once "eventhubs" reads
   * as "Azure Event Hubs" this is the only place the value its telemetry
   * carries is left to be found by.
   */
  detailValue: string | null;
  /*
   * An entity that reported no display name: its label is then
   * UNNAMED_SERVICE or UNNAMED_DEPENDENCY, the product's English, which the
   * map draws in the reader's language (entryLabelInLanguage) - not as
   * written, as a service's own name is (#8260).
   */
  isUnnamed?: boolean | undefined;
  inbound: TrafficTotals;
  outbound: TrafficTotals;
  callers: number;
  dependencies: number;
  /** Health of the calls this node answered. */
  health: TrafficHealth;
  status: ServiceMapStatus;
  incidentCount: number;
  incidentColor: string | null;
  alertCount: number;
  alertColor: string | null;
  needsAttention: boolean;
  /*
   * What this service runs on, by type, most first (empty for anything that
   * is not a service). Counts only resources that reported in the range
   * unless inactive resources are shown.
   */
  runsOn: Array<ServiceMapRunsOn>;
}

export interface ServiceMapEdge {
  id: string;
  from: string;
  to: string;
  relationship: TopologyRelationship;
  calls: number;
  errors: number;
  avgDurationMs: number | null;
  health: TrafficHealth;
}

export interface ServiceMapModel {
  entries: Array<ServiceMapEntry>;
  entryByKey: Map<string, ServiceMapEntry>;
  edges: Array<ServiceMapEdge>;
  /** The `depends-on` rows the edges were built from. */
  relationships: Array<TopologyRelationship>;
  /** Services left out because they did not report in the selected range. */
  inactiveServiceCount: number;
}

export interface ServiceMapVisibility {
  matchedKeys: Set<string>;
  visibleKeys: Set<string>;
  contextKeys: Set<string>;
  effectiveFocusKey: string | null;
}

export interface BuildServiceMapOptions {
  statuses?: Map<string, ServiceOperationalStatus> | undefined;
  /** Start of the selected time range; omit to treat everything as active. */
  rangeStart?: Date | undefined;
  includeInactive?: boolean | undefined;
  /*
   * What each service runs on, counted by the server over the whole
   * inventory. The Service Map payload carries no pods or hosts, so when
   * given this is the only source of `runsOn`; without it `runsOn` is
   * counted from the runs-on / hosted-on rows in `relationships`.
   */
  runsOnCounts?: TopologyRunsOnCounts | undefined;
}

const DEPENDENCY_KIND_BY_TYPE: Partial<Record<string, ServiceMapNodeKind>> = {
  [EntityType.Service]: "service",
  [EntityType.Database]: "database",
  [EntityType.ExternalDatabase]: "database",
  [EntityType.RemoteService]: "remote",
  [EntityType.ServerlessFunction]: "remote",
  [EntityType.ExternalService]: "external",
};

/*
 * The one friendly name below that is a word rather than a product's name:
 * a browser (RUM) service's runtime. The map draws it in the reader's
 * language (detailLabelInLanguage): "سرویس • مرورگر", never "سرویس •
 * Browser" (#8260). Every other label is a product's name and reads as
 * written - a lookup of them all would turn "Go" into German "Los".
 */
export const BROWSER_DETAIL_LABEL: string = translationKey("Browser");

const DETAIL_LABELS_IN_PRODUCT_WORDS: ReadonlySet<string> = new Set<string>([
  BROWSER_DETAIL_LABEL,
]);

// A node's detail label as the map draws it (see BROWSER_DETAIL_LABEL).
export function detailLabelInLanguage(
  label: string,
  translator: Translator,
): string {
  return DETAIL_LABELS_IN_PRODUCT_WORDS.has(label)
    ? translator.translateText(label) || label
    : label;
}

/*
 * Friendly names for the values semconv puts in these attributes: each a
 * product's name, drawn as written, but the browser's runtime (above).
 */
export const DETAIL_LABELS: Readonly<Record<string, string>> = {
  nodejs: "Node.js",
  webjs: BROWSER_DETAIL_LABEL,
  python: "Python",
  java: "Java",
  go: "Go",
  dotnet: ".NET",
  ruby: "Ruby",
  php: "PHP",
  rust: "Rust",
  cpp: "C++",
  erlang: "Erlang",
  swift: "Swift",
  postgresql: "PostgreSQL",
  mysql: "MySQL",
  mariadb: "MariaDB",
  mssql: "SQL Server",
  "microsoft.sql_server": "SQL Server",
  oracle: "Oracle",
  redis: "Redis",
  valkey: "Valkey",
  memcached: "Memcached",
  mongodb: "MongoDB",
  clickhouse: "ClickHouse",
  elasticsearch: "Elasticsearch",
  opensearch: "OpenSearch",
  cassandra: "Cassandra",
  dynamodb: "DynamoDB",
  "aws.dynamodb": "DynamoDB",
  sqlite: "SQLite",
  /*
   * Messaging systems. A broker node carries its messaging.system twice —
   * as messaging.system and as network.protocol.name (see
   * ServiceDependencyDiscovery) — lowercased on the server, so only
   * lowercase keys can ever match. Every value the semantic conventions
   * name is here, plus the spellings instrumentations really send: the
   * azure_* values of semconv 1.24 (renamed in 1.25), AmazonSQS from older
   * Java agents and Go otelaws, aws.sqs from Python (and older JS),
   * aws_sns from Go otelaws, nats from the Java agent, bullmq from BullMQ
   * queues (OneUptime's own included), and the other aliases the Queues
   * catalog folds into the same systems.
   */
  kafka: "Kafka",
  rabbitmq: "RabbitMQ",
  activemq: "ActiveMQ",
  artemis: "ActiveMQ",
  activemq_artemis: "ActiveMQ",
  jms: "JMS",
  "aws.sqs": "Amazon SQS",
  aws_sqs: "Amazon SQS",
  amazonsqs: "Amazon SQS",
  sqs: "Amazon SQS",
  "aws.sns": "Amazon SNS",
  aws_sns: "Amazon SNS",
  amazonsns: "Amazon SNS",
  sns: "Amazon SNS",
  gcp_pubsub: "Pub/Sub",
  "gcp.pubsub": "Pub/Sub",
  google_pubsub: "Pub/Sub",
  pubsub: "Pub/Sub",
  servicebus: "Azure Service Bus",
  azure_servicebus: "Azure Service Bus",
  "azure.servicebus": "Azure Service Bus",
  "microsoft.servicebus": "Azure Service Bus",
  eventhubs: "Azure Event Hubs",
  azure_eventhubs: "Azure Event Hubs",
  "azure.eventhubs": "Azure Event Hubs",
  "microsoft.eventhub": "Azure Event Hubs",
  eventgrid: "Azure Event Grid",
  azure_eventgrid: "Azure Event Grid",
  "azure.eventgrid": "Azure Event Grid",
  "microsoft.eventgrid": "Azure Event Grid",
  pulsar: "Pulsar",
  apache_pulsar: "Pulsar",
  rocketmq: "RocketMQ",
  nats: "NATS",
  jetstream: "NATS",
  bullmq: "BullMQ",
  http: "HTTP",
  grpc: "gRPC",
};

/*
 * The friendly name for a raw attribute value, or the value as reported when
 * there is none. Own keys only: the value comes off the wire, and a plain
 * lookup hands back Object.prototype members for "constructor",
 * "__proto__" or "toString" — a function or an object, which the map would
 * then print as the node's subtitle and search.
 */
function friendlyDetailLabel(raw: string): string {
  const key: string = raw.toLowerCase();
  const label: string | undefined = Object.prototype.hasOwnProperty.call(
    DETAIL_LABELS,
    key,
  )
    ? DETAIL_LABELS[key]
    : undefined;
  return typeof label === "string" && label ? label : raw;
}

function readAttribute(entity: TopologyEntity, key: string): string | null {
  const bags: Array<unknown> = [
    entity.descriptiveAttributes,
    entity.identifyingAttributes,
  ];
  for (const bag of bags) {
    const value: unknown = (bag as Record<string, unknown> | undefined)?.[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return null;
}

/*
 * The first of SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS the entity has (the
 * descriptive value before the identifying one), trimmed but otherwise as
 * reported. The server ships exactly those keys, so the list is shared
 * rather than repeated here.
 */
export function detailValueForEntity(entity: TopologyEntity): string | null {
  for (const key of SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS) {
    const raw: string | null = readAttribute(entity, key);
    if (raw) {
      return raw;
    }
  }
  return null;
}

/*
 * The label a node shows for its detail value: the value's friendly name,
 * the value as reported when it has none, and null when there is no value.
 * buildServiceMapModel and detailLabelForEntity both label through here, so
 * the map shows exactly what detailLabelForEntity returns.
 */
function detailLabelForValue(value: string | null): string | null {
  return value ? friendlyDetailLabel(value) : null;
}

/* detailValueForEntity's value under its friendly name, when it has one. */
export function detailLabelForEntity(entity: TopologyEntity): string | null {
  return detailLabelForValue(detailValueForEntity(entity));
}

export function kindForEntityType(
  entityType: string | undefined,
): ServiceMapNodeKind {
  return DEPENDENCY_KIND_BY_TYPE[entityType || ""] || "remote";
}

function emptyTotals(): TrafficTotals {
  return { calls: 0, errors: 0, avgDurationMs: null };
}

function addTraffic(
  totals: TrafficTotals,
  relationship: TopologyRelationship,
): void {
  const calls: number = Math.max(0, relationship.callCount || 0);
  if (calls <= 0) {
    return;
  }
  const duration: number | undefined = relationship.avgDurationMs;
  if (typeof duration === "number" && duration >= 0) {
    const weighted: number =
      (totals.avgDurationMs || 0) * totals.calls + duration * calls;
    totals.avgDurationMs = weighted / (totals.calls + calls);
  }
  totals.calls += calls;
  totals.errors += Math.max(0, relationship.errorCount || 0);
}

/*
 * By the calls of the latest minutes alone: a connection that had none in
 * them stays on the map, and says nothing of how its two ends are now.
 */
function statusFor(entry: ServiceMapEntry): ServiceMapStatus {
  if (entry.inbound.calls > 0) {
    return entry.health === "critical"
      ? "critical"
      : entry.health === "degraded"
        ? "degraded"
        : "healthy";
  }
  return entry.outbound.calls > 0 ? "entry" : "isolated";
}

/*
 * Most first, then by type so equal counts always read in the same order:
 * "12 pods · 3 hosts".
 */
function sortRunsOn(runsOn: Array<ServiceMapRunsOn>): Array<ServiceMapRunsOn> {
  return runsOn.sort((a: ServiceMapRunsOn, b: ServiceMapRunsOn): number => {
    return b.count - a.count || a.entityType.localeCompare(b.entityType);
  });
}

function runsOnFromTypeCounts(
  byType: Map<string, number>,
): Array<ServiceMapRunsOn> {
  return sortRunsOn(
    Array.from(byType.entries()).map(
      ([entityType, count]: [string, number]): ServiceMapRunsOn => {
        return { entityType, count };
      },
    ),
  );
}

/*
 * The server's per-type counts for one service: resources that reported in
 * the range, or all of them when inactive resources are shown. This mirrors
 * `isActive` below — without a range start everything counts as active, so
 * the total is the active count. Types it counted nothing for are dropped.
 */
function runsOnFromCounts(
  counts: Array<TopologyRunsOnCount> | undefined,
  countEverything: boolean,
): Array<ServiceMapRunsOn> {
  const byType: Map<string, number> = new Map<string, number>();
  for (const count of counts || []) {
    const value: number = Math.max(
      0,
      (countEverything ? count.total : count.active) || 0,
    );
    if (value > 0) {
      const type: string = count.entityType || "unknown";
      byType.set(type, (byType.get(type) || 0) + value);
    }
  }
  return runsOnFromTypeCounts(byType);
}

/** Build traffic totals before filtering so searching never changes health. */
export function buildServiceMapModel(
  entities: Array<TopologyEntity>,
  relationships: Array<TopologyRelationship>,
  options: BuildServiceMapOptions = {},
): ServiceMapModel {
  const statuses: Map<string, ServiceOperationalStatus> =
    options.statuses || new Map<string, ServiceOperationalStatus>();
  const countEverything: boolean =
    options.includeInactive === true || !options.rangeStart;
  const isActive: (entity: TopologyEntity) => boolean = (
    entity: TopologyEntity,
  ): boolean => {
    return countEverything || isEntityActive(entity, options.rangeStart!);
  };

  const entityByKey: Map<string, TopologyEntity> = new Map<
    string,
    TopologyEntity
  >();
  for (const entity of entities) {
    if (entity.entityKey) {
      entityByKey.set(entity.entityKey, entity);
    }
  }

  const entryByKey: Map<string, ServiceMapEntry> = new Map<
    string,
    ServiceMapEntry
  >();
  /*
   * The services drawn in their own right. Only they may be callers: an
   * entry added as a callee (a database, a remote API) is never the `from` of
   * an edge, whatever order the rows arrive in.
   */
  const activeServiceKeys: Set<string> = new Set<string>();
  let inactiveServiceCount: number = 0;

  const ensureEntry: (entity: TopologyEntity) => ServiceMapEntry = (
    entity: TopologyEntity,
  ): ServiceMapEntry => {
    const key: string = entity.entityKey!;
    const existing: ServiceMapEntry | undefined = entryByKey.get(key);
    if (existing) {
      return existing;
    }
    const kind: ServiceMapNodeKind = kindForEntityType(entity.entityType);
    const label: string =
      entity.displayName ||
      (kind === "service" ? UNNAMED_SERVICE : UNNAMED_DEPENDENCY);
    const status: ServiceOperationalStatus | undefined =
      kind === "service" ? statuses.get(label.toLowerCase()) : undefined;
    const detailValue: string | null = detailValueForEntity(entity);
    const entry: ServiceMapEntry = {
      entity,
      key,
      label,
      kind,
      typeLabel: metaForEntityType(entity.entityType).label,
      detailLabel: detailLabelForValue(detailValue),
      detailValue,
      isUnnamed: !entity.displayName,
      inbound: emptyTotals(),
      outbound: emptyTotals(),
      callers: 0,
      dependencies: 0,
      health: "unknown",
      status: "isolated",
      incidentCount: status?.activeIncidentCount || 0,
      incidentColor: status?.worstIncidentSeverityColor || null,
      alertCount: status?.activeAlertCount || 0,
      alertColor: status?.worstAlertSeverityColor || null,
      needsAttention: false,
      runsOn: [],
    };
    entryByKey.set(key, entry);
    return entry;
  };

  for (const entity of entities) {
    if (entity.entityType !== EntityType.Service || !entity.entityKey) {
      continue;
    }
    if (!isActive(entity)) {
      inactiveServiceCount++;
      continue;
    }
    ensureEntry(entity);
    activeServiceKeys.add(entity.entityKey);
  }

  const edges: Array<ServiceMapEdge> = [];
  const validRelationships: Array<TopologyRelationship> = [];
  const seenEdges: Set<string> = new Set<string>();

  for (const relationship of relationships) {
    if (relationship.relationshipType !== EntityRelationshipType.DependsOn) {
      continue;
    }
    const fromKey: string = relationship.fromEntityKey || "";
    const toKey: string = relationship.toEntityKey || "";
    const id: string = `${fromKey}->${toKey}`;
    if (!fromKey || !toKey || fromKey === toKey || seenEdges.has(id)) {
      continue;
    }
    const from: ServiceMapEntry | undefined = activeServiceKeys.has(fromKey)
      ? entryByKey.get(fromKey)
      : undefined;
    const toEntity: TopologyEntity | undefined = entityByKey.get(toKey);
    /*
     * Callers are always active services on this map. A callee can be a
     * service or anything a service calls — but a callee that is itself a
     * service must be an active one, or the edge would resurrect it.
     */
    if (!from || !toEntity) {
      continue;
    }
    if (toEntity.entityType === EntityType.Service && !entryByKey.has(toKey)) {
      continue;
    }
    const to: ServiceMapEntry = ensureEntry(toEntity);
    seenEdges.add(id);
    validRelationships.push(relationship);

    from.dependencies++;
    to.callers++;
    addTraffic(from.outbound, relationship);
    addTraffic(to.inbound, relationship);

    edges.push({
      id,
      from: fromKey,
      to: toKey,
      relationship,
      calls: Math.max(0, relationship.callCount || 0),
      errors: Math.max(0, relationship.errorCount || 0),
      avgDurationMs:
        typeof relationship.avgDurationMs === "number"
          ? relationship.avgDurationMs
          : null,
      health: healthForErrorRate(
        relationship.callCount,
        relationship.errorCount,
        SERVICE_MAP_TOLERATED_ERROR_RATE,
      ),
    });
  }

  if (options.runsOnCounts) {
    for (const key of activeServiceKeys) {
      entryByKey.get(key)!.runsOn = runsOnFromCounts(
        options.runsOnCounts.get(key),
        countEverything,
      );
    }
  } else {
    /*
     * Without server counts, count the distinct targets of each service's
     * runs-on / hosted-on rows by type. Only targets present in `entities`
     * can be typed, as before.
     */
    const targetsByService: Map<string, Set<string>> = new Map<
      string,
      Set<string>
    >();
    for (const relationship of relationships) {
      if (
        !PLACEMENT_RELATIONSHIP_TYPES.has(relationship.relationshipType || "")
      ) {
        continue;
      }
      const serviceKey: string = relationship.fromEntityKey || "";
      const target: TopologyEntity | undefined = entityByKey.get(
        relationship.toEntityKey || "",
      );
      if (!activeServiceKeys.has(serviceKey) || !target || !isActive(target)) {
        continue;
      }
      const targets: Set<string> =
        targetsByService.get(serviceKey) || new Set<string>();
      targets.add(target.entityKey!);
      targetsByService.set(serviceKey, targets);
    }
    for (const [serviceKey, targets] of targetsByService) {
      const byType: Map<string, number> = new Map<string, number>();
      for (const targetKey of targets) {
        const type: string =
          entityByKey.get(targetKey)?.entityType || "unknown";
        byType.set(type, (byType.get(type) || 0) + 1);
      }
      entryByKey.get(serviceKey)!.runsOn = runsOnFromTypeCounts(byType);
    }
  }

  for (const entry of entryByKey.values()) {
    entry.health = healthForErrorRate(
      entry.inbound.calls,
      entry.inbound.errors,
      SERVICE_MAP_TOLERATED_ERROR_RATE,
    );
    entry.status = statusFor(entry);
    entry.needsAttention =
      entry.incidentCount > 0 ||
      entry.alertCount > 0 ||
      entry.status === "degraded" ||
      entry.status === "critical";
  }

  const kindOrder: Record<ServiceMapNodeKind, number> = {
    service: 0,
    database: 1,
    remote: 2,
    external: 3,
  };
  const entries: Array<ServiceMapEntry> = Array.from(entryByKey.values()).sort(
    (a: ServiceMapEntry, b: ServiceMapEntry): number => {
      return (
        Number(b.needsAttention) - Number(a.needsAttention) ||
        Number(b.incidentCount > 0) - Number(a.incidentCount > 0) ||
        Number(b.status === "critical") - Number(a.status === "critical") ||
        Number(b.alertCount > 0) - Number(a.alertCount > 0) ||
        Number(b.status === "degraded") - Number(a.status === "degraded") ||
        kindOrder[a.kind] - kindOrder[b.kind] ||
        a.label.localeCompare(b.label) ||
        a.key.localeCompare(b.key)
      );
    },
  );

  return {
    entries,
    entryByKey,
    edges,
    relationships: validRelationships,
    inactiveServiceCount,
  };
}

/** Search keeps only matching nodes and their immediate dependency context. */
export function resolveServiceMapVisibility(options: {
  model: ServiceMapModel;
  search: string;
  focusKey: string | null;
  attentionOnly: boolean;
}): ServiceMapVisibility {
  const { model } = options;
  const effectiveFocusKey: string | null =
    options.focusKey && model.entryByKey.has(options.focusKey)
      ? options.focusKey
      : null;
  const neighbors: Map<string, Set<string>> = new Map<string, Set<string>>();
  for (const edge of model.edges) {
    for (const [a, b] of [
      [edge.from, edge.to],
      [edge.to, edge.from],
    ] as Array<[string, string]>) {
      const set: Set<string> = neighbors.get(a) || new Set<string>();
      set.add(b);
      neighbors.set(a, set);
    }
  }
  const scope: Set<string> = effectiveFocusKey
    ? new Set<string>([
        effectiveFocusKey,
        ...(neighbors.get(effectiveFocusKey) || []),
      ])
    : new Set<string>(model.entryByKey.keys());
  const terms: Array<string> = options.search
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean);
  const matchedKeys: Set<string> = new Set<string>();
  for (const entry of model.entries) {
    const searchable: string =
      `${entry.label} ${entry.typeLabel} ${entry.detailLabel || ""} ${entry.detailValue || ""} ${entry.key}`.toLowerCase();
    if (
      scope.has(entry.key) &&
      (!options.attentionOnly || entry.needsAttention) &&
      terms.every((term: string): boolean => {
        return searchable.includes(term);
      })
    ) {
      matchedKeys.add(entry.key);
    }
  }
  const contextKeys: Set<string> = new Set<string>();
  const filtering: boolean = terms.length > 0 || options.attentionOnly;
  if (filtering || effectiveFocusKey) {
    for (const key of matchedKeys) {
      for (const neighbor of neighbors.get(key) || []) {
        if (scope.has(neighbor) && !matchedKeys.has(neighbor)) {
          contextKeys.add(neighbor);
        }
      }
    }
  }
  return {
    matchedKeys,
    contextKeys,
    visibleKeys: new Set<string>([...matchedKeys, ...contextKeys]),
    effectiveFocusKey,
  };
}

export interface ServiceMapLayout {
  positions: Map<string, LayoutPoint>;
  /** Visible nodes with no visible connection — listed, not drawn. */
  unconnectedKeys: Array<string>;
}

/**
 * Left-to-right dependency layout: callers on the left, what they call to
 * their right, so a request reads the way it travels. Nodes without a
 * visible connection are returned separately — a grid of disconnected cards
 * on a canvas reads as a broken map, not as information.
 */
export function layoutServiceMap(options: {
  visibleKeys: Set<string>;
  edges: Array<ServiceMapEdge>;
  columnGap: number;
  rowGap: number;
}): ServiceMapLayout {
  const visibleEdges: Array<ServiceMapEdge> = options.edges.filter(
    (edge: ServiceMapEdge): boolean => {
      return (
        options.visibleKeys.has(edge.from) && options.visibleKeys.has(edge.to)
      );
    },
  );
  const connected: Set<string> = new Set<string>();
  for (const edge of visibleEdges) {
    connected.add(edge.from);
    connected.add(edge.to);
  }
  const layered: Map<string, LayoutPoint> = computeLayeredLayout(
    Array.from(connected),
    visibleEdges.map((edge: ServiceMapEdge) => {
      return { from: edge.from, to: edge.to };
    }),
    { xGap: options.rowGap, yGap: options.columnGap },
  );
  const positions: Map<string, LayoutPoint> = new Map<string, LayoutPoint>();
  for (const [key, point] of layered) {
    positions.set(key, { x: point.y, y: point.x });
  }
  return {
    positions,
    unconnectedKeys: Array.from(options.visibleKeys)
      .filter((key: string): boolean => {
        return !connected.has(key);
      })
      .sort(),
  };
}

/*
 * "12 pods · 3 hosts" for the infrastructure a service runs on, most first,
 * in the reader's language (TopologyCounts): "Pod 12 個 · ホスト 3 台",
 * "۱۲ پاد • ۳ میزبان". English words without a translator.
 */
export function summarizeRunsOn(
  runsOn: Array<ServiceMapRunsOn>,
  translator?: Translator,
): string | null {
  const counted: Array<ServiceMapRunsOn> = sortRunsOn(
    runsOn.filter((item: ServiceMapRunsOn): boolean => {
      return item.count > 0;
    }),
  );
  if (counted.length === 0) {
    return null;
  }
  return formatCountLine(
    counted.map((item: ServiceMapRunsOn): string => {
      return countOfType(item.entityType, item.count, translator);
    }),
    translator,
  );
}
