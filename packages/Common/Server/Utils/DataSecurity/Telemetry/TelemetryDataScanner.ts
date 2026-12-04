import { TelemetrySampleSource } from "./TelemetrySampleSource";
import { ResponseJSON } from "@clickhouse/client";
import { createHash } from "crypto";
import RumApplication from "../../../../Models/DatabaseModels/RumApplication";
import Service from "../../../../Models/DatabaseModels/Service";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { DataStoreKind } from "../../../../Types/DataSecurity/DataStoreKind";
import {
  FindingSampleRecord,
  getFindingSampleRecordKey,
  MAX_FINDING_SAMPLE_RECORDS,
  toFindingSampleRecord,
} from "../../../../Types/DataSecurity/FindingSampleRecord";
import { METRIC_NAME_LOCATION } from "../../../../Types/DataSecurity/TelemetryScrubTarget";
import { RUM_SESSION_TAGS_PREFIX } from "../../../../Types/DataSecurity/RumSessionPlaces";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  LlmCompletionEventNames,
  LlmCompletionIndexedMessageConventions,
  LlmCompletionJsonAttributeKeys,
  LlmIndexedMessageConvention,
  LlmInferenceDetailsEventName,
  LlmPromptEventNames,
  LlmPromptIndexedMessageConventions,
  LlmPromptJsonAttributeKeys,
  LlmResponseToolCallsAttributeKeys,
  LlmSystemInstructionsAttributeKeys,
  LlmToolCallArgumentsAttributeKeys,
  LlmToolCallResultAttributeKeys,
} from "../../../../Types/Telemetry/LlmConventions";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import BUILT_IN_DETECTORS from "../../../../Utils/DataSecurity/Detectors/Index";
import {
  classifyField,
  FieldClassification,
  FieldClassifierOptions,
} from "../../../../Utils/DataSecurity/FieldClassifier";
import FieldCollector from "../../../../Utils/DataSecurity/FieldCollector";
import {
  countShadowField,
  getShadowStoreKey,
  ShadowCounts,
  ShadowScanDetector,
} from "../../../../Utils/DataSecurity/ShadowCount";
import {
  findSensitiveValues,
  ScanDetector,
} from "../../../../Utils/DataSecurity/TextScanner";
import { UnplacedField } from "../../../../Utils/DataSecurity/UnplacedFields";
import { Results } from "../../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService from "../../../Services/ExceptionInstanceService";
import LogService from "../../../Services/LogService";
import MetricService from "../../../Services/MetricService";
import RumApplicationService from "../../../Services/RumApplicationService";
import RumSessionService from "../../../Services/RumSessionService";
import ServiceService from "../../../Services/ServiceService";
import SpanService from "../../../Services/SpanService";
import { getClickhouseDatabaseName } from "../../AnalyticsDatabase/ClusterConfig";
import { foldAttributeKey } from "../../../../Types/Telemetry/ScrubRuleKeys";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import LlmConversationPrivacy from "../../LlmObservability/LlmConversationPrivacy";
import logger from "../../Logger";
import {
  primaryEntityTypeIs,
  primaryEntityTypeIsService,
} from "../../Telemetry/PrimaryEntityTypeCondition";
import {
  ContentScanOptions,
  ContentScanResult,
  DataStoreLocationKind,
  LocationFindings,
  MAX_READ_LOG_ENTRIES,
} from "../DataSecurityScanTypes";
import {
  FieldForModel,
  getModelWarnings,
  recognizeFields,
} from "../Model/ModelScan";
import { ModelRecognitions } from "../../../../Utils/DataSecurity/Model/RecognizedEntity";
import {
  ScanWarningKey,
  writeScanWarning,
} from "../../../../Types/DataSecurity/ScanWarnings";
import {
  describeUnplacedAttribute,
  shareUnplacedAttributes,
} from "./TelemetryUnplacedAttributes";

/*
 * WHAT A PROJECT'S TELEMETRY HOLDS.
 *
 * Telemetry is whatever a project's code writes: an email in a log line, a
 * card number in a span attribute, a token in a stack trace, a customer's
 * question in a prompt. Each service's logs, traces, exceptions and AI
 * conversations - and each RUM application's sessions - is a store of its
 * own (DataStoreKind), and this reads a sample of each and classifies it
 * the way every other store is classified (FieldCollector, classifyField),
 * returning findings by location and never a value:
 *
 *  - logs: every attribute (attributes.<key>) and the body;
 *  - traces: every span attribute and every span event's attributes
 *    (events.<event>.<key>);
 *  - exceptions: the message, the stack trace and the attributes;
 *  - AI conversations, the AI calls (isLlmSpan): the prompts and answers,
 *    found under the keys the GenAI conventions put them in
 *    (LlmConventions.ts) and named for the key - gen_ai.input.messages,
 *    gen_ai.prompt[].content - and every other attribute;
 *  - session replays, a RUM application's: the attributes of its spans
 *    (spans.attributes.<key>) and logs (logs.attributes.<key>), and its
 *    sessions' attributes, the tags its page gave them with setTags() and
 *    addTag() (sessions.tags.<key>, #11458), the traits identify() gave
 *    its users and the user reference it was given (sessions.*). Never a
 *    recording: a replay
 *    chunk (RumSessionChunkV1.payload) holds the text of the pages people
 *    saw, which takes a permission of its own to watch, and a finding read
 *    out of it would show masked page text to everyone who reads Data
 *    Security;
 *  - metrics: every attribute of a data point (attributes.<key>), its
 *    resource's among them (attributes.resource.<key>), and the metrics'
 *    names (name) - a name a project builds from a user's email is as
 *    much a leak as a label. Never a value of a point: a number.
 *
 * A metric is read by what it can hold, not by how much it writes. Its
 * attributes are its series' labels, the same on every point of a series,
 * so a thousand points every minute may carry three values, and the ones
 * that leak (a user's email, an IP) are new series, not new points. So a
 * metric's sample is a point of each series of its newest minute, at most
 * TELEMETRY_SCAN_MAX_SERIES_PER_METRIC series, whichever pod sent them and
 * however often - once a minute, OpenTelemetry's default, or every fifteen
 * seconds, where its first hundred points were twenty-five series, or a
 * busy route's points beside a quiet one's (issue #9756) - and a value is
 * classified once however many series repeat it: what a location's
 * findings count is its distinct values, its cardinality, not the points
 * that carried them.
 *
 * What a metric costs is the table's granules its newest minute sits in:
 * the table is ordered by (projectId, name, primaryEntityId, time), so the
 * newest minute of each metric is a short range of its own, and reading
 * any of it reads a granule of the wide attributes column (measured on
 * ClickHouse 26.7: the newest minute of 842 metrics of 20 services read
 * 4.5 of 5.9 million points, 1.1 GiB). So a scan reads few metrics - at
 * most TELEMETRY_SCAN_MAX_METRICS_PER_READ, shared between the services -
 * and reads them so each granule is read once:
 *
 *  - which metrics a service wrote, how many points each wrote and its
 *    newest minute come from the per-minute rollup (MetricItemAggMV1m), a
 *    row per metric per minute, never a point;
 *  - each scan reads a service's busiest metrics, the likeliest to have
 *    many series, and half its share of the others in turn, by the hour,
 *    so every metric is read within hours - and the reads a service with
 *    few metrics leaves unused go to the services with more to rotate
 *    through (planMetricsToRead);
 *  - the metrics are read in one statement, by their ranges of the primary
 *    key - but a metric whose newest minute alone holds more points than a
 *    few granules (a label of a user's email, a million series) is read by
 *    a branch of its own that stops at its first points (a LIMIT with no
 *    ORDER BY ends the read), so it costs what any metric costs.
 *
 * Every read is one project's (projectId is its first condition), of the
 * last hour or so (never more than TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS), of
 * data its retention still keeps, and bounded in every direction: owners
 * per signal, records per owner (LIMIT n BY), records per read, attributes
 * and events per record, and the length of every value - cut in the
 * database, so no megabyte-long value leaves it, and the engine reads at
 * most MAX_FIELD_VALUE_LENGTH of anything (Docs/notifications/README.md,
 * "Megabyte-long values"). A sample is two statements: which owners have data
 * in the window, and their newest records. For the wide tables, the owners'
 * listing also picks the times of each owner's newest records, and the
 * sample reads its records by those times: the primary key narrows the read
 * to the granules that hold them, so the wide columns are read for the
 * sampled records only, and the window is read once, by the listing
 * (#12640). Every value in them is bound as a parameter.
 *
 * A company AI tool's conversations (LlmConversationPrivacy) are read by
 * owners and admins only, and a finding lands where everyone who reads
 * Data Security reads it - so their services are left out of every read
 * of spans, and their AI conversations are reported as not read. When who
 * is restricted cannot be told, no service's spans are read at all.
 */

// The longest window read: an older "since" is cut to its most recent part.
export const TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS: number = 24;

// Owners - services, RUM applications - sampled per signal, the busiest first.
export const TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL: number = 200;

// Records sampled per owner, whatever the scan asks for.
export const TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER: number = 1_000;

/*
 * Records one read returns: shared between the owners of the signal, so a
 * project with many services samples fewer records of each.
 */
export const TELEMETRY_SCAN_MAX_RECORDS_PER_READ: number = 5_000;

// AI calls carry long prompts: fewer of them per read.
export const TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ: number = 500;

// The most of a log body, an exception message or a stack trace read.
export const TELEMETRY_SCAN_MAX_TEXT_LENGTH: number = 8_192;

// The most of one attribute value read.
export const TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH: number = 4_096;

/*
 * The most of one value of an AI call read: a prompt carries the whole chat
 * before the person's newest message. The engine reads no more of a field
 * value than this anyway (MAX_FIELD_VALUE_LENGTH).
 */
export const TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH: number = 16_384;

export const TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD: number = 128;
export const TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD: number = 64;
export const TELEMETRY_SCAN_MAX_KEY_LENGTH: number = 256;
export const TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN: number = 16;
export const TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT: number = 32;
export const TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH: number = 128;

// Different locations one store's sample may name.
export const TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE: number = 500;

/*
 * Each service's share of a scan's metric reads: its busiest, and others in
 * turn. Fewer when the project has more services than the scan's reads go
 * round at that many; more when other services leave reads unused (#9947).
 */
export const TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER: number = 10;

/*
 * The metrics read in one scan: shared between the services, so a project
 * with many services reads fewer metrics of each, and each one in turn.
 */
export const TELEMETRY_SCAN_MAX_METRICS_PER_READ: number = 100;

// The metrics of one service the rollup lists, to choose the read ones from.
export const TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER: number = 1_000;
export const TELEMETRY_SCAN_MAX_METRICS_LISTED: number = 20_000;

/*
 * A metric a service started writing lately - new code, where a new leak
 * usually comes from (issue #9755): its first point of the last day came in
 * the last TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS. The rollup says when
 * each metric first wrote in the last TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS,
 * a row per metric per minute, never a point; a metric that wrote earlier
 * in the day, however rarely, is not new. Two hours: the hour it first
 * wrote in, and the next, should that scan have had no room for it.
 */
export const TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS: number = 2;
export const TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS: number = 24;

/*
 * The series of one metric read, a point of each, of its newest minute: so
 * a metric reports as many series however often it is sent - one a minute
 * or one every fifteen seconds - and a busy series never crowds a quiet one
 * out (issue #9756). Never more than the scan's sample size either.
 */
export const TELEMETRY_SCAN_MAX_SERIES_PER_METRIC: number = 100;

/*
 * A metric whose newest minute holds more points than this - two granules
 * of the metrics table - is read by a branch of its own, stopped at its
 * first points, rather than with the others, which read the whole minute.
 */
export const TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS: number = 16_384;

// The metrics read by one statement of either kind.
export const TELEMETRY_SCAN_METRICS_PER_STATEMENT: number = 100;
export const TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT: number = 20;

// The most of a metric's name read.
export const TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH: number = 1_024;

// How long one read may run, and how much it may answer.
export const TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS: number = 30;
export const TELEMETRY_SCAN_MAX_RESULT_BYTES: number = 128 * 1024 * 1024;

// The bytes classified in one scan of a project, when the limits name none.
const DEFAULT_BYTES_PER_SCAN: number = 50 * 1024 * 1024;

// Attributes OneUptime stamps itself (oneuptime.service.id, ...): not the project's data.
const ONEUPTIME_ATTRIBUTE_PREFIX: string = "oneuptime.";

// Kept in a module of its own, which loads before any of this one's imports.
export { TelemetrySampleSource };

// Who a source's records belong to: a Service, or a RUM application.
type SampleOwner = "service" | "rum" | "rumSession";

/*
 * Whether a project has a RUM application, whose telemetry the RUM sources
 * read. Unknown, when it cannot be asked, reads them: as before #12254.
 */
async function hasRumApplications(projectId: ObjectID): Promise<boolean> {
  try {
    const applications: Array<RumApplication> =
      await RumApplicationService.findBy({
        query: { projectId },
        select: { _id: true },
        skip: 0,
        limit: 1,
        props: { isRoot: true },
      });

    return applications.length > 0;
  } catch (error) {
    logger.warn(
      `DataSecurity: could not read whether project ${projectId.toString()} has a RUM application; its RUM telemetry is listed all the same:`,
    );
    logger.warn(error);
    return true;
  }
}

interface TelemetryQueryRunner {
  executeQuery: (statement: Statement) => Promise<Results>;
}

export interface SourceDefinition {
  source: TelemetrySampleSource;
  kind: DataStoreKind;
  // What the read log calls its records.
  label: string;
  table: AnalyticsTableName;
  timeColumn: string;
  ownerColumn: string;
  owner: SampleOwner;
  // Spans only: the AI calls (true), or every other span (false).
  llmSpans?: boolean | undefined;
  // How the owners' records in the window are counted.
  countExpression: string;
  /*
   * A wide table: its listing picks the times of each owner's newest
   * records, and its sample reads the records at those times
   * (buildTelemetrySampleStatement).
   */
  readsKeysFirst: boolean;
  // The service the reads run through.
  runner: TelemetryQueryRunner;
}

/*
 * Each source's service is a getter, read when a read runs, not when this
 * file loads. The services import, through their hooks, code that imports
 * this file (SpanService -> ResourceEntityFilter -> ... ->
 * DataSecurityRunner -> here), so this file can load while one of them is
 * still loading, and a service taken then is undefined: once SpanService
 * loaded first, every span and AI call read failed, and none was scanned.
 */
const SOURCES: Readonly<Record<TelemetrySampleSource, SourceDefinition>> = {
  [TelemetrySampleSource.Logs]: {
    source: TelemetrySampleSource.Logs,
    kind: DataStoreKind.TelemetryLogs,
    label: "logs",
    table: AnalyticsTableName.Log,
    timeColumn: "time",
    ownerColumn: "primaryEntityId",
    owner: "service",
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return LogService;
    },
  },
  [TelemetrySampleSource.Traces]: {
    source: TelemetrySampleSource.Traces,
    kind: DataStoreKind.TelemetryTraces,
    label: "spans",
    table: AnalyticsTableName.Span,
    timeColumn: "startTime",
    ownerColumn: "primaryEntityId",
    owner: "service",
    llmSpans: false,
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return SpanService;
    },
  },
  [TelemetrySampleSource.Exceptions]: {
    source: TelemetrySampleSource.Exceptions,
    kind: DataStoreKind.TelemetryExceptions,
    label: "exceptions",
    table: AnalyticsTableName.ExceptionInstance,
    timeColumn: "time",
    ownerColumn: "primaryEntityId",
    owner: "service",
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return ExceptionInstanceService;
    },
  },
  [TelemetrySampleSource.AiConversations]: {
    source: TelemetrySampleSource.AiConversations,
    kind: DataStoreKind.TelemetryAiConversations,
    label: "AI calls",
    table: AnalyticsTableName.Span,
    timeColumn: "startTime",
    ownerColumn: "primaryEntityId",
    owner: "service",
    llmSpans: true,
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return SpanService;
    },
  },
  [TelemetrySampleSource.RumLogs]: {
    source: TelemetrySampleSource.RumLogs,
    kind: DataStoreKind.TelemetrySessionReplays,
    label: "logs",
    table: AnalyticsTableName.Log,
    timeColumn: "time",
    ownerColumn: "primaryEntityId",
    owner: "rum",
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return LogService;
    },
  },
  [TelemetrySampleSource.RumSpans]: {
    source: TelemetrySampleSource.RumSpans,
    kind: DataStoreKind.TelemetrySessionReplays,
    label: "spans",
    table: AnalyticsTableName.Span,
    timeColumn: "startTime",
    ownerColumn: "primaryEntityId",
    owner: "rum",
    countExpression: "count()",
    readsKeysFirst: true,
    get runner(): TelemetryQueryRunner {
      return SpanService;
    },
  },
  [TelemetrySampleSource.RumSessions]: {
    source: TelemetrySampleSource.RumSessions,
    kind: DataStoreKind.TelemetrySessionReplays,
    label: "sessions",
    table: AnalyticsTableName.RumSession,
    timeColumn: "startTime",
    ownerColumn: "rumApplicationId",
    owner: "rumSession",
    // The table keeps every version of a session.
    countExpression: "uniq(sessionId)",
    // A narrow table: its records are read in one pass.
    readsKeysFirst: false,
    get runner(): TelemetryQueryRunner {
      return RumSessionService;
    },
  },
  [TelemetrySampleSource.Metrics]: {
    source: TelemetrySampleSource.Metrics,
    kind: DataStoreKind.TelemetryMetrics,
    label: "data points",
    table: AnalyticsTableName.Metric,
    timeColumn: "time",
    ownerColumn: "primaryEntityId",
    owner: "service",
    countExpression: "count()",
    // Read metric by metric, at each one's newest minute (sampleMetrics).
    readsKeysFirst: false,
    get runner(): TelemetryQueryRunner {
      return MetricService;
    },
  },
};

// How one source is read: its table, its columns, whose records they are.
export function getTelemetrySource(
  source: TelemetrySampleSource,
): SourceDefinition {
  return SOURCES[source];
}

// The order a project's telemetry is read in.
export const TELEMETRY_SAMPLE_SOURCES: ReadonlyArray<TelemetrySampleSource> = [
  TelemetrySampleSource.Logs,
  TelemetrySampleSource.Traces,
  TelemetrySampleSource.Exceptions,
  TelemetrySampleSource.AiConversations,
  TelemetrySampleSource.RumLogs,
  TelemetrySampleSource.RumSpans,
  TelemetrySampleSource.RumSessions,
  TelemetrySampleSource.Metrics,
];

// The sources whose reads must leave the restricted services out.
const SPANS_OF_SERVICES: ReadonlySet<TelemetrySampleSource> = new Set([
  TelemetrySampleSource.Traces,
  TelemetrySampleSource.AiConversations,
]);

/*
 * The sources kept in one table, in the order a scan reads them. Their
 * owners are listed in one read of the table's window
 * (buildTelemetryOwnersOfTableStatement), not one read each (#12254).
 */
export const SOURCES_LISTED_TOGETHER: ReadonlyArray<
  ReadonlyArray<TelemetrySampleSource>
> = [
  [TelemetrySampleSource.Logs, TelemetrySampleSource.RumLogs],
  [
    TelemetrySampleSource.Traces,
    TelemetrySampleSource.AiConversations,
    TelemetrySampleSource.RumSpans,
  ],
];

/*
 * By the first source of a table a scan reads: the sources of that table
 * the scan reads after it, whose owners its listing lists too. Only the
 * sources the scan reads are listed.
 */
export function getSourcesListedTogether(
  isRead: (source: TelemetrySampleSource) => boolean,
): Map<TelemetrySampleSource, Array<TelemetrySampleSource>> {
  const listedWith: Map<
    TelemetrySampleSource,
    Array<TelemetrySampleSource>
  > = new Map();

  for (const group of SOURCES_LISTED_TOGETHER) {
    const [first, ...later]: Array<TelemetrySampleSource> =
      group.filter(isRead);

    if (first !== undefined && later.length > 0) {
      listedWith.set(first, later);
    }
  }

  return listedWith;
}

/*
 * The owners - services, or RUM applications for session replays - whose
 * telemetry of a kind is never read: their store's Scan Content switch is
 * off (DataSecurityTelemetryScanRule). Ids in lower case.
 */
export type TelemetryOwnersNotScanned = ReadonlyMap<
  DataStoreKind,
  ReadonlySet<string>
>;

export const RESTRICTED_CONVERSATIONS_WARNING: string = writeScanWarning(
  "telemetryRestrictedConversations",
);

export interface TelemetryReadWindow {
  projectId: ObjectID;
  since: Date;
  until: Date;
}

// How much of a record a read takes.
export interface TelemetrySampleCaps {
  textLength: number;
  attributeValueLength: number;
  attributesPerRecord: number;
  eventsPerSpan: number;
  attributesPerEvent: number;
}

export interface TelemetryStoreScan {
  /*
   * The service the store is the telemetry of - for a session replay
   * store, the RUM application's id (a RumApplication row, not a Service).
   */
  serviceId: string;
  serviceName?: string | undefined;
  kind: DataStoreKind;
  result: ContentScanResult;
}

export function tableOf(tableName: AnalyticsTableName): string {
  return `${getClickhouseDatabaseName()}.${tableName}`;
}

function readSettings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS,
    timeoutOverflowMode: "throw",
    boundScanMemory: true,
    additionalSettings: { max_result_bytes: TELEMETRY_SCAN_MAX_RESULT_BYTES },
  });
}

export function whole(value: number, minimum: number): number {
  return Number.isFinite(value)
    ? Math.max(minimum, Math.trunc(value))
    : minimum;
}

// The project, the window and retention: every owner type's records.
function appendWindowWhere(
  statement: Statement,
  source: SourceDefinition,
  window: TelemetryReadWindow,
): void {
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: window.projectId,
    }} AND `,
  );
  statement.append(source.timeColumn);
  statement.append(
    SQL` >= ${{
      type: TableColumnType.DateTime64,
      value: window.since,
    }} AND `,
  );
  statement.append(source.timeColumn);
  statement.append(
    SQL` <= ${{
      type: TableColumnType.DateTime64,
      value: window.until,
    }} AND retentionDate >= now()`,
  );
}

// The project, the window, retention, and whose records they are.
export function appendWhere(
  statement: Statement,
  source: SourceDefinition,
  window: TelemetryReadWindow,
): void {
  appendWindowWhere(statement, source, window);

  for (const condition of getOwnerConditions(source)) {
    statement.append(" AND ");
    statement.append(condition);
  }
}

/*
 * Whose records a source's are: its owner type and, for spans, whether
 * they are AI calls. Each a condition of its own.
 */
function getOwnerConditions(source: SourceDefinition): Array<Statement> {
  const conditions: Array<Statement> = [];

  /*
   * Written so idx_service_type skips the granules of other owners'
   * records (#12641).
   */
  if (source.owner === "service") {
    // An empty type is a row from before the column existed: a Service's.
    conditions.push(primaryEntityTypeIsService());
  } else if (source.owner === "rum") {
    conditions.push(primaryEntityTypeIs(ServiceType.RealUserMonitor));
  }

  if (source.llmSpans === true) {
    conditions.push(SQL`isLlmSpan = 1`);
  } else if (source.llmSpans === false) {
    conditions.push(SQL`isLlmSpan = 0`);
  }

  return conditions;
}

export function appendOwnersIn(
  statement: Statement,
  source: SourceDefinition,
  ownerIds: Array<string>,
): void {
  statement.append(" AND ");
  statement.append(source.ownerColumn);
  statement.append(
    SQL` IN (${{
      type: TableColumnType.Text,
      value: new Includes(ownerIds),
    }})`,
  );
}

// Newest first, at most `perOwner` records of each owner, `total` in all.
function appendNewestPerOwner(
  statement: Statement,
  source: SourceDefinition,
  perOwner: number,
  total: number,
): void {
  statement.append(" ORDER BY ");
  statement.append(source.timeColumn);
  statement.append(
    SQL` DESC LIMIT ${{
      type: TableColumnType.Number,
      value: whole(perOwner, 1),
    }} BY `,
  );
  statement.append(source.ownerColumn);
  statement.append(
    SQL` LIMIT ${{
      type: TableColumnType.Number,
      value: whole(total, 1),
    }}`,
  );
}

/*
 * A map column as at most `maxPairs` (key, value) pairs, each key and value
 * cut short. The column is this file's own name, appended as text.
 */
function appendPairs(
  statement: Statement,
  column: string,
  alias: string,
  maxPairs: number,
  maxValueLength: number,
): void {
  statement.append(
    SQL`, arrayMap((k, v) -> tuple(substringUTF8(k, 1, ${{
      type: TableColumnType.Number,
      value: TELEMETRY_SCAN_MAX_KEY_LENGTH,
    }}), substringUTF8(v, 1, ${{
      type: TableColumnType.Number,
      value: whole(maxValueLength, 1),
    }})), arraySlice(mapKeys(`,
  );
  statement.append(column);
  statement.append(
    SQL`), 1, ${{
      type: TableColumnType.Number,
      value: whole(maxPairs, 1),
    }}), arraySlice(mapValues(`,
  );
  statement.append(column);
  statement.append(
    SQL`), 1, ${{
      type: TableColumnType.Number,
      value: whole(maxPairs, 1),
    }})) AS `,
  );
  statement.append(alias);
}

/*
 * A span's events (a JSON array kept as text) as at most `eventsPerSpan`
 * (name, attributes) pairs, the attributes' values as raw JSON, cut short:
 * parsed in the database, so a long event never leaves it.
 */
function appendEvents(statement: Statement, caps: TelemetrySampleCaps): void {
  statement.append(
    SQL`, arrayMap(e -> tuple(substringUTF8(JSONExtractString(e, 'name'), 1, ${{
      type: TableColumnType.Number,
      value: TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH,
    }}), arrayMap(kv -> tuple(substringUTF8(tupleElement(kv, 1), 1, ${{
      type: TableColumnType.Number,
      value: TELEMETRY_SCAN_MAX_KEY_LENGTH,
    }}), substringUTF8(tupleElement(kv, 2), 1, ${{
      type: TableColumnType.Number,
      value: whole(caps.attributeValueLength, 1),
    }})), arraySlice(JSONExtractKeysAndValuesRaw(e, 'attributes'), 1, ${{
      type: TableColumnType.Number,
      value: whole(caps.attributesPerEvent, 1),
    }}))), arraySlice(JSONExtractArrayRaw(events), 1, ${{
      type: TableColumnType.Number,
      value: whole(caps.eventsPerSpan, 1),
    }})) AS readEvents`,
  );
}

function appendText(
  statement: Statement,
  column: string,
  alias: string,
  maxLength: number,
): void {
  statement.append(", substringUTF8(");
  statement.append(column);
  statement.append(
    SQL`, 1, ${{
      type: TableColumnType.Number,
      value: whole(maxLength, 1),
    }}) AS `,
  );
  statement.append(alias);
}

// The sources whose records carry the trace and span they were written in.
const SOURCES_WITH_TRACES: ReadonlySet<TelemetrySampleSource> = new Set([
  TelemetrySampleSource.Logs,
  TelemetrySampleSource.Traces,
  TelemetrySampleSource.Exceptions,
  TelemetrySampleSource.AiConversations,
  TelemetrySampleSource.RumLogs,
  TelemetrySampleSource.RumSpans,
]);

// The sources whose records are log lines, each with an id of its own.
export const SOURCES_WITH_LOG_IDS: ReadonlySet<TelemetrySampleSource> = new Set(
  [TelemetrySampleSource.Logs, TelemetrySampleSource.RumLogs],
);

/*
 * When each record was written, to the millisecond, and the keys that tell
 * it from its neighbours - its trace and span, its session, a log line's
 * own id: a finding keeps the records it was found in (FindingSampleRecord).
 * Light columns only.
 */
function appendSampleRecordKeys(
  statement: Statement,
  source: SourceDefinition,
): void {
  statement.append(", toUnixTimestamp64Milli(toDateTime64(");
  statement.append(source.timeColumn);
  statement.append(", 3)) AS readRecordTime");

  if (SOURCES_WITH_TRACES.has(source.source)) {
    statement.append(", traceId AS readTraceId, spanId AS readSpanId");
  }

  // A session's own rows read their sessionId with their columns.
  if (
    source.source === TelemetrySampleSource.RumLogs ||
    source.source === TelemetrySampleSource.RumSpans
  ) {
    statement.append(", sessionId AS readSessionId");
  }

  /*
   * A log line's own id: the logs explorer opens that very line by it
   * (issue #9793), where its time and trace only narrow the list to it.
   */
  if (SOURCES_WITH_LOG_IDS.has(source.source)) {
    statement.append(", _id AS readLogId");
  }
}

function appendColumnsRead(
  statement: Statement,
  source: SourceDefinition,
  caps: TelemetrySampleCaps,
): void {
  appendSampleRecordKeys(statement, source);

  switch (source.source) {
    case TelemetrySampleSource.Logs:
      appendText(statement, "body", "readBody", caps.textLength);
      break;
    case TelemetrySampleSource.Exceptions:
      appendText(statement, "message", "readMessage", caps.textLength);
      appendText(statement, "stackTrace", "readStackTrace", caps.textLength);
      break;
    case TelemetrySampleSource.RumSessions:
      statement.append(", sessionId AS readSessionId");
      /*
       * The tags the page gave it (setTags(), addTag()): stored as sent in
       * every masking mode, and read by everyone who can list sessions
       * (#11458) - cut as its other pairs are.
       */
      appendPairs(
        statement,
        "tags",
        "readTags",
        caps.attributesPerRecord,
        caps.attributeValueLength,
      );
      appendPairs(
        statement,
        "identifiedUserTraits",
        "readTraits",
        caps.attributesPerRecord,
        caps.attributeValueLength,
      );
      appendText(
        statement,
        "identifiedUserLabel",
        "readLabel",
        caps.attributeValueLength,
      );
      break;
    case TelemetrySampleSource.Metrics:
      // The metric's own name: a point's key, and a place data can sit.
      appendText(
        statement,
        "name",
        "readMetricName",
        TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
      );
      break;
    default:
      break;
  }

  appendPairs(
    statement,
    "attributes",
    "readAttributes",
    caps.attributesPerRecord,
    caps.attributeValueLength,
  );

  if (
    source.source === TelemetrySampleSource.Traces ||
    source.source === TelemetrySampleSource.AiConversations
  ) {
    appendEvents(statement, caps);
  }
}

/*
 * The times of each owner's newest records, at most `newestPerOwner`, the
 * newest first, as `newestTimes`: what its sample reads by (#12640).
 * groupArraySorted keeps the smallest values, so it keeps the times
 * negated. Each is nanoseconds since the epoch, as text: a JSON number
 * loses an Int64's last digits in JavaScript. The time column is one the
 * listing reads for its window anyway.
 */
function appendNewestTimes(
  statement: Statement,
  source: SourceDefinition,
  newestPerOwner: number,
): void {
  statement.append(
    SQL`arrayMap(t -> toString(-t), groupArraySorted(${{
      type: TableColumnType.Number,
      value: whole(newestPerOwner, 1),
    }})(-toUnixTimestamp64Nano(`,
  );
  statement.append(source.timeColumn);
  statement.append("))) AS newestTimes, ");
}

/*
 * The owners - services, RUM applications - with records of a source in
 * the window, the busiest first, and how many records each has there.
 * Only ids, counts and, when asked, the times of each owner's newest
 * records leave the database.
 */
export function buildTelemetryOwnersStatement(
  data: TelemetryReadWindow & {
    source: TelemetrySampleSource;
    // Lower-case owner ids left out of the read.
    excludedOwnerIds: Array<string>;
    limit: number;
    // How many of each owner's newest record times to pick (appendNewestTimes).
    newestPerOwner?: number | undefined;
  },
): Statement {
  const source: SourceDefinition = SOURCES[data.source];
  const statement: Statement = SQL`SELECT `;
  statement.append(source.ownerColumn);
  statement.append(" AS ownerId, ");

  if (data.newestPerOwner !== undefined) {
    appendNewestTimes(statement, source, data.newestPerOwner);
  }

  statement.append(source.countExpression);
  statement.append(" AS records FROM ");
  statement.append(tableOf(source.table));
  appendWhere(statement, source, data);

  if (data.excludedOwnerIds.length > 0) {
    statement.append(" AND lower(");
    statement.append(source.ownerColumn);
    statement.append(
      SQL`) NOT IN (${{
        type: TableColumnType.Text,
        value: new Includes(data.excludedOwnerIds),
      }})`,
    );
  }

  statement.append(" GROUP BY ");
  statement.append(source.ownerColumn);
  statement.append(
    SQL` ORDER BY records DESC, ownerId ASC LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.limit, 1),
    }}`,
  );
  statement.append(readSettings());

  return statement;
}

/*
 * Whose records a source's are, as one condition: what appendWhere asks
 * of them, after the window.
 */
function appendOwnerCondition(
  statement: Statement,
  source: SourceDefinition,
): void {
  const conditions: Array<Statement> = getOwnerConditions(source);

  if (conditions.length === 0) {
    statement.append("1");
    return;
  }

  statement.append("(");
  conditions.forEach((condition: Statement, index: number): void => {
    if (index > 0) {
      statement.append(" AND ");
    }

    statement.append(condition);
  });
  statement.append(")");
}

/*
 * Whether no record can be both sources': a Service's records and a RUM
 * application's differ in their type, and a service's AI calls and its
 * other spans in isLlmSpan.
 */
function haveNoRecordInCommon(
  a: SourceDefinition,
  b: SourceDefinition,
): boolean {
  if (a.owner !== b.owner) {
    return true;
  }

  return (
    a.llmSpans !== undefined &&
    b.llmSpans !== undefined &&
    a.llmSpans !== b.llmSpans
  );
}

/*
 * The owners of several sources kept in one table, listed in one read of
 * its window (#12254). Logs and RumLogs share the log table; Traces, AI
 * calls and RumSpans the span table. Each source's own listing
 * (buildTelemetryOwnersStatement) read the whole window to keep its own
 * records, so the log table's window was read twice an hour and the span
 * table's three times. Here each row names the source it is an owner of
 * (ownerKind), and each source keeps its own owners left out and its own
 * busiest `limit` (LIMIT n BY ownerKind): what each source's own listing
 * answers, from one pass. A record is counted for one source only, so the
 * sources must have none in common. Asked for them, each owner's newest
 * record times come from the same pass (#12640).
 */
export function buildTelemetryOwnersOfTableStatement(
  data: TelemetryReadWindow & {
    sources: Array<{
      source: TelemetrySampleSource;
      // Lower-case owner ids left out of this source's owners.
      excludedOwnerIds: Array<string>;
    }>;
    limit: number;
    // How many of each owner's newest record times to pick (appendNewestTimes).
    newestPerOwner?: number | undefined;
  },
): Statement {
  const definitions: Array<SourceDefinition> = data.sources.map(
    (entry: { source: TelemetrySampleSource }): SourceDefinition => {
      return SOURCES[entry.source];
    },
  );
  const first: SourceDefinition | undefined = definitions[0];

  if (!first) {
    throw new Error("No source to list the owners of.");
  }

  definitions.forEach((definition: SourceDefinition, index: number): void => {
    if (
      definition.table !== first.table ||
      definition.timeColumn !== first.timeColumn ||
      definition.ownerColumn !== first.ownerColumn ||
      definition.countExpression !== first.countExpression ||
      definition.owner === "rumSession"
    ) {
      throw new Error(
        `The owners of ${definition.source} are not listed with those of ${first.source}: they are not counted the same way in the same table.`,
      );
    }

    for (const earlier of definitions.slice(0, index)) {
      if (!haveNoRecordInCommon(earlier, definition)) {
        throw new Error(
          `The owners of ${definition.source} are not listed with those of ${earlier.source}: a record can be both's.`,
        );
      }
    }
  });

  const statement: Statement = SQL`SELECT multiIf(`;

  definitions.forEach((definition: SourceDefinition): void => {
    appendOwnerCondition(statement, definition);
    statement.append(
      SQL`, ${{
        type: TableColumnType.Text,
        value: definition.source,
      }}, `,
    );
  });

  statement.append("'') AS ownerKind, ");
  statement.append(first.ownerColumn);
  statement.append(" AS ownerId, ");

  if (data.newestPerOwner !== undefined) {
    appendNewestTimes(statement, first, data.newestPerOwner);
  }

  statement.append(first.countExpression);
  statement.append(" AS records FROM ");
  statement.append(tableOf(first.table));
  appendWindowWhere(statement, first, data);
  statement.append(" AND (");

  data.sources.forEach(
    (
      entry: { source: TelemetrySampleSource; excludedOwnerIds: Array<string> },
      index: number,
    ): void => {
      const definition: SourceDefinition = definitions[index]!;

      if (index > 0) {
        statement.append(" OR ");
      }

      statement.append("(");
      appendOwnerCondition(statement, definition);

      if (entry.excludedOwnerIds.length > 0) {
        statement.append(" AND lower(");
        statement.append(definition.ownerColumn);
        statement.append(
          SQL`) NOT IN (${{
            type: TableColumnType.Text,
            value: new Includes(entry.excludedOwnerIds),
          }})`,
        );
      }

      statement.append(")");
    },
  );

  statement.append(") GROUP BY ownerKind, ");
  statement.append(first.ownerColumn);
  statement.append(
    SQL` ORDER BY records DESC, ownerId ASC LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.limit, 1),
    }} BY ownerKind`,
  );
  statement.append(readSettings());

  return statement;
}

// A listing of several sources' owners, as each source's own listing answers.
export function splitOwnersBySource(
  rows: Array<JSONObject>,
  sources: Array<TelemetrySampleSource>,
): Map<TelemetrySampleSource, Array<JSONObject>> {
  const bySource: Map<TelemetrySampleSource, Array<JSONObject>> = new Map();

  for (const source of sources) {
    bySource.set(source, []);
  }

  for (const row of rows) {
    const owners: Array<JSONObject> | undefined = bySource.get(
      readText(row["ownerKind"]) as TelemetrySampleSource,
    );

    if (!owners) {
      continue;
    }

    const owner: JSONObject = {
      ownerId: row["ownerId"],
      records: row["records"],
    };

    // Each owner's newest record times, when the listing picked them.
    if (row["newestTimes"] !== undefined) {
      owner["newestTimes"] = row["newestTimes"];
    }

    owners.push(owner);
  }

  return bySource;
}

/*
 * Only the records at the given times: nanoseconds since the epoch, as
 * text, as the owners' listing picked them (appendNewestTimes). The time
 * column leads the primary key after the project, so the read is narrowed
 * to the granules that hold those records. ClickHouse builds an IN
 * subquery's set before it reads the indexes
 * (use_index_for_in_with_subqueries), and this subquery reads no table, so
 * a Distributed table's shards each build it for themselves. A read's
 * times can run to TELEMETRY_SCAN_MAX_RECORDS_PER_READ, about 110 KB of
 * text: they are sent hex encoded, which Statement cuts into pieces under
 * the 128 KiB ClickHouse takes of a field.
 */
function appendRecordTimesIn(
  statement: Statement,
  source: SourceDefinition,
  recordTimes: Array<string>,
): void {
  statement.append(" AND ");
  statement.append(source.timeColumn);
  statement.append(
    SQL` IN (SELECT fromUnixTimestamp64Nano(toInt64(arrayJoin(${{
      type: TableColumnType.ArrayText,
      value: recordTimes,
      sendAsHex: true,
    }}))))`,
  );
}

/*
 * The newest records of the given owners in the window: at most `perOwner`
 * of each (LIMIT n BY), `total` in all, every value cut short.
 *
 * A wide table's records are read by the times its listing picked
 * (recordTimes), so the database reads the wide columns of the sampled
 * records' granules only, and none of the rest of the window. The times
 * were picked for each owner, but are read for all of them: an owner's
 * record at a time picked for another is never newer than the oldest
 * picked for itself, and LIMIT n BY keeps each owner's newest. Until
 * #12640 the times were picked here, by a subquery reading the window's
 * light columns: one more read of the window for each source sampled,
 * more than half of what a scan read.
 */
export function buildTelemetrySampleStatement(
  data: TelemetryReadWindow & {
    source: TelemetrySampleSource;
    ownerIds: Array<string>;
    perOwner: number;
    total: number;
    caps: TelemetrySampleCaps;
    /*
     * A wide table's (readsKeysFirst): the times of the records to read,
     * the owners' newestTimes - at most `perOwner` of each.
     */
    recordTimes?: Array<string> | undefined;
  },
): Statement {
  const source: SourceDefinition = SOURCES[data.source];
  const statement: Statement = SQL`SELECT `;
  statement.append(source.ownerColumn);
  statement.append(" AS ownerId");
  appendColumnsRead(statement, source, data.caps);
  statement.append(" FROM ");
  statement.append(tableOf(source.table));
  appendWhere(statement, source, data);
  appendOwnersIn(statement, source, data.ownerIds);

  if (source.readsKeysFirst) {
    appendRecordTimesIn(statement, source, data.recordTimes || []);
  }

  appendNewestPerOwner(statement, source, data.perOwner, data.total);
  statement.append(readSettings());

  return statement;
}

/*
 * One metric of one service: how many points it wrote in the window, the
 * minute it last wrote in, and how many points that minute holds - which
 * says how many series it has, and so how it is read.
 */
export interface MetricToRead {
  ownerId: string;
  metricName: string;
  points: number;
  newestMinute: Date;
  newestMinutePoints: number;
  /*
   * The minute it first wrote in, of the last day (the rollup's lookback):
   * a metric the service started writing lately is read first. Unknown
   * when the metrics were listed from the points, which reads no lookback.
   */
  firstMinute?: Date | undefined;
}

// The minute a moment is in: a rollup row's bucket.
function startOfMinute(moment: Date): Date {
  return new Date(Math.floor(moment.getTime() / 60_000) * 60_000);
}

// Since when a metric's first point makes it one the service started writing lately.
export function getNewMetricSince(until: Date): Date {
  return new Date(
    until.getTime() -
      TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS * 60 * 60 * 1000,
  );
}

// The rollup's rows of the given services, from `since` (inclusive) to `until`.
function appendRollupWhere(
  statement: Statement,
  data: {
    projectId: ObjectID;
    ownerIds: Array<string>;
    since: Date;
    until: Date;
    // The window's own end is in it; the day before it ends where the window starts.
    isUntilIncluded: boolean;
  },
): void {
  const source: SourceDefinition = SOURCES[TelemetrySampleSource.Metrics];

  statement.append(" FROM ");
  statement.append(tableOf(AnalyticsTableName.MetricItemAggMV1m));
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND bucketTime >= ${{
      type: TableColumnType.DateTime64,
      value: data.since,
    }} AND bucketTime `,
  );
  statement.append(data.isUntilIncluded ? "<=" : "<");
  statement.append(
    SQL` ${{
      type: TableColumnType.DateTime64,
      value: data.until,
    }} AND retentionDate >= now()`,
  );
  appendOwnersIn(statement, source, data.ownerIds);
}

/*
 * Which metrics each of the given services wrote in the window, at most
 * `perOwner` of each and `total` in all: how many points each wrote, the
 * minute it last wrote in and how many points that minute holds, and - from
 * the rollup - the minute it first wrote in, of the last day. Read from the
 * per-minute rollup the metrics table keeps (MetricItemAggMV1m) - a row per
 * metric per minute, never a point: the window's minutes counted one by one,
 * and of the rest of the day only each metric's first minute, so a day
 * costs a little more than the hour did (a metric's minutes of a day are a
 * granule of the rollup's or two, as its hour's are; measured with 900
 * metrics, 20 MiB of memory for either). The ones the services started
 * writing lately are listed first, then the busiest. When the rollup cannot
 * answer, the points' light columns of the window are read instead
 * (`fromRollup` false), which say when nothing first wrote. Only ids,
 * names, minutes and counts leave the database.
 */
export function buildTelemetryMetricsStatement(
  data: TelemetryReadWindow & {
    ownerIds: Array<string>;
    perOwner: number;
    total: number;
    fromRollup: boolean;
  },
): Statement {
  const source: SourceDefinition = SOURCES[TelemetrySampleSource.Metrics];
  const windowStart: Date = startOfMinute(data.since);
  const statement: Statement = SQL`SELECT ownerId, metricName, sum(windowPoints) AS points, max(lastMinute) AS newestMinute, max(lastMinutePoints) AS newestMinutePoints, min(firstWrote) AS firstMinute FROM (SELECT ownerId, metricName, sum(minutePoints) AS windowPoints, toUnixTimestamp(max(minute)) AS lastMinute, argMax(minutePoints, minute) AS lastMinutePoints, `;

  if (data.fromRollup) {
    // The window's minutes, one by one.
    statement.append(
      "toUnixTimestamp(min(minute)) AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, bucketTime AS minute, countMerge(valueCountState) AS minutePoints",
    );
    appendRollupWhere(statement, {
      projectId: data.projectId,
      ownerIds: data.ownerIds,
      since: windowStart,
      until: data.until,
      isUntilIncluded: true,
    });
    statement.append(
      " GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName",
    );

    // The rest of the day: only when each metric first wrote, never a count.
    const lookbackStart: Date = startOfMinute(
      new Date(
        data.until.getTime() -
          TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS * 60 * 60 * 1000,
      ),
    );

    if (lookbackStart.getTime() < windowStart.getTime()) {
      statement.append(
        " UNION ALL SELECT primaryEntityId AS ownerId, name AS metricName, 0 AS windowPoints, 0 AS lastMinute, 0 AS lastMinutePoints, toUnixTimestamp(min(bucketTime)) AS firstWrote",
      );
      appendRollupWhere(statement, {
        projectId: data.projectId,
        ownerIds: data.ownerIds,
        since: lookbackStart,
        until: windowStart,
        isUntilIncluded: false,
      });
      statement.append(" GROUP BY ownerId, metricName");
    }
  } else {
    // The points of the window alone: no metric's first minute is known.
    statement.append(
      "0 AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, toStartOfMinute(time) AS minute, count() AS minutePoints FROM ",
    );
    statement.append(tableOf(source.table));
    appendWhere(statement, source, data);
    appendOwnersIn(statement, source, data.ownerIds);
    statement.append(
      " GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName",
    );
  }

  statement.append(
    SQL`) GROUP BY ownerId, metricName HAVING points > 0 ORDER BY firstMinute >= ${{
      type: TableColumnType.BigNumber,
      value: Math.floor(getNewMetricSince(data.until).getTime() / 1000),
    }} DESC, points DESC, ownerId ASC, metricName ASC LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.perOwner, 1),
    }} BY ownerId LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.total, 1),
    }}`,
  );
  statement.append(readSettings());

  return statement;
}

// The points of a metric's newest minute, read as every sample reads a point.
function appendMetricPointColumns(
  statement: Statement,
  caps: TelemetrySampleCaps,
): void {
  const source: SourceDefinition = SOURCES[TelemetrySampleSource.Metrics];

  statement.append("SELECT ");
  statement.append(source.ownerColumn);
  statement.append(" AS ownerId");
  appendColumnsRead(statement, source, caps);
  statement.append(" FROM ");
  statement.append(tableOf(source.table));
}

/*
 * The metric a read is of, by its name: `name = <it>` for a name that is a
 * key (isMetricNameAKey); `name IN <a set of it>` for one a detector finds
 * a value in - a name built from a user's email - which no record
 * ClickHouse keeps may hold (#11623). The set is kept out of the plan,
 * built from a subquery the primary key prunes by as by the name, so the
 * read reads what it did (measured on ClickHouse 24.8 and 26.7). A name
 * that is a key stays a constant: a read of a hundred metrics plans in
 * the time it did.
 */
export function buildMetricNameCondition(
  metricName: string,
  customDetectors: ReadonlyArray<ScanDetector> = [],
): Statement {
  if (isMetricNameAKey(metricName, customDetectors)) {
    return SQL`name = ${{
      type: TableColumnType.Text,
      value: metricName,
    }}`;
  }

  return SQL`name IN ${{
    type: TableColumnType.Text,
    value: new Includes([metricName]),
    keepOutOfPlan: true,
  }}`;
}

// A metric's newest minute, by its place in the primary key.
function appendNewestMinuteOf(
  statement: Statement,
  metric: MetricToRead,
  customDetectors: ReadonlyArray<ScanDetector> | undefined,
): void {
  statement.append("(");
  statement.append(
    buildMetricNameCondition(metric.metricName, customDetectors || []),
  );
  statement.append(
    SQL` AND primaryEntityId = ${{
      type: TableColumnType.Text,
      value: metric.ownerId,
    }} AND time >= ${{
      type: TableColumnType.DateTime64,
      value: metric.newestMinute,
    }})`,
  );
}

/*
 * A point of each series of the given metrics' newest minutes, at least one
 * metric, at most `perMetric` series of each: one read of the metrics table
 * by each metric's range of its primary key (projectId, name,
 * primaryEntityId, time), so a granule two metrics share is read once.
 *
 * A series is its metric and its attributes - its resource's among them -
 * so the points' columns are read first and each series kept once, by a
 * 64-bit hash of the three (LIMIT 1 BY cityHash64(...), which streams with
 * a set of the series seen: at most the 16,384 points of an ordinary
 * metric's minute, 100 of them in the worst case 1.6 million, about 100
 * MiB and a fifth of a second on ClickHouse 26.7 - by the map itself it held
 * 546 MiB). Only then are `perMetric` of each metric's series read out,
 * every value cut short in the database. It reads the granules the points
 * did (issue #9756): a metric's first hundred points were a hundred series
 * only when every series wrote one point at a time, and a busy series wrote
 * them all where a quiet one wrote one.
 */
export function buildTelemetryMetricSampleStatement(
  data: TelemetryReadWindow & {
    metrics: Array<MetricToRead>;
    perMetric: number;
    caps: TelemetrySampleCaps;
    // The project's own types, which make a name that holds one a value (isMetricNameAKey).
    customDetectors?: ReadonlyArray<ScanDetector> | undefined;
  },
): Statement {
  const source: SourceDefinition = SOURCES[TelemetrySampleSource.Metrics];
  const statement: Statement = new Statement();

  statement.append("SELECT ");
  statement.append(source.ownerColumn);
  statement.append(" AS ownerId");
  appendColumnsRead(statement, source, data.caps);
  statement.append(
    " FROM (SELECT primaryEntityId, name, time, attributes FROM ",
  );
  statement.append(tableOf(source.table));
  appendWhere(statement, source, data);
  statement.append(" AND (");
  data.metrics.forEach((metric: MetricToRead, index: number): void => {
    if (index > 0) {
      statement.append(" OR ");
    }

    appendNewestMinuteOf(statement, metric, data.customDetectors);
  });
  statement.append(
    SQL`) LIMIT 1 BY cityHash64(primaryEntityId, name, attributes)) LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.perMetric, 1),
    }} BY primaryEntityId, name LIMIT ${{
      type: TableColumnType.Number,
      value: whole(data.perMetric * data.metrics.length, 1),
    }}`,
  );
  statement.append(readSettings());

  return statement;
}

/*
 * The first points of the given metrics' newest minutes, at least one
 * metric: a branch of its own for each, stopped at `perMetric` points - a
 * LIMIT with no ORDER BY ends the read there - for a metric whose newest
 * minute holds far more points than that (a label of a user's email, a
 * million series), which then costs what any metric costs.
 */
export function buildTelemetryLargeMetricSampleStatement(
  data: TelemetryReadWindow & {
    metrics: Array<MetricToRead>;
    perMetric: number;
    caps: TelemetrySampleCaps;
    customDetectors?: ReadonlyArray<ScanDetector> | undefined;
  },
): Statement {
  const source: SourceDefinition = SOURCES[TelemetrySampleSource.Metrics];
  const statement: Statement = SQL`SELECT * FROM (`;

  data.metrics.forEach((metric: MetricToRead, index: number): void => {
    statement.append(index === 0 ? "(" : " UNION ALL (");
    appendMetricPointColumns(statement, data.caps);
    appendWhere(statement, source, data);
    statement.append(" AND ");
    appendNewestMinuteOf(statement, metric, data.customDetectors);
    statement.append(
      SQL` LIMIT ${{
        type: TableColumnType.Number,
        value: whole(data.perMetric, 1),
      }})`,
    );
  });

  statement.append(")");
  statement.append(readSettings());

  return statement;
}

/*
 * Where a metric sits on its service's rotation: a number from its name
 * alone - 48 bits of its SHA-256 - so the order is the same every hour and
 * on every server, whatever the metric wrote and whichever metrics came and
 * went beside it.
 */
export function getMetricRotationPosition(metricName: string): number {
  return parseInt(
    createHash("sha256").update(metricName).digest("hex").slice(0, 12),
    16,
  );
}

/*
 * What a service's metrics store keeps of its rotation (its
 * contentScanState): the rotation position of the last metric read in
 * turn - a number, never a name. DataSecurityRunner reads it back before a
 * scan.
 */
export const METRIC_ROTATION_CURSOR_STATE_KEY: string = "metricRotationCursor";

// The largest rotation position: 48 bits (getMetricRotationPosition).
const MAX_METRIC_ROTATION_POSITION: number = 2 ** 48 - 1;

// Where a metrics store's rotation stopped, read defensively from its state.
export function readMetricRotationCursor(state: unknown): number | undefined {
  if (!state || typeof state !== "object" || Array.isArray(state)) {
    return undefined;
  }

  const cursor: unknown = (state as JSONObject)[
    METRIC_ROTATION_CURSOR_STATE_KEY
  ];

  return typeof cursor === "number" &&
    Number.isInteger(cursor) &&
    cursor >= 0 &&
    cursor <= MAX_METRIC_ROTATION_POSITION
    ? cursor
    : undefined;
}

// The most of a scan's in-turn reads of a service that its new metrics may take.
export function getNewMetricSlots(inTurn: number, turn: number): number {
  const reads: number = Math.max(0, Math.trunc(inTurn));
  const hour: number = Math.max(0, Math.trunc(turn) || 0);

  // Half of them, the odd one every other hour: over two hours, exactly half.
  return Math.floor(((hour + 1) * reads) / 2) - Math.floor((hour * reads) / 2);
}

function byName(a: MetricToRead, b: MetricToRead): number {
  return a.metricName < b.metricName ? -1 : a.metricName > b.metricName ? 1 : 0;
}

function isNewMetric(metric: MetricToRead, newSince: Date): boolean {
  return (
    metric.firstMinute instanceof Date &&
    metric.firstMinute.getTime() >= newSince.getTime()
  );
}

// What a scan reads of its services' metrics, and where each rotation stopped.
export interface MetricScanPlan {
  metrics: Array<MetricToRead>;
  /*
   * By service (its id in lower case): the rotation position of the last
   * metric read in turn, which the next scan goes on from - kept with the
   * service's metrics store (contentScanState).
   */
  cursors: Map<string, number>;
  // By service: how many of the metrics it started writing lately are read.
  newMetricsRead: Map<string, number>;
  /*
   * By service: how many of its reads are ones other services left unused,
   * beyond its own share (#9947). None for a service that got none.
   */
  extraReads: Map<string, number>;
}

/*
 * How many of its metrics each service reads in a scan (#9947), by service
 * (its id in lower case), from how many each has:
 *
 *  1. Its share: `share` metrics, or every one of its metrics when it has
 *     fewer. No service reads fewer than that, however many metrics the
 *     others have, so none starves.
 *  2. Then the reads that leaves unused of the scan's `total` - a service
 *     with three metrics leaves seven of its ten, and a total that does not
 *     divide by the services leaves the rest - go round the services that
 *     still have metrics waiting their turn, one read each a round, until
 *     none is left or no service is waiting. Every service waiting gets as
 *     many as the others, unless it runs out of metrics first, and then the
 *     others share what it could not take.
 *  3. The rounds start at a service that moves on each hour (`turn`), in
 *     the order of their ids, so the odd reads a round leaves over go to
 *     each service in turn rather than to the same one every hour.
 *
 * So a scan never reads more than `total` - or one metric of each service,
 * when there are more services than that, as before - and a read goes
 * unused only when every service's metrics are all read.
 */
export function getMetricReadsByOwner(data: {
  metricsByOwner: ReadonlyMap<string, number>;
  share: number;
  total: number;
  turn: number;
}): Map<string, number> {
  const owners: Array<string> = Array.from(data.metricsByOwner.keys()).sort();
  const reads: Map<string, number> = new Map();
  const share: number = whole(data.share, 1);
  let spare: number = whole(data.total, 1);

  for (const owner of owners) {
    const own: number = Math.min(
      whole(data.metricsByOwner.get(owner) || 0, 0),
      share,
    );

    reads.set(owner, own);
    spare -= own;
  }

  if (spare <= 0 || owners.length === 0) {
    return reads;
  }

  const start: number = Math.max(0, Math.trunc(data.turn) || 0) % owners.length;
  let isAnyWaiting: boolean = true;

  while (spare > 0 && isAnyWaiting) {
    isAnyWaiting = false;

    for (let step: number = 0; step < owners.length && spare > 0; step++) {
      const owner: string = owners[(start + step) % owners.length]!;
      const read: number = reads.get(owner) || 0;

      if (read < whole(data.metricsByOwner.get(owner) || 0, 0)) {
        reads.set(owner, read + 1);
        spare--;
        isAnyWaiting = true;
      }
    }
  }

  return reads;
}

/*
 * Which of each service's metrics a scan reads: how many each reads is
 * getMetricReadsByOwner's - its share, `perOwner` (fewer when `total`
 * cannot give every service that many), then the reads others leave
 * unused - and which ones (issue #9755):
 *
 *  - its busiest half of its share, the likeliest to have many series:
 *    most points in the window, ties by name;
 *  - then, of the rest of its reads, the metrics it started writing lately
 *    (first written since `newSince`, from the rollup's day): new code,
 *    where a new leak usually comes from, read the hour it ships. They take
 *    at most half of those reads (getNewMetricSlots), the rest staying with
 *    the rotation however many new ones keep coming; when there are more
 *    than that, the next ones each hour;
 *  - then the rest, in turn: every metric of the service has a place on a
 *    ring fixed by its name (getMetricRotationPosition), and each scan
 *    reads the next ones after where the last one stopped (`cursors`),
 *    passing over those already read this scan.
 *
 * The reads a service gets beyond its share are all in-turn reads (#9947):
 * its busiest stay its share's half, and the extra reads go to its new
 * metrics and its rotation, which they move on faster - its cursor goes as
 * far as the reads it got.
 *
 * So the rotation goes round the ring, each metric once, at least `inTurn`
 * a scan when nothing is new - `perOwner - floor(perOwner / 2)`, plus the
 * reads it got that others left unused - and at least half of that when
 * new metrics take their share: a service of M metrics has each read at
 * least once every ceil(M / inTurn) hours - every 2 * ceil(M / inTurn)
 * hours while it starts new ones every hour. With no reads to spare, that
 * is its share's bound; reads others leave unused only shorten it. The
 * order no longer moves when what a metric wrote does, which it did when
 * the rest went by points: a metric could miss its turn for good.
 */
export function planMetricsToRead(data: {
  metrics: ReadonlyArray<MetricToRead>;
  perOwner: number;
  total: number;
  turn: number;
  // The first minute at or after which a metric is one the service started writing lately.
  newSince?: Date | undefined;
  // By service (lower case): where its rotation stopped last time.
  cursors?: ReadonlyMap<string, number> | undefined;
}): MetricScanPlan {
  const byOwner: Map<string, Array<MetricToRead>> = new Map();
  const plan: MetricScanPlan = {
    metrics: [],
    cursors: new Map(),
    newMetricsRead: new Map(),
    extraReads: new Map(),
  };

  for (const metric of data.metrics) {
    const owner: string = metric.ownerId.toLowerCase();
    const metrics: Array<MetricToRead> = byOwner.get(owner) || [];

    metrics.push(metric);
    byOwner.set(owner, metrics);
  }

  if (byOwner.size === 0) {
    return plan;
  }

  const perOwner: number = Math.max(
    1,
    Math.min(whole(data.perOwner, 1), Math.floor(data.total / byOwner.size)),
  );
  const turn: number = Math.max(0, Math.trunc(data.turn) || 0);
  const metricsByOwner: Map<string, number> = new Map();

  for (const [owner, metrics] of byOwner) {
    metricsByOwner.set(owner, metrics.length);
  }

  const readsByOwner: Map<string, number> = getMetricReadsByOwner({
    metricsByOwner,
    share: perOwner,
    total: data.total,
    turn,
  });

  for (const [owner, metrics] of byOwner) {
    const previous: number | undefined = data.cursors?.get(owner);
    const reads: number = readsByOwner.get(owner) || 0;
    const extra: number = reads - Math.min(metrics.length, perOwner);

    if (typeof previous === "number" && Number.isFinite(previous)) {
      // Nothing read in turn this time: the rotation stays where it was.
      plan.cursors.set(owner, previous);
    }

    if (extra > 0) {
      plan.extraReads.set(owner, extra);
    }

    if (metrics.length <= reads) {
      plan.metrics.push(...[...metrics].sort(byName));
      continue;
    }

    const read: Set<MetricToRead> = new Set();
    const busiest: Array<MetricToRead> = [...metrics]
      .sort((a: MetricToRead, b: MetricToRead): number => {
        return b.points - a.points || byName(a, b);
      })
      .slice(0, Math.floor(perOwner / 2));

    for (const metric of busiest) {
      read.add(metric);
    }

    /*
     * Its share's in-turn reads, which set where the next new metrics
     * start each hour, and all of them with the ones others left unused.
     */
    const shareInTurn: number = perOwner - busiest.length;
    const inTurn: number = reads - busiest.length;
    const ring: Array<{ metric: MetricToRead; position: number }> = metrics
      .map(
        (metric: MetricToRead): { metric: MetricToRead; position: number } => {
          return {
            metric,
            position: getMetricRotationPosition(metric.metricName),
          };
        },
      )
      .sort(
        (
          a: { metric: MetricToRead; position: number },
          b: { metric: MetricToRead; position: number },
        ): number => {
          return a.position - b.position || byName(a.metric, b.metric);
        },
      );

    /*
     * The ones it started writing lately, in their ring's order, the next of
     * them each hour: the start moves on by the share's slots, which reads
     * left unused only add to, so none is passed over.
     */
    if (data.newSince) {
      const newOnes: Array<MetricToRead> = ring
        .map((entry: { metric: MetricToRead; position: number }) => {
          return entry.metric;
        })
        .filter((metric: MetricToRead): boolean => {
          return !read.has(metric) && isNewMetric(metric, data.newSince!);
        });
      const slots: number = Math.min(
        newOnes.length,
        getNewMetricSlots(inTurn, turn),
      );
      const start: number =
        newOnes.length > 0
          ? Math.floor((turn * shareInTurn) / 2) % newOnes.length
          : 0;

      for (let index: number = 0; index < slots; index++) {
        read.add(newOnes[(start + index) % newOnes.length]!);
      }

      plan.newMetricsRead.set(owner, slots);
    }

    // The rest in turn: the next ones on the ring after where it stopped.
    const inTurnLeft: number = reads - read.size;
    const after: number =
      typeof previous === "number" && Number.isFinite(previous) ? previous : -1;
    let from: number = ring.findIndex(
      (entry: { metric: MetricToRead; position: number }): boolean => {
        return entry.position > after;
      },
    );

    if (from < 0) {
      from = 0;
    }

    let taken: number = 0;

    for (
      let step: number = 0;
      step < ring.length && taken < inTurnLeft;
      step++
    ) {
      const entry: { metric: MetricToRead; position: number } =
        ring[(from + step) % ring.length]!;

      if (read.has(entry.metric)) {
        continue;
      }

      read.add(entry.metric);
      plan.cursors.set(owner, entry.position);
      taken++;
    }

    plan.metrics.push(
      ...metrics.filter((metric: MetricToRead): boolean => {
        return read.has(metric);
      }),
    );
  }

  return plan;
}

// Reading the rows: ClickHouse answers a tuple as an array, a map as an object.

export function readText(value: unknown): string {
  if (typeof value === "string") {
    return value;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }

  return "";
}

function readCount(value: unknown): number {
  const count: number = typeof value === "number" ? value : Number(value);

  return Number.isFinite(count) && count > 0 ? Math.trunc(count) : 0;
}

function tupleParts(value: unknown): Array<unknown> {
  if (Array.isArray(value)) {
    return value;
  }

  if (value && typeof value === "object") {
    return Object.values(value as Record<string, unknown>);
  }

  return [];
}

export function readPairs(value: unknown): Array<[string, string]> {
  const pairs: Array<[string, string]> = [];

  if (Array.isArray(value)) {
    for (const item of value) {
      const parts: Array<unknown> = tupleParts(item);
      const key: string = readText(parts[0]);

      if (key) {
        pairs.push([key, readText(parts[1])]);
      }
    }

    return pairs;
  }

  if (value && typeof value === "object") {
    for (const [key, entry] of Object.entries(
      value as Record<string, unknown>,
    )) {
      pairs.push([key, readText(entry)]);
    }
  }

  return pairs;
}

export interface ReadEvent {
  name: string;
  attributes: Array<[string, string]>;
}

export function readEvents(value: unknown): Array<ReadEvent> {
  if (!Array.isArray(value)) {
    return [];
  }

  const events: Array<ReadEvent> = [];

  for (const item of value) {
    const parts: Array<unknown> = tupleParts(item);

    if (parts.length >= 2) {
      events.push({
        name: readText(parts[0]),
        attributes: readPairs(parts[1]),
      });
    }
  }

  return events;
}

// The most characters of a cut escape sequence (é) given up to read the rest.
const MAX_CUT_ESCAPE_LENGTH: number = 6;

/*
 * An event attribute's value as JSON wrote it: a string in quotes, or a
 * number, a boolean, an array as their text. A string the read cut short
 * has lost its closing quote, and maybe half an escape sequence: it is
 * closed again rather than read with its escapes, so "\nghp_..." does not
 * hide a token behind the letter n.
 */
export function fromRawJsonValue(raw: string): string {
  const text: string = raw.trim();

  if (text === "null") {
    return "";
  }

  if (!text.startsWith('"')) {
    return text;
  }

  for (let cut: number = 0; cut <= MAX_CUT_ESCAPE_LENGTH; cut++) {
    const candidate: string =
      cut === 0 ? text : text.slice(0, text.length - cut + 1) + '"';

    if (candidate.length < 2) {
      break;
    }

    try {
      const parsed: unknown = JSON.parse(candidate);

      if (typeof parsed === "string") {
        return parsed;
      }
    } catch {
      // Not whole yet: try closing it a character earlier.
    }
  }

  return text.slice(1);
}

function isAllDigits(text: string): boolean {
  if (text.length === 0) {
    return false;
  }

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code < 48 || code > 57) {
      return false;
    }
  }

  return true;
}

/*
 * An attribute key with its numbered parts folded, as FieldCollector folds
 * array positions: gen_ai.prompt.3.content is gen_ai.prompt[].content, so
 * the twenty messages of a chat are one location, not twenty. Written once,
 * beside the scrub rules that name attributes by the same keys
 * (Types/Telemetry/ScrubRuleKeys, #10366), so a finding's key names the
 * attribute it was found in.
 */
export { foldAttributeKey };

const CONVERSATION_ATTRIBUTE_KEYS: ReadonlySet<string> = new Set([
  ...LlmPromptJsonAttributeKeys,
  ...LlmCompletionJsonAttributeKeys,
  ...LlmSystemInstructionsAttributeKeys,
  ...LlmToolCallArgumentsAttributeKeys,
  ...LlmToolCallResultAttributeKeys,
  ...LlmResponseToolCallsAttributeKeys,
]);

const INDEXED_MESSAGE_CONVENTIONS: ReadonlyArray<LlmIndexedMessageConvention> =
  [
    ...LlmPromptIndexedMessageConventions,
    ...LlmCompletionIndexedMessageConventions,
  ];

const CONVERSATION_EVENT_NAMES: ReadonlySet<string> = new Set([
  ...LlmPromptEventNames,
  ...LlmCompletionEventNames,
  LlmInferenceDetailsEventName,
]);

/*
 * Whether an attribute of an AI call holds what was said: a prompt, an
 * answer, the system instructions, a tool call's arguments or result - in
 * one JSON attribute (gen_ai.input.messages) or a numbered message's parts
 * (gen_ai.prompt.0.content, llm.output_messages.1.message.content), its
 * role aside.
 */
export function isConversationContentKey(key: string): boolean {
  if (CONVERSATION_ATTRIBUTE_KEYS.has(key)) {
    return true;
  }

  for (const convention of INDEXED_MESSAGE_CONVENTIONS) {
    const prefix: string = convention.prefix + ".";

    if (!key.startsWith(prefix)) {
      continue;
    }

    const rest: string = key.slice(prefix.length);
    const dot: number = rest.indexOf(".");

    if (dot > 0 && isAllDigits(rest.slice(0, dot))) {
      return rest.slice(dot + 1) !== convention.roleSuffix;
    }
  }

  return false;
}

export function isConversationEventName(name: string): boolean {
  return CONVERSATION_EVENT_NAMES.has(name);
}

/*
 * Whether a scan's exclusions leave a location out: one named whole, a
 * location under one (attributes.http -> attributes.http.url), or an
 * attribute key named bare (http.url -> attributes.http.url,
 * spans.attributes.http.url).
 */
export function isExcludedLocation(
  location: string,
  exclusions: ReadonlyArray<string>,
): boolean {
  if (exclusions.length === 0) {
    return false;
  }

  const attributesAt: number = location.indexOf("attributes.");
  const key: string =
    attributesAt >= 0
      ? location.slice(attributesAt + "attributes.".length)
      : "";

  for (const raw of exclusions) {
    const exclusion: string = typeof raw === "string" ? raw.trim() : "";

    if (!exclusion) {
      continue;
    }

    for (const candidate of [location, key]) {
      if (
        candidate &&
        (candidate === exclusion ||
          candidate.startsWith(exclusion + ".") ||
          candidate.startsWith(exclusion + "[]"))
      ) {
        return true;
      }
    }
  }

  return false;
}

interface ScanContext {
  window: TelemetryReadWindow;
  options: ContentScanOptions;
  perOwnerLimit: number;
  maxOwners: number;
  bytesLeft: number;
  stores: Map<string, StoreSample>;
  // Owners whose store of a kind turned content scanning off: never read.
  ownersNotScanned: TelemetryOwnersNotScanned;
  // By metric name: whether it is a key a finding may keep (isMetricNameAKey).
  metricNamesAsKeys: Map<string, boolean>;
  // By service (lower case): where its metrics' rotation stopped last scan.
  metricCursors: ReadonlyMap<string, number>;
  /*
   * By source: the sources of the same table read later in this scan,
   * whose owners its listing lists too (buildTelemetryOwnersOfTableStatement).
   */
  listedWith: ReadonlyMap<
    TelemetrySampleSource,
    ReadonlyArray<TelemetrySampleSource>
  >;
  // By source: its owners, listed with an earlier source's, or why not.
  ownersListed: Map<TelemetrySampleSource, Array<JSONObject> | Error>;
}

interface SourceRead {
  label: string;
  recordsInWindow: number;
  recordsRead: number;
  // Metrics only: how many of the service's metrics were read.
  metricsRead?: number | undefined;
}

// What one store's sample holds while it is read.
class StoreSample {
  public readonly ownerId: string;
  public readonly kind: DataStoreKind;
  public readonly isRumApplication: boolean;
  public readonly collector: FieldCollector;
  public readonly locationKinds: Map<string, DataStoreLocationKind> = new Map();
  public readonly valueCounts: Map<string, number> = new Map();
  /*
   * The record each value the collector holds came from, in the same order
   * as its values at that location (null for a record with no time): the
   * collector keeps every value it is handed while addValue lets one
   * through, so the two stay aligned.
   */
  public readonly recordsByLocation: Map<
    string,
    Array<FindingSampleRecord | null>
  > = new Map();
  public readonly seenSessions: Set<string> = new Set();
  public readonly reads: Array<SourceRead> = [];
  public readonly warnings: Array<string> = [];
  public rowsRead: number = 0;
  public bytesRead: number = 0;
  public isComplete: boolean = true;
  public tooManyLocations: boolean = false;
  public outOfBudget: boolean = false;
  /*
   * A metrics store: where its service's rotation stopped (MetricScanPlan),
   * kept for the next scan, how many metrics it started writing lately
   * this one read, and how many of its reads other services left unused.
   */
  public metricCursor: number | undefined = undefined;
  public newMetricsRead: number = 0;
  public extraMetricReads: number = 0;

  private readonly maxValuesPerLocation: number;
  /*
   * A metric's sample: each value is classified once at its location,
   * however many points and series repeat it (seenValues).
   */
  private readonly isDistinctValues: boolean;
  private readonly seenValues: Map<string, Set<string>> = new Map();

  public constructor(data: {
    ownerId: string;
    kind: DataStoreKind;
    isRumApplication: boolean;
    maxValuesPerLocation: number;
    isDistinctValues?: boolean | undefined;
  }) {
    this.ownerId = data.ownerId;
    this.kind = data.kind;
    this.isRumApplication = data.isRumApplication;
    this.maxValuesPerLocation = data.maxValuesPerLocation;
    this.isDistinctValues = Boolean(data.isDistinctValues);
    this.collector = new FieldCollector({
      maxFields: TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE,
      maxValuesPerField: data.maxValuesPerLocation,
      maxValueLength: TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH,
    });
  }

  public warn(warning: string): void {
    if (!this.warnings.includes(warning)) {
      this.warnings.push(warning);
    }
  }

  /*
   * One value at one location, unless the scan leaves it out or is full,
   * and the record it came from.
   */
  public addValue(
    location: string,
    locationKind: DataStoreLocationKind,
    value: string,
    context: ScanContext,
    record: FindingSampleRecord | null = null,
  ): void {
    if (
      !value ||
      isExcludedLocation(location, context.options.exclusions || [])
    ) {
      return;
    }

    if (!this.locationKinds.has(location)) {
      if (this.locationKinds.size >= TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE) {
        this.tooManyLocations = true;
        return;
      }

      this.locationKinds.set(location, locationKind);
    }

    const seen: Set<string> | undefined = this.isDistinctValues
      ? this.seenValues.get(location) || new Set()
      : undefined;

    // A value this location already holds, from another point or series.
    if (seen?.has(value)) {
      return;
    }

    const count: number = this.valueCounts.get(location) || 0;

    if (count >= this.maxValuesPerLocation) {
      return;
    }

    if (context.bytesLeft < value.length) {
      this.outOfBudget = true;
      // Spent: nothing more is classified, and no other source is read.
      context.bytesLeft = 0;
      return;
    }

    context.bytesLeft -= value.length;
    this.bytesRead += value.length;
    this.valueCounts.set(location, count + 1);
    this.collector.addValue(location, value);

    if (seen) {
      seen.add(value);
      this.seenValues.set(location, seen);
    }

    const records: Array<FindingSampleRecord | null> =
      this.recordsByLocation.get(location) || [];

    records.push(record);
    this.recordsByLocation.set(location, records);
  }
}

/*
 * A sampled row as a reference to its record: when it was written and the
 * keys it carries (appendSampleRecordKeys) - for a log line, its own id;
 * for a metric's point, the metric's name. Null for a row with no time.
 */
export function readSampleRecord(row: JSONObject): FindingSampleRecord | null {
  return toFindingSampleRecord({
    time: Number(readText(row["readRecordTime"])),
    traceId: readText(row["readTraceId"]),
    spanId: readText(row["readSpanId"]),
    sessionId: readText(row["readSessionId"]),
    logId: readText(row["readLogId"]),
    metricName: readText(row["readMetricName"]),
  });
}

// A reference without the metric it is a point of.
function withoutMetricName(
  record: FindingSampleRecord | null,
): FindingSampleRecord | null {
  if (!record || record.metricName === undefined) {
    return record;
  }

  const kept: FindingSampleRecord = { ...record };

  delete kept.metricName;

  return kept;
}

/*
 * Whether a metric's name is a key a finding may keep with its records:
 * no detector of any type finds anything in it, the project's own types
 * included, whatever the project turned off - a name built from a user's
 * email is a value, which a reference never holds.
 */
export function isMetricNameAKey(
  metricName: string,
  customDetectors: ReadonlyArray<ScanDetector> = [],
): boolean {
  if (!metricName) {
    return false;
  }

  return (
    findSensitiveValues(metricName, {
      detectors:
        customDetectors.length > 0
          ? [...BUILT_IN_DETECTORS, ...customDetectors]
          : BUILT_IN_DETECTORS,
    }).length === 0
  );
}

/*
 * By data type, the records of a location's values that held it, the newest
 * first and each once: the values the classifier named
 * (matchedValueIndexes), mapped to the records they came from. None when the
 * values and their records are not aligned, rather than the wrong records.
 */
export function getSampleRecordsByDataType(data: {
  classifications: ReadonlyArray<FieldClassification>;
  records: ReadonlyArray<FindingSampleRecord | null> | undefined;
  valueCount: number;
}): Record<string, Array<FindingSampleRecord>> {
  const byDataType: Record<string, Array<FindingSampleRecord>> = {};

  if (!data.records || data.records.length !== data.valueCount) {
    return byDataType;
  }

  for (const classification of data.classifications) {
    const records: Array<FindingSampleRecord> = [];
    const seen: Set<string> = new Set();

    for (const index of classification.matchedValueIndexes || []) {
      const record: FindingSampleRecord | null | undefined =
        data.records[index];

      if (!record || records.length >= MAX_FINDING_SAMPLE_RECORDS) {
        continue;
      }

      const key: string = getFindingSampleRecordKey(record);

      if (!seen.has(key)) {
        seen.add(key);
        records.push(record);
      }
    }

    byDataType[classification.dataTypeId] = records;
  }

  return byDataType;
}

function storeKey(kind: DataStoreKind, ownerId: string): string {
  return `${kind}|${ownerId.toLowerCase()}`;
}

function sampleOf(
  context: ScanContext,
  source: SourceDefinition,
  ownerId: string,
): StoreSample {
  const key: string = storeKey(source.kind, ownerId);
  let sample: StoreSample | undefined = context.stores.get(key);

  if (!sample) {
    sample = new StoreSample({
      ownerId,
      kind: source.kind,
      isRumApplication: source.owner !== "service",
      maxValuesPerLocation: context.perOwnerLimit,
      // A series' labels repeat on every point: each is classified once.
      isDistinctValues: source.source === TelemetrySampleSource.Metrics,
    });
    context.stores.set(key, sample);
  }

  return sample;
}

export function capsOf(
  source: SourceDefinition,
  options: ContentScanOptions,
): TelemetrySampleCaps {
  const perObject: number =
    options.limits.maxBytesPerObject > 0
      ? options.limits.maxBytesPerObject
      : TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH;
  const isConversation: boolean =
    source.source === TelemetrySampleSource.AiConversations;

  return {
    textLength: Math.min(TELEMETRY_SCAN_MAX_TEXT_LENGTH, perObject),
    attributeValueLength: Math.min(
      isConversation
        ? TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH
        : TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH,
      perObject,
    ),
    attributesPerRecord: isConversation
      ? TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD
      : TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD,
    eventsPerSpan: TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN,
    attributesPerEvent: TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT,
  };
}

// One value a record holds, at the location a finding names it by.
export interface TelemetryRecordValue {
  location: string;
  locationKind: DataStoreLocationKind;
  value: string;
  /*
   * For an attribute: its key as the record has it, numbered parts and all
   * (gen_ai.prompt.3.content) - what a record's excerpt names it by.
   */
  field?: string | undefined;
  // For a span event's attribute: the event's name.
  event?: string | undefined;
}

function readAttributeValues(
  data: {
    base: string;
    pairs: Array<[string, string]>;
    caps: TelemetrySampleCaps;
    isConversation: boolean;
    /*
     * Whether a key under OneUptime's own prefix is left out: an attribute
     * it stamps itself is no data of the project's. A session's tags are
     * all the page's - the recorders add none - so none of them is.
     */
    isOneUptimeKeySkipped?: boolean | undefined;
  },
  values: Array<TelemetryRecordValue>,
): void {
  for (const [key, value] of data.pairs.slice(
    0,
    data.caps.attributesPerRecord,
  )) {
    const boundedKey: string = key.slice(0, TELEMETRY_SCAN_MAX_KEY_LENGTH);

    if (
      data.isOneUptimeKeySkipped !== false &&
      boundedKey.startsWith(ONEUPTIME_ATTRIBUTE_PREFIX)
    ) {
      continue;
    }

    const foldedKey: string = foldAttributeKey(boundedKey);
    const boundedValue: string = value.slice(0, data.caps.attributeValueLength);

    if (data.isConversation && isConversationContentKey(boundedKey)) {
      // What was said to or by the model: named for its key, read as text.
      values.push({
        location: foldedKey,
        locationKind: DataStoreLocationKind.Body,
        value: boundedValue,
        field: boundedKey,
      });
      continue;
    }

    values.push({
      location: data.base + foldedKey,
      locationKind: DataStoreLocationKind.Attribute,
      value: boundedValue,
      field: boundedKey,
    });
  }
}

function readEventValues(
  data: {
    events: Array<ReadEvent>;
    caps: TelemetrySampleCaps;
    isConversation: boolean;
  },
  values: Array<TelemetryRecordValue>,
): void {
  for (const event of data.events.slice(0, data.caps.eventsPerSpan)) {
    const eventName: string = event.name.slice(
      0,
      TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH,
    );
    const location: string =
      "events." + (foldAttributeKey(eventName) || "event");
    const isConversationEvent: boolean =
      data.isConversation && isConversationEventName(eventName);

    for (const [key, raw] of event.attributes.slice(
      0,
      data.caps.attributesPerEvent,
    )) {
      const boundedKey: string = key.slice(0, TELEMETRY_SCAN_MAX_KEY_LENGTH);
      const value: string = fromRawJsonValue(
        raw.slice(0, data.caps.attributeValueLength + 2),
      ).slice(0, data.caps.attributeValueLength);
      const isContent: boolean =
        isConversationEvent ||
        (data.isConversation && isConversationContentKey(boundedKey));

      values.push({
        location: location + "." + foldAttributeKey(boundedKey),
        locationKind: isContent
          ? DataStoreLocationKind.Body
          : DataStoreLocationKind.Attribute,
        value,
        field: boundedKey,
        event: eventName,
      });
    }
  }
}

/*
 * Every value one record of a source holds, each with the location a
 * finding names it by, in the order a scan reads them: what a scan
 * classifies (addRecord), and what a finding's records are matched on
 * (TelemetryFindingOccurrences), from this one reading of the row - so a
 * record a finding points at holds what the scan found there. A row holds
 * the columns the read selected (appendColumnsRead); empty values are left
 * out. Null for a source with no records to read.
 */
export function readTelemetryRecordValues(
  source: TelemetrySampleSource,
  row: JSONObject,
  caps: TelemetrySampleCaps,
): Array<TelemetryRecordValue> | null {
  const values: Array<TelemetryRecordValue> = [];
  const attributes: Array<[string, string]> = readPairs(row["readAttributes"]);

  switch (source) {
    case TelemetrySampleSource.Logs:
      values.push({
        location: "body",
        locationKind: DataStoreLocationKind.Body,
        value: readText(row["readBody"]).slice(0, caps.textLength),
      });
      readAttributeValues(
        { base: "attributes.", pairs: attributes, caps, isConversation: false },
        values,
      );
      break;
    case TelemetrySampleSource.Traces:
    case TelemetrySampleSource.AiConversations: {
      const isConversation: boolean =
        source === TelemetrySampleSource.AiConversations;

      readAttributeValues(
        { base: "attributes.", pairs: attributes, caps, isConversation },
        values,
      );
      readEventValues(
        { events: readEvents(row["readEvents"]), caps, isConversation },
        values,
      );
      break;
    }
    case TelemetrySampleSource.Exceptions:
      values.push({
        location: "message",
        locationKind: DataStoreLocationKind.Body,
        value: readText(row["readMessage"]).slice(0, caps.textLength),
      });
      values.push({
        location: "stackTrace",
        locationKind: DataStoreLocationKind.Body,
        value: readText(row["readStackTrace"]).slice(0, caps.textLength),
      });
      readAttributeValues(
        { base: "attributes.", pairs: attributes, caps, isConversation: false },
        values,
      );
      break;
    case TelemetrySampleSource.RumLogs:
    case TelemetrySampleSource.RumSpans:
      // A RUM application's spans and logs: their attributes only.
      readAttributeValues(
        {
          base:
            source === TelemetrySampleSource.RumLogs
              ? "logs.attributes."
              : "spans.attributes.",
          pairs: attributes,
          caps,
          isConversation: false,
        },
        values,
      );
      break;
    case TelemetrySampleSource.RumSessions:
      readAttributeValues(
        {
          base: "sessions.attributes.",
          pairs: attributes,
          caps,
          isConversation: false,
        },
        values,
      );
      // Its tags, which every reader of the session list reads (#11458).
      readAttributeValues(
        {
          base: RUM_SESSION_TAGS_PREFIX,
          pairs: readPairs(row["readTags"]),
          caps,
          isConversation: false,
          isOneUptimeKeySkipped: false,
        },
        values,
      );
      readAttributeValues(
        {
          base: "sessions.identifiedUserTraits.",
          pairs: readPairs(row["readTraits"]),
          caps,
          isConversation: false,
        },
        values,
      );
      values.push({
        location: "sessions.identifiedUserLabel",
        locationKind: DataStoreLocationKind.Field,
        value: readText(row["readLabel"]).slice(0, caps.attributeValueLength),
      });
      break;
    case TelemetrySampleSource.Metrics:
      // The metric's name, then its point's attributes, its resource's among them.
      values.push({
        location: METRIC_NAME_LOCATION,
        locationKind: DataStoreLocationKind.Field,
        value: readText(row["readMetricName"]).slice(
          0,
          TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
        ),
      });
      readAttributeValues(
        { base: "attributes.", pairs: attributes, caps, isConversation: false },
        values,
      );
      break;
    default:
      return null;
  }

  return values.filter((value: TelemetryRecordValue): boolean => {
    return value.value.length > 0;
  });
}

// One sampled record into its store's sample; false for one already read.
function addRecord(data: {
  sample: StoreSample;
  source: SourceDefinition;
  row: JSONObject;
  context: ScanContext;
  caps: TelemetrySampleCaps;
}): boolean {
  const { sample, source, row, context, caps } = data;

  if (source.source === TelemetrySampleSource.RumSessions) {
    // The table keeps every version of a session: one is read.
    const sessionId: string = readText(row["readSessionId"]);

    if (sessionId) {
      if (sample.seenSessions.has(sessionId)) {
        return false;
      }

      sample.seenSessions.add(sessionId);
    }
  }

  const values: Array<TelemetryRecordValue> | null = readTelemetryRecordValues(
    source.source,
    row,
    caps,
  );

  if (!values) {
    return false;
  }

  const record: FindingSampleRecord | null = readSampleRecord(row);
  /*
   * A metric's point keeps its metric's name as its key - but never for a
   * finding in the name itself, nor when the name holds sensitive data.
   */
  const recordWithoutName: FindingSampleRecord | null =
    withoutMetricName(record);
  let recordOfAttributes: FindingSampleRecord | null = recordWithoutName;

  if (record?.metricName) {
    let isKey: boolean | undefined = context.metricNamesAsKeys.get(
      record.metricName,
    );

    if (isKey === undefined) {
      isKey = isMetricNameAKey(
        record.metricName,
        context.options.customDetectors || [],
      );
      context.metricNamesAsKeys.set(record.metricName, isKey);
    }

    recordOfAttributes = isKey ? record : recordWithoutName;
  }

  for (const value of values) {
    sample.addValue(
      value.location,
      value.locationKind,
      value.value,
      context,
      value.location === METRIC_NAME_LOCATION &&
        source.source === TelemetrySampleSource.Metrics
        ? recordWithoutName
        : recordOfAttributes,
    );
  }

  sample.rowsRead++;

  return true;
}

async function runRead(
  source: SourceDefinition,
  statement: Statement,
): Promise<Array<JSONObject>> {
  const result: Results = await source.runner.executeQuery(statement);
  const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();

  return (response.data || []) as Array<JSONObject>;
}

function ownerNoun(source: SourceDefinition): string {
  return source.owner === "service" ? "service" : "RUM application";
}

// What a store's warning says when its records could not be read this scan, by its source.
const UNREAD_SOURCE_WARNINGS: Readonly<
  Partial<Record<TelemetrySampleSource, ScanWarningKey>>
> = {
  [TelemetrySampleSource.Logs]: "telemetryServiceLogsUnread",
  [TelemetrySampleSource.Traces]: "telemetryServiceSpansUnread",
  [TelemetrySampleSource.Exceptions]: "telemetryServiceExceptionsUnread",
  [TelemetrySampleSource.AiConversations]: "telemetryServiceAiCallsUnread",
  [TelemetrySampleSource.RumLogs]: "telemetryApplicationLogsUnread",
  [TelemetrySampleSource.RumSpans]: "telemetryApplicationSpansUnread",
  [TelemetrySampleSource.RumSessions]: "telemetryApplicationSessionsUnread",
  [TelemetrySampleSource.Metrics]: "telemetryServiceMetricsUnread",
};

// "Could not read this service's logs in this scan; ...", for a source's store.
export function getUnreadSourceWarning(source: SourceDefinition): string {
  const key: ScanWarningKey | undefined = UNREAD_SOURCE_WARNINGS[source.source];

  return key
    ? writeScanWarning(key)
    : `Could not read this ${ownerNoun(source)}'s ${source.label} in this scan; the next scan reads them again.`;
}

function isPastDeadline(options: ContentScanOptions): boolean {
  const deadline: Date | undefined = options.limits.deadline;

  return (
    deadline instanceof Date &&
    OneUptimeDate.getCurrentDate().getTime() >= deadline.getTime()
  );
}

/*
 * The owners a source's listing leaves out. Every read leaves out the
 * owners whose store turned content scanning off: they take no place
 * among the owners read, and nothing of theirs is sampled. Traces leave
 * the restricted services out too. Their AI calls are listed, ids and
 * counts only, so their stores say they were not read.
 */
function getExcludedOwnerIds(
  source: SourceDefinition,
  context: ScanContext,
  restrictedServiceIds: ReadonlySet<string>,
): Array<string> {
  return Array.from(
    new Set([
      ...(context.ownersNotScanned.get(source.kind) || new Set<string>()),
      ...(source.source === TelemetrySampleSource.Traces
        ? Array.from(restrictedServiceIds)
        : []),
    ]),
  );
}

// An owner a source's sample reads.
interface ReadableOwner {
  ownerId: string;
  // Its records in the window, as listed.
  records: number;
  // A wide table's: the times of its newest records, the newest first.
  newestTimes: Array<string>;
}

// Nanoseconds since the epoch, as text: an Int64.
const NANOSECONDS_TEXT: RegExp = /^-?\d{1,19}$/;

/*
 * A listing row's newestTimes (appendNewestTimes): each a time in
 * nanoseconds since the epoch, as text. Anything else in it is left out,
 * and never read by: a number has already lost its last digits.
 */
export function readNewestTimes(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.filter((item: unknown): item is string => {
    return typeof item === "string" && NANOSECONDS_TEXT.test(item);
  });
}

/*
 * How many of each owner's newest record times a source's listing picks:
 * a wide table's, as many as its sample can read of one owner. How many it
 * does read depends on how many owners are read, known only once they are
 * listed (sampleSource), so the listing picks the most.
 */
function getNewestPerOwner(
  source: SourceDefinition,
  context: ScanContext,
): number | undefined {
  return source.readsKeysFirst ? context.perOwnerLimit : undefined;
}

/*
 * A source's owners in the window, the busiest first. Listed with the
 * owners of the sources of the same table read later in the scan, when
 * there are any (ScanContext.listedWith): their turns take their owners,
 * or the listing's failure, from ownersListed.
 */
async function listOwners(
  source: SourceDefinition,
  context: ScanContext,
  restrictedServiceIds: ReadonlySet<string>,
): Promise<Array<JSONObject>> {
  const listed: Array<JSONObject> | Error | undefined =
    context.ownersListed.get(source.source);

  if (listed !== undefined) {
    context.ownersListed.delete(source.source);

    if (listed instanceof Error) {
      throw listed;
    }

    return listed;
  }

  const later: ReadonlyArray<TelemetrySampleSource> =
    context.listedWith.get(source.source) || [];

  if (later.length === 0) {
    return await runRead(
      source,
      buildTelemetryOwnersStatement({
        ...context.window,
        source: source.source,
        excludedOwnerIds: getExcludedOwnerIds(
          source,
          context,
          restrictedServiceIds,
        ),
        limit: context.maxOwners,
        newestPerOwner: getNewestPerOwner(source, context),
      }),
    );
  }

  const together: Array<TelemetrySampleSource> = [source.source, ...later];
  let bySource: Map<TelemetrySampleSource, Array<JSONObject>>;

  try {
    bySource = splitOwnersBySource(
      await runRead(
        source,
        buildTelemetryOwnersOfTableStatement({
          ...context.window,
          sources: together.map(
            (
              name: TelemetrySampleSource,
            ): {
              source: TelemetrySampleSource;
              excludedOwnerIds: Array<string>;
            } => {
              return {
                source: name,
                excludedOwnerIds: getExcludedOwnerIds(
                  SOURCES[name],
                  context,
                  restrictedServiceIds,
                ),
              };
            },
          ),
          limit: context.maxOwners,
          // A table's sources are all wide (the log and span tables).
          newestPerOwner: getNewestPerOwner(source, context),
        }),
      ),
      together,
    );
  } catch (error) {
    const failure: Error =
      error instanceof Error ? error : new Error(String(error));

    for (const name of later) {
      context.ownersListed.set(name, failure);
    }

    throw error;
  }

  for (const name of later) {
    context.ownersListed.set(name, bySource.get(name) || []);
  }

  return bySource.get(source.source) || [];
}

async function sampleSource(
  source: SourceDefinition,
  context: ScanContext,
  restrictedServiceIds: ReadonlySet<string>,
): Promise<void> {
  const projectId: string = context.window.projectId.toString();
  // Owners whose store of this kind turned content scanning off.
  const notScanned: ReadonlySet<string> =
    context.ownersNotScanned.get(source.kind) || new Set();
  let ownerRows: Array<JSONObject>;

  try {
    ownerRows = await listOwners(source, context, restrictedServiceIds);
  } catch (error) {
    logger.warn(
      `DataSecurity: could not list which owners of project ${projectId} have ${source.label} to sample:`,
    );
    logger.warn(error);
    return;
  }

  const readable: Array<ReadableOwner> = [];

  for (const row of ownerRows) {
    const ownerId: string = readText(row["ownerId"]);

    // Never one whose store's scanning is off, even should the read list it.
    if (!ownerId || notScanned.has(ownerId.toLowerCase())) {
      continue;
    }

    const sample: StoreSample = sampleOf(context, source, ownerId);

    if (
      SPANS_OF_SERVICES.has(source.source) &&
      restrictedServiceIds.has(ownerId.toLowerCase())
    ) {
      sample.warn(RESTRICTED_CONVERSATIONS_WARNING);
      sample.isComplete = false;
      continue;
    }

    readable.push({
      ownerId,
      records: readCount(row["records"]),
      newestTimes: readNewestTimes(row["newestTimes"]),
    });
  }

  if (readable.length === 0) {
    return;
  }

  const maxRecords: number =
    source.source === TelemetrySampleSource.AiConversations
      ? TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ
      : TELEMETRY_SCAN_MAX_RECORDS_PER_READ;
  const perOwner: number = Math.max(
    1,
    Math.min(context.perOwnerLimit, Math.floor(maxRecords / readable.length)),
  );
  // Read to the end once every owner has given what it has, up to perOwner.
  const total: number = readable.reduce(
    (sum: number, owner: ReadableOwner): number => {
      return sum + Math.min(perOwner, Math.max(1, owner.records));
    },
    0,
  );

  const caps: TelemetrySampleCaps = capsOf(source, context.options);
  let rows: Array<JSONObject>;

  try {
    rows = await runRead(
      source,
      buildTelemetrySampleStatement({
        ...context.window,
        source: source.source,
        ownerIds: readable.map((owner: ReadableOwner): string => {
          return owner.ownerId;
        }),
        perOwner,
        total,
        caps,
        // A wide table's records: each owner's newest perOwner, as listed.
        recordTimes: readable.flatMap((owner: ReadableOwner): Array<string> => {
          return owner.newestTimes.slice(0, perOwner);
        }),
      }),
    );
  } catch (error) {
    logger.warn(
      `DataSecurity: could not sample the ${source.label} of project ${projectId}:`,
    );
    logger.warn(error);

    for (const owner of readable) {
      const sample: StoreSample = sampleOf(context, source, owner.ownerId);
      sample.warn(getUnreadSourceWarning(source));
      sample.isComplete = false;
    }

    return;
  }

  const asked: Set<string> = new Set(
    readable.map((owner: ReadableOwner): string => {
      return owner.ownerId.toLowerCase();
    }),
  );
  const readCounts: Map<string, number> = new Map();

  for (const row of rows) {
    const ownerId: string = readText(row["ownerId"]).toLowerCase();
    const sample: StoreSample | undefined = context.stores.get(
      storeKey(source.kind, ownerId),
    );

    // Only the owners the read was for: never one left out of it.
    if (!sample || !asked.has(ownerId)) {
      continue;
    }

    if (addRecord({ sample, source, row, context, caps })) {
      readCounts.set(ownerId, (readCounts.get(ownerId) || 0) + 1);
    }
  }

  for (const owner of readable) {
    sampleOf(context, source, owner.ownerId).reads.push({
      label: source.label,
      recordsInWindow: owner.records,
      recordsRead: readCounts.get(owner.ownerId.toLowerCase()) || 0,
    });
  }
}

// The metrics a statement of the metrics read lists, as the scan reads them.
export function readMetricsToRead(
  rows: ReadonlyArray<JSONObject>,
  ownerIds: ReadonlySet<string>,
): Array<MetricToRead> {
  const metrics: Array<MetricToRead> = [];
  const seen: Set<string> = new Set();

  for (const row of rows) {
    const ownerId: string = readText(row["ownerId"]);
    const metricName: string = readText(row["metricName"]);
    const newestMinute: number = Number(readText(row["newestMinute"]));
    const key: string = `${ownerId.toLowerCase()}|${metricName}`;

    if (
      !ownerId ||
      !metricName ||
      metricName.length > TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH ||
      !ownerIds.has(ownerId.toLowerCase()) ||
      !Number.isFinite(newestMinute) ||
      newestMinute <= 0 ||
      seen.has(key)
    ) {
      continue;
    }

    seen.add(key);

    const metric: MetricToRead = {
      ownerId,
      metricName,
      points: readCount(row["points"]),
      newestMinute: new Date(newestMinute * 1000),
      newestMinutePoints: readCount(row["newestMinutePoints"]),
    };
    // Known from the rollup alone; never after the minute it last wrote in.
    const firstMinute: number = Number(readText(row["firstMinute"]));

    if (
      Number.isFinite(firstMinute) &&
      firstMinute > 0 &&
      firstMinute <= newestMinute
    ) {
      metric.firstMinute = new Date(firstMinute * 1000);
    }

    metrics.push(metric);
  }

  return metrics;
}

// Which metrics of a scan are read by a branch of their own, stopped early.
export function isLargeMetric(metric: MetricToRead): boolean {
  return metric.newestMinutePoints > TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS;
}

// The scan's turn: the hour it reads, so the metrics read in turn move on each hour.
export function getMetricTurn(until: Date): number {
  return Math.floor(until.getTime() / (60 * 60 * 1000));
}

/*
 * A project's metrics: which services wrote metrics in the window (the
 * owners' read every source makes), which metrics each wrote and their
 * newest minute (the rollup's), which of them this scan reads
 * (planMetricsToRead), then the points of each one's newest minute, a few
 * of each: the ordinary metrics in one read of their ranges of the table,
 * a metric of many series by a branch of its own that stops early.
 */
async function sampleMetrics(
  source: SourceDefinition,
  context: ScanContext,
): Promise<void> {
  const projectId: string = context.window.projectId.toString();
  const notScanned: ReadonlySet<string> =
    context.ownersNotScanned.get(source.kind) || new Set();
  let ownerRows: Array<JSONObject>;

  try {
    ownerRows = await runRead(
      source,
      buildTelemetryOwnersStatement({
        ...context.window,
        source: source.source,
        excludedOwnerIds: Array.from(notScanned),
        limit: context.maxOwners,
      }),
    );
  } catch (error) {
    logger.warn(
      `DataSecurity: could not list which services of project ${projectId} have metrics to sample:`,
    );
    logger.warn(error);
    return;
  }

  const owners: Map<string, { ownerId: string; records: number }> = new Map();

  for (const row of ownerRows) {
    const ownerId: string = readText(row["ownerId"]);

    if (!ownerId || notScanned.has(ownerId.toLowerCase())) {
      continue;
    }

    /*
     * Its rotation stays where the last scan left it unless this one reads
     * its next metrics: a store's state is written whole after each scan.
     */
    sampleOf(context, source, ownerId).metricCursor = context.metricCursors.get(
      ownerId.toLowerCase(),
    );
    owners.set(ownerId.toLowerCase(), {
      ownerId,
      records: readCount(row["records"]),
    });
  }

  if (owners.size === 0) {
    return;
  }

  const ownerIds: Array<string> = Array.from(owners.values()).map(
    (owner: { ownerId: string; records: number }): string => {
      return owner.ownerId;
    },
  );
  /*
   * A service whose metrics were not all read: it says so, and its rotation
   * stays where it was, so the metrics whose turn it was come again.
   */
  const warnOwners: (warning: string, ids: Iterable<string>) => void = (
    warning: string,
    ids: Iterable<string>,
  ): void => {
    for (const ownerId of ids) {
      const sample: StoreSample = sampleOf(context, source, ownerId);
      sample.warn(warning);
      sample.isComplete = false;
      sample.metricCursor = context.metricCursors.get(ownerId.toLowerCase());
    }
  };
  const listMetrics: (fromRollup: boolean) => Promise<Array<JSONObject>> = (
    fromRollup: boolean,
  ): Promise<Array<JSONObject>> => {
    return runRead(
      source,
      buildTelemetryMetricsStatement({
        ...context.window,
        ownerIds,
        perOwner: TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER,
        total: TELEMETRY_SCAN_MAX_METRICS_LISTED,
        fromRollup,
      }),
    );
  };
  let metricRows: Array<JSONObject>;

  try {
    metricRows = await listMetrics(true);
  } catch (error) {
    // The rollup missing or busy: the points' light columns say the same.
    logger.warn(
      `DataSecurity: could not list the metrics of project ${projectId} from their per-minute rollup; reading them from the data points:`,
    );
    logger.warn(error);

    try {
      metricRows = await listMetrics(false);
    } catch (retryError) {
      logger.warn(
        `DataSecurity: could not list the metrics of project ${projectId}:`,
      );
      logger.warn(retryError);
      warnOwners(writeScanWarning("telemetryServiceMetricsUnread"), ownerIds);
      return;
    }
  }

  /*
   * The metrics this scan reads: each service's busiest, the ones it
   * started writing lately, and others in turn from where the last scan
   * stopped - which each service's store keeps for the next one - with the
   * reads services of few metrics leave unused given to the others.
   */
  const plan: MetricScanPlan = planMetricsToRead({
    metrics: readMetricsToRead(metricRows, new Set(owners.keys())),
    perOwner: TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER,
    total: TELEMETRY_SCAN_MAX_METRICS_PER_READ,
    turn: getMetricTurn(context.window.until),
    newSince: getNewMetricSince(context.window.until),
    cursors: context.metricCursors,
  });
  const metrics: Array<MetricToRead> = plan.metrics;

  for (const [ownerKey, owner] of owners) {
    const sample: StoreSample = sampleOf(context, source, owner.ownerId);
    const cursor: number | undefined = plan.cursors.get(ownerKey);

    if (cursor !== undefined) {
      sample.metricCursor = cursor;
    }

    sample.newMetricsRead = plan.newMetricsRead.get(ownerKey) || 0;
    sample.extraMetricReads = plan.extraReads.get(ownerKey) || 0;
  }
  const caps: TelemetrySampleCaps = capsOf(source, context.options);
  const perMetric: number = Math.max(
    1,
    Math.min(TELEMETRY_SCAN_MAX_SERIES_PER_METRIC, context.perOwnerLimit),
  );
  const readCounts: Map<string, number> = new Map();
  const metricCounts: Map<string, number> = new Map();
  /*
   * The ordinary metrics in reads of a hundred, each reading its ranges of
   * the table once; the ones of many series in reads of a branch each.
   */
  const reads: Array<{ metrics: Array<MetricToRead>; isLarge: boolean }> = [];
  const ordinary: Array<MetricToRead> = metrics.filter(
    (metric: MetricToRead): boolean => {
      return !isLargeMetric(metric);
    },
  );
  const large: Array<MetricToRead> = metrics.filter(isLargeMetric);

  for (
    let start: number = 0;
    start < ordinary.length;
    start += TELEMETRY_SCAN_METRICS_PER_STATEMENT
  ) {
    reads.push({
      metrics: ordinary.slice(
        start,
        start + TELEMETRY_SCAN_METRICS_PER_STATEMENT,
      ),
      isLarge: false,
    });
  }

  for (
    let start: number = 0;
    start < large.length;
    start += TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT
  ) {
    reads.push({
      metrics: large.slice(
        start,
        start + TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT,
      ),
      isLarge: true,
    });
  }

  for (let index: number = 0; index < reads.length; index++) {
    const read: { metrics: Array<MetricToRead>; isLarge: boolean } =
      reads[index]!;
    const chunk: Array<MetricToRead> = read.metrics;
    const chunkOwners: Set<string> = new Set(
      chunk.map((metric: MetricToRead): string => {
        return metric.ownerId;
      }),
    );

    if (isPastDeadline(context.options) || context.bytesLeft <= 0) {
      warnOwners(
        writeScanWarning("telemetryMetricsOutOfBudget"),
        new Set(
          reads
            .slice(index)
            .flatMap(
              (left: {
                metrics: Array<MetricToRead>;
                isLarge: boolean;
              }): Array<string> => {
                return left.metrics.map((metric: MetricToRead): string => {
                  return metric.ownerId;
                });
              },
            ),
        ),
      );
      break;
    }

    let rows: Array<JSONObject>;

    try {
      const statementData: TelemetryReadWindow & {
        metrics: Array<MetricToRead>;
        perMetric: number;
        caps: TelemetrySampleCaps;
        customDetectors?: ReadonlyArray<ScanDetector> | undefined;
      } = {
        ...context.window,
        metrics: chunk,
        perMetric,
        caps,
        customDetectors: context.options.customDetectors,
      };

      rows = await runRead(
        source,
        read.isLarge
          ? buildTelemetryLargeMetricSampleStatement(statementData)
          : buildTelemetryMetricSampleStatement(statementData),
      );
    } catch (error) {
      logger.warn(
        `DataSecurity: could not sample the metrics of project ${projectId}:`,
      );
      logger.warn(error);
      warnOwners(writeScanWarning("telemetrySomeMetricsUnread"), chunkOwners);
      continue;
    }

    for (const metric of chunk) {
      const ownerKey: string = metric.ownerId.toLowerCase();
      metricCounts.set(ownerKey, (metricCounts.get(ownerKey) || 0) + 1);
    }

    for (const row of rows) {
      const ownerId: string = readText(row["ownerId"]).toLowerCase();
      const sample: StoreSample | undefined = context.stores.get(
        storeKey(source.kind, ownerId),
      );

      // Only the services the read was for.
      if (!sample || !owners.has(ownerId)) {
        continue;
      }

      if (addRecord({ sample, source, row, context, caps })) {
        readCounts.set(ownerId, (readCounts.get(ownerId) || 0) + 1);
      }
    }
  }

  for (const [ownerKey, owner] of owners) {
    sampleOf(context, source, owner.ownerId).reads.push({
      label: source.label,
      recordsInWindow: owner.records,
      recordsRead: readCounts.get(ownerKey) || 0,
      metricsRead: metricCounts.get(ownerKey) || 0,
    });
  }
}

export function classifierOptionsOf(
  options: ContentScanOptions,
): FieldClassifierOptions {
  return {
    // Every built-in detector, and the project's own types beside them.
    detectors:
      (options.customDetectors || []).length > 0
        ? [...BUILT_IN_DETECTORS, ...options.customDetectors]
        : undefined,
    extraHints: options.extraHints,
    disabledDataTypeIds: options.disabledDataTypeIds,
    allowedValues: options.allowedValues,
    // Which values held each type: their records are kept with the finding.
    maxMatchedValueIndexes: MAX_FINDING_SAMPLE_RECORDS,
  };
}

interface OwnerNames {
  names: Map<string, string>;
  // Whether the lookups ran: a name missing after one is a deleted owner.
  servicesRead: boolean;
  applicationsRead: boolean;
}

async function readOwnerNames(
  projectId: ObjectID,
  samples: Array<StoreSample>,
): Promise<OwnerNames> {
  const owners: OwnerNames = {
    names: new Map(),
    servicesRead: false,
    applicationsRead: false,
  };
  const names: Map<string, string> = owners.names;
  const serviceIds: Set<string> = new Set();
  const applicationIds: Set<string> = new Set();

  for (const sample of samples) {
    if (ObjectID.isValidUUID(sample.ownerId)) {
      (sample.isRumApplication ? applicationIds : serviceIds).add(
        sample.ownerId.toLowerCase(),
      );
    }
  }

  const toObjectIds: (ids: Set<string>) => Array<ObjectID> = (
    ids: Set<string>,
  ): Array<ObjectID> => {
    return Array.from(ids).map((id: string): ObjectID => {
      return new ObjectID(id);
    });
  };

  if (serviceIds.size > 0) {
    try {
      const services: Array<Service> = await ServiceService.findBy({
        query: { projectId, _id: new Includes(toObjectIds(serviceIds)) },
        select: { _id: true, name: true },
        skip: 0,
        limit: serviceIds.size,
        props: { isRoot: true },
      });

      for (const service of services) {
        if (service.id && service.name) {
          names.set(service.id.toString().toLowerCase(), service.name);
        }
      }

      owners.servicesRead = true;
    } catch (error) {
      logger.warn(
        `DataSecurity: could not read the names of project ${projectId.toString()}'s services:`,
      );
      logger.warn(error);
    }
  }

  if (applicationIds.size > 0) {
    try {
      const applications: Array<RumApplication> =
        await RumApplicationService.findBy({
          query: { projectId, _id: new Includes(toObjectIds(applicationIds)) },
          select: { _id: true, name: true },
          skip: 0,
          limit: applicationIds.size,
          props: { isRoot: true },
        });

      for (const application of applications) {
        if (application.id && application.name) {
          names.set(application.id.toString().toLowerCase(), application.name);
        }
      }

      owners.applicationsRead = true;
    } catch (error) {
      logger.warn(
        `DataSecurity: could not read the names of project ${projectId.toString()}'s RUM applications:`,
      );
      logger.warn(error);
    }
  }

  return owners;
}

function describeOwner(sample: StoreSample, name: string | undefined): string {
  const noun: string = sample.isRumApplication ? "RUM application" : "service";

  return name
    ? `${noun} "${name}" (${sample.ownerId})`
    : `${noun} ${sample.ownerId}`;
}

/*
 * Where a sample's place is a log body, an exception message or stack trace,
 * or a prompt: free text whatever its length, which the names-and-addresses
 * model reads (FieldClassifier readWithModel).
 */
function isBodyLocation(sample: StoreSample, path: string): boolean {
  return sample.locationKinds.get(path) === DataStoreLocationKind.Body;
}

// The key of a sample's store in the scan's model budget.
export function modelStoreKey(sample: {
  kind: DataStoreKind;
  ownerId: string;
}): string {
  return storeKey(sample.kind, sample.ownerId);
}

// FNV-1a: a store's place in an hour's order for the model.
function rankOf(text: string): number {
  let hash: number = 0x811c9dc5;

  for (let index: number = 0; index < text.length; index++) {
    hash ^= text.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }

  return hash;
}

const HOUR_IN_MS: number = 60 * 60 * 1000;

/*
 * The order the model reads a scan's stores in. Its minute covers a few
 * dozen stores of a busy project, and the stores come in the order they
 * were sampled - the same every hour - so the same services would be read
 * every hour and the rest never. Each hour orders them anew, the same way
 * for the same hour, so every store's turn comes as often as any other's.
 */
export function orderStoresForModel<
  T extends { kind: DataStoreKind; ownerId: string },
>(samples: ReadonlyArray<T>, scanEnd: Date): Array<T> {
  const hour: number = Math.floor(scanEnd.getTime() / HOUR_IN_MS);

  return samples
    .map((sample: T, index: number) => {
      return {
        sample,
        index,
        rank: rankOf(`${hour}:${modelStoreKey(sample)}`),
      };
    })
    .sort(
      (
        first: { rank: number; index: number },
        second: { rank: number; index: number },
      ): number => {
        return first.rank - second.rank || first.index - second.index;
      },
    )
    .map((entry: { sample: T }): T => {
      return entry.sample;
    });
}

/*
 * What the names-and-addresses model finds in a sample's free text - its
 * bodies, messages and prompts, and attributes long enough to be free text
 * - within the store's share of the scan's model time. Only when the
 * project turned the model on for telemetry (options.model).
 */
async function recognizeSample(
  sample: StoreSample,
  options: ContentScanOptions,
): Promise<ModelRecognitions | undefined> {
  if (!options.model) {
    return undefined;
  }

  const fields: Array<FieldForModel> = sample.collector
    .getFields()
    .map((field: { path: string; values: Array<unknown> }): FieldForModel => {
      return {
        path: field.path,
        values: field.values,
        readWithModel: isBodyLocation(sample, field.path),
      };
    });

  return await recognizeFields(options.model, modelStoreKey(sample), fields);
}

function toResult(data: {
  sample: StoreSample;
  name: string | undefined;
  // The owner's name was looked for, and it was not there.
  isDeletedOwner: boolean;
  window: TelemetryReadWindow;
  classifierOptions: FieldClassifierOptions;
  // What the names-and-addresses model found in the sample's free text.
  recognitions?: ModelRecognitions | undefined;
  modelWarnings?: Array<string> | undefined;
  // The data types being proven on this store, counted in shadow (#10371).
  shadowDetectors: ReadonlyArray<ShadowScanDetector>;
}): ContentScanResult {
  const sample: StoreSample = data.sample;
  const locations: Array<LocationFindings> = [];
  const shadowCounts: ShadowCounts = {};
  // The attributes no detector placed, before the service's share (#10371).
  const unplacedFields: Array<UnplacedField> = [];
  const names: Array<string> = Array.from(sample.locationKinds.keys());

  for (const warning of data.modelWarnings || []) {
    sample.warn(warning);
  }

  for (const field of sample.collector.getFields()) {
    let classifications: Array<FieldClassification>;

    // The drafts run in shadow, each alone: counted, never found.
    countShadowField({
      counts: shadowCounts,
      detectors: data.shadowDetectors,
      location: field.path,
      values: field.values,
      allowedValues: data.classifierOptions.allowedValues,
    });

    try {
      classifications = classifyField(
        field.path,
        field.values,
        data.recognitions
          ? {
              ...data.classifierOptions,
              recognitions: data.recognitions,
              readWithModel: isBodyLocation(sample, field.path),
            }
          : data.classifierOptions,
      );
    } catch (error) {
      logger.warn(
        `DataSecurity: could not classify ${field.path} of ${sample.kind} ${sample.ownerId}:`,
      );
      logger.warn(error);
      sample.warn(
        writeScanWarning("telemetryCouldNotClassify", { location: field.path }),
      );
      sample.isComplete = false;
      continue;
    }

    if (classifications.length > 0) {
      locations.push({
        location: field.path,
        locationKind:
          sample.locationKinds.get(field.path) ||
          DataStoreLocationKind.Attribute,
        classifications: classifications.map(
          (classification: FieldClassification): FieldClassification => {
            // The indexes name this sample's values: they stay in the scan.
            const written: FieldClassification = { ...classification };

            delete written.matchedValueIndexes;

            return written;
          },
        ),
        sampleRecords: getSampleRecordsByDataType({
          classifications,
          records: sample.recordsByLocation.get(field.path),
          valueCount: field.values.length,
        }),
      });
      continue;
    }

    // Not placed, nor known to be safe: described as a column would be, never its values.
    const unplaced: UnplacedField | null = describeUnplacedAttribute({
      location: field.path,
      locationKind:
        sample.locationKinds.get(field.path) || DataStoreLocationKind.Attribute,
      values: field.values,
      neighbours: names,
    });

    if (unplaced) {
      unplacedFields.push(unplaced);
    }
  }

  const owner: string = describeOwner(sample, data.name);
  const readLog: Array<string> = sample.reads.map(
    (read: SourceRead): string => {
      const window: string = `between ${data.window.since.toISOString()} and ${data.window.until.toISOString()}`;

      if (read.metricsRead !== undefined) {
        const newOnes: string =
          sample.newMetricsRead > 0
            ? `${sample.newMetricsRead} it started writing in the last ${TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS} hours, `
            : "";
        // Reads other services left unused (#9947): why it read more than its share.
        const extra: string =
          sample.extraMetricReads > 0
            ? `, ${sample.extraMetricReads} of them with reads other services left unused`
            : "";

        return `${owner}: read ${read.recordsRead} ${read.label}, a point of each series, of the newest minute of ${read.metricsRead} of its metrics - its busiest, ${newOnes}and others in turn${extra} - of the ${read.recordsInWindow} written ${window}.`;
      }

      return `${owner}: read the ${read.recordsRead} newest ${read.label} of the ${read.recordsInWindow} written ${window}.`;
    },
  );

  if (data.isDeletedOwner) {
    sample.warn(
      writeScanWarning(
        sample.isRumApplication
          ? "telemetryApplicationGone"
          : "telemetryServiceGone",
      ),
    );
  }

  if (sample.tooManyLocations) {
    sample.warn(
      writeScanWarning("telemetryTooManyAttributes", {
        max: TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE,
      }),
    );
  }

  if (sample.outOfBudget) {
    sample.warn(writeScanWarning("telemetrySampleOutOfBudget"));
    sample.isComplete = false;
  }

  const result: ContentScanResult = {
    locations,
    readLog: readLog.slice(0, MAX_READ_LOG_ENTRIES),
    objectsRead: sample.reads.length,
    rowsRead: sample.rowsRead,
    bytesRead: sample.bytesRead,
    warnings: [...sample.warnings],
    fingerprints: {},
    plaintextPasswordFields: [],
    isComplete: sample.isComplete,
    unplacedFields,
  };

  if (data.shadowDetectors.length > 0) {
    result.shadowCounts = shadowCounts;
  }

  // A metrics store keeps where its rotation stopped, for the next scan.
  if (sample.metricCursor !== undefined) {
    result.nextState = {
      [METRIC_ROTATION_CURSOR_STATE_KEY]: sample.metricCursor,
    };
  }

  return result;
}

// The owners left out, each id in lower case as the reads compare them.
function lowerCaseOwners(
  owners: TelemetryOwnersNotScanned | undefined,
): TelemetryOwnersNotScanned {
  const lowerCased: Map<DataStoreKind, ReadonlySet<string>> = new Map();

  for (const [kind, ids] of owners ||
    new Map<DataStoreKind, ReadonlySet<string>>()) {
    lowerCased.set(
      kind,
      new Set(
        Array.from(ids).map((id: string): string => {
          return id.toLowerCase();
        }),
      ),
    );
  }

  return lowerCased;
}

/*
 * A sample of every service's logs, traces, exceptions, AI conversations
 * and metrics, and of every RUM application's sessions, since `since`
 * (at most TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS before now): one result per
 * store, classified. A read that fails is logged and named in the warnings
 * of the stores it was for; the scan goes on with the next. An owner whose
 * store of a kind turned content scanning off (`ownersNotScanned`) is left
 * out of that kind's every read, and has no result. Each service's metrics
 * go on in turn from where the last scan stopped (`metricCursors`, its
 * metrics store's state), and each metrics store's result says where this
 * one stopped (nextState).
 */
export async function scanProjectTelemetry(data: {
  projectId: ObjectID;
  sampleSize: number;
  since: Date;
  options: ContentScanOptions;
  // Owners whose store of a kind turned content scanning off: never read.
  ownersNotScanned?: TelemetryOwnersNotScanned | undefined;
  // By service: where its metrics' rotation stopped (readMetricRotationCursor).
  metricCursors?: ReadonlyMap<string, number> | undefined;
  /*
   * The data types being proven on the project's telemetry stores, by store
   * (getShadowStoreKey): each store's scan counts its own (#10371).
   */
  shadowDetectorsByStore?:
    | ReadonlyMap<string, ReadonlyArray<ShadowScanDetector>>
    | undefined;
}): Promise<Array<TelemetryStoreScan>> {
  const until: Date = OneUptimeDate.getCurrentDate();
  const earliest: Date = OneUptimeDate.addRemoveHours(
    until,
    -TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS,
  );
  const sinceTime: number =
    data.since instanceof Date && Number.isFinite(data.since.getTime())
      ? Math.max(data.since.getTime(), earliest.getTime())
      : earliest.getTime();

  if (sinceTime >= until.getTime()) {
    return [];
  }

  const limits: ContentScanOptions["limits"] = data.options.limits;
  const perOwnerLimit: number = Math.min(
    whole(data.sampleSize, 1),
    limits.maxRowsPerTable > 0
      ? whole(limits.maxRowsPerTable, 1)
      : TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER,
    TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER,
  );
  const context: ScanContext = {
    window: { projectId: data.projectId, since: new Date(sinceTime), until },
    options: data.options,
    perOwnerLimit,
    maxOwners: Math.min(
      TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL,
      limits.maxTables > 0
        ? whole(limits.maxTables, 1)
        : TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL,
    ),
    bytesLeft:
      limits.maxBytesTotal > 0 ? limits.maxBytesTotal : DEFAULT_BYTES_PER_SCAN,
    stores: new Map(),
    ownersNotScanned: lowerCaseOwners(data.ownersNotScanned),
    metricNamesAsKeys: new Map(),
    metricCursors: new Map(
      Array.from(data.metricCursors || new Map<string, number>()).map(
        ([serviceId, cursor]: [string, number]): [string, number] => {
          return [serviceId.toLowerCase(), cursor];
        },
      ),
    ),
    listedWith: new Map(),
    ownersListed: new Map(),
  };

  let restrictedServiceIds: ReadonlySet<string> | null;

  try {
    restrictedServiceIds = new Set(
      (
        await LlmConversationPrivacy.getRestrictedServiceIds(data.projectId)
      ).map((id: string): string => {
        return id.toLowerCase();
      }),
    );
  } catch (error) {
    // Who may read which conversations is unknown: no span is read.
    logger.warn(
      `DataSecurity: could not read which AI conversations of project ${data.projectId.toString()} are restricted; its spans are not sampled this time:`,
    );
    logger.warn(error);
    restrictedServiceIds = null;
  }

  /*
   * A project with no RUM application has no RUM telemetry: its logs,
   * spans and sessions were each listed over the window, every hour, to
   * find nothing (#12254).
   */
  const readsRum: boolean = await hasRumApplications(data.projectId);
  const isRead: (sourceName: TelemetrySampleSource) => boolean = (
    sourceName: TelemetrySampleSource,
  ): boolean => {
    if (!readsRum && SOURCES[sourceName].owner !== "service") {
      return false;
    }

    // Who may read which conversations is unknown: no span of theirs is read.
    return !(
      restrictedServiceIds === null && SPANS_OF_SERVICES.has(sourceName)
    );
  };

  context.listedWith = getSourcesListedTogether(isRead);

  for (const sourceName of TELEMETRY_SAMPLE_SOURCES) {
    const source: SourceDefinition = SOURCES[sourceName];

    if (!isRead(sourceName)) {
      continue;
    }

    if (isPastDeadline(data.options) || context.bytesLeft <= 0) {
      logger.warn(
        `DataSecurity: the telemetry scan of project ${data.projectId.toString()} stopped before its ${source.label} of ${ownerNoun(source)}s: out of time or bytes.`,
      );
      break;
    }

    // Metrics hold no conversation: none of a service's is left out.
    if (sourceName === TelemetrySampleSource.Metrics) {
      await sampleMetrics(source, context);
      continue;
    }

    await sampleSource(source, context, restrictedServiceIds || new Set());
  }

  const samples: Array<StoreSample> = Array.from(context.stores.values());
  const owners: OwnerNames = await readOwnerNames(data.projectId, samples);
  const classifierOptions: FieldClassifierOptions = classifierOptionsOf(
    data.options,
  );

  /*
   * The model reads the stores first, in this hour's order, so that the
   * time it has goes to different services each hour; the results keep the
   * order the stores were sampled in.
   */
  const recognized: Map<StoreSample, ModelRecognitions | undefined> = new Map();

  if (data.options.model) {
    for (const sample of orderStoresForModel(samples, context.window.until)) {
      recognized.set(sample, await recognizeSample(sample, data.options));
    }
  }

  const scans: Array<TelemetryStoreScan> = samples.map(
    (sample: StoreSample): TelemetryStoreScan => {
      const name: string | undefined = owners.names.get(
        sample.ownerId.toLowerCase(),
      );
      const scan: TelemetryStoreScan = {
        serviceId: sample.ownerId,
        kind: sample.kind,
        result: toResult({
          sample,
          name,
          isDeletedOwner:
            !name &&
            (sample.isRumApplication
              ? owners.applicationsRead
              : owners.servicesRead),
          window: context.window,
          classifierOptions,
          recognitions: recognized.get(sample),
          modelWarnings: getModelWarnings(
            data.options.model,
            modelStoreKey(sample),
          ),
          shadowDetectors:
            data.shadowDetectorsByStore?.get(
              getShadowStoreKey(sample.kind, sample.ownerId),
            ) || [],
        }),
      };

      if (name) {
        scan.serviceName = name;
      }

      return scan;
    },
  );

  shareUnplacedAttributesByOwner(scans);

  return scans;
}

/*
 * Each service's unplaced attributes, held to its share across its stores
 * (TelemetryUnplacedAttributes): at most MAX_UNPLACED_ATTRIBUTES_PER_SERVICE
 * a scan, given out in turn.
 */
export function shareUnplacedAttributesByOwner(
  scans: ReadonlyArray<TelemetryStoreScan>,
): void {
  const byOwner: Map<string, Array<TelemetryStoreScan>> = new Map();

  for (const scan of scans) {
    const owner: string = scan.serviceId.toLowerCase();

    byOwner.set(owner, [...(byOwner.get(owner) || []), scan]);
  }

  for (const owned of byOwner.values()) {
    const shared: Array<Array<UnplacedField>> = shareUnplacedAttributes(
      owned.map((scan: TelemetryStoreScan): Array<UnplacedField> => {
        return scan.result.unplacedFields || [];
      }),
    );

    owned.forEach((scan: TelemetryStoreScan, index: number): void => {
      scan.result.unplacedFields = shared[index] || [];
    });
  }
}
