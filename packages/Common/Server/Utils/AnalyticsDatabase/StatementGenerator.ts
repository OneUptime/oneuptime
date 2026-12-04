import ClickhouseDatabase from "../../Infrastructure/ClickhouseDatabase";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import {
  EXCEPTION_SPAN_SCOPE_QUERY_KEY,
  ExceptionSpanScope,
  getExceptionSpanScopeFingerprints,
  parseExceptionSpanScope,
} from "../../../Types/Telemetry/ExceptionSpanScope";
import {
  SECURITY_EVENT_SCOPE_QUERY_KEY,
  SecurityEventScope,
  readSecurityEventScope,
} from "../../../Types/SecurityEvent/SecurityEventScope";
import {
  SECURITY_EVENT_ARRIVAL_QUERY_KEY,
  SecurityEventArrivalRange,
  getArrivalEventTimeBounds,
  readSecurityEventArrivalRange,
} from "../../../Types/SecurityEvent/SecurityEventArrival";
import { isDetectionArrivalCandidate } from "../SecurityEvent/DetectionArrivalRead";
import GroupBy from "../../Types/AnalyticsDatabase/GroupBy";
import Query from "../../Types/AnalyticsDatabase/Query";
import Select from "../../Types/AnalyticsDatabase/Select";
import Sort from "../../Types/AnalyticsDatabase/Sort";
import SortValidator from "../../Types/Database/Permissions/SortValidator";
import UpdateBy from "../../Types/AnalyticsDatabase/UpdateBy";
import logger from "../Logger";
import {
  QualifiedColumn,
  SQL,
  Statement,
  anyKeptOutOfPlan,
  escapeIlikePattern,
  isKeptOutOfPlan,
} from "./Statement";
import {
  adaptTableSettingsForStorage,
  getDistributedEngine,
  getStorageEngine,
  getStorageTableName,
  onClusterClause,
} from "./ClusterConfig";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import CommonModel, {
  RecordValue,
} from "../../../Models/AnalyticsModels/AnalyticsBaseModel/CommonModel";
import AnalyticsTableColumn, {
  ColumnCodecConfig,
  ColumnCodecValue,
  SkipIndex,
  SkipIndexExpression,
  SkipIndexType,
} from "../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import EqualTo from "../../../Types/BaseDatabase/EqualTo";
import EqualToOrNull from "../../../Types/BaseDatabase/EqualToOrNull";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesAll from "../../../Types/BaseDatabase/IncludesAll";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import IncludesNoneOrNull, {
  IncludesNoneOrNullType,
} from "../../../Types/BaseDatabase/IncludesNoneOrNull";
import ObjectID from "../../../Types/ObjectID";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import LessThan from "../../../Types/BaseDatabase/LessThan";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import GreaterThanOrNull from "../../../Types/BaseDatabase/GreaterThanOrNull";
import LessThanOrNull from "../../../Types/BaseDatabase/LessThanOrNull";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import NotEqualOrNull from "../../../Types/BaseDatabase/NotEqualOrNull";
import NotContains from "../../../Types/BaseDatabase/NotContains";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import { MAX_WILDCARD_PATTERNS } from "../../../Types/BaseDatabase/WildcardPattern";
import NotWildcard from "../../../Types/BaseDatabase/NotWildcard";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import QueryOperator from "../../../Types/BaseDatabase/QueryOperator";
import OnWatchlist from "../../../Types/BaseDatabase/OnWatchlist";
import NotOnWatchlist from "../../../Types/BaseDatabase/NotOnWatchlist";
import BoundQueryCondition from "../../Types/AnalyticsDatabase/BoundQueryCondition";
import GenericObject from "../../../Types/GenericObject";
import Search from "../../../Types/BaseDatabase/Search";
import MultiSearch from "../../../Types/BaseDatabase/MultiSearch";
import StartsWith from "../../../Types/BaseDatabase/StartsWith";
import EndsWith from "../../../Types/BaseDatabase/EndsWith";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import AggregateBy, {
  AggregateUtil,
} from "../../Types/AnalyticsDatabase/AggregateBy";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import CaptureSpan from "../Telemetry/CaptureSpan";
import { getPercentileLevel } from "../../../Types/BaseDatabase/AggregationType";

/**
 * Value carried under the synthetic query key "entityScope": the
 * entity-membership read with an attribute OR-fallback. Rows stamped with
 * `entityKeys` are matched via the bloom-indexed membership column; rows
 * ingested before the column existed (empty array, no backfill by decision)
 * still match via the resource attribute. See
 * Internal/Docs/OpenTelemetryEntities.md (phase-4 read-switch).
 */
export interface EntityScopeQueryValue {
  entityKeys: Array<string>;
  attributeKey: string;
  attributeValue: string;
}

/**
 * One element of the synthetic query key "resourceEntityScopes": a single
 * resource-facet selection (a Kubernetes cluster, a host, ...) already
 * resolved to every way a row can prove it belongs to that resource.
 *
 * Unlike `entityScope` this carries an `entityIds` branch, because the same
 * resource can be a row's PRIMARY entity (agent-ingested telemetry, where
 * `primaryEntityId` holds the resource id) or merely one of its
 * memberships (OTLP telemetry primary-keyed on its Service, where the
 * resource only appears in `entityKeys`). Matching just one of the two is
 * what made a Kubernetes cluster filter return nothing for
 * collector-ingested logs.
 *
 * The three branches OR inside one scope; scopes AND with each other, so
 * two different facets intersect.
 */
export interface ResourceEntityScopeQueryValue {
  entityIds?: Array<string> | undefined;
  entityKeys?: Array<string> | undefined;
  attributeKey?: string | undefined;
  attributeValues?: Array<string> | undefined;
  /*
   * The resource is left out rather than kept: the group compiles to
   * `AND NOT (... OR ...)`. Only `true` negates - any other value keeps the
   * group positive.
   */
  isExcluded?: boolean | undefined;
}

const SIMPLE_AGGREGATE_FUNCTION_NAME_REGEX: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

/*
 * The longest string a number or time column reads in place of a number or
 * a time: wider than any Int128 or ISO-8601 time. A longer one is refused
 * before it is parsed.
 */
const MAX_NUMBER_OR_TIME_TEXT_LENGTH: number = 64;

// The strings a number column reads as a number.
const SIGNED_WHOLE_NUMBER_TEXT_REGEX: RegExp = /^-?\d+$/;
const UNSIGNED_WHOLE_NUMBER_TEXT_REGEX: RegExp = /^\d+$/;
const DECIMAL_NUMBER_TEXT_REGEX: RegExp = /^-?\d+(\.\d+)?([eE][-+]?\d+)?$/;

/*
 * The longest a create's rows wait in ClickHouse's async-insert buffer
 * before they are written (#11819). A create waits for that write
 * (getCreateInsertSettings), and someone is waiting on each create: an API
 * request, or the change an audit log entry records. Creates are few
 * (audit log entries, incident and alert metrics, the REST API's creates),
 * so they get ClickHouse's own default window, not the second the server
 * profile gives telemetry (Clickhouse/users.d/distributed-insert-tuning.xml,
 * sized for throughput). With the adaptive busy timeout (24.2 on) this is
 * the ceiling; a create on its own waits about the floor, 50 ms.
 * `async_insert_busy_timeout_ms` is the name every release knows (from 24.2
 * an alias of async_insert_busy_timeout_max_ms), as the fan-in writer sends
 * it.
 */
export const CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS: number = 200;

/*
 * The settings a create's INSERT is sent with (#11819).
 *
 * Always an async insert. ClickHouse gathers creates that arrive together
 * into one part. A synchronous INSERT would write a part each, and too many
 * small parts make inserts fail with TOO_MANY_PARTS.
 *
 * By default the insert waits (wait_for_async_insert=1). ClickHouse
 * acknowledges it only once the rows are written, so a create resolves once
 * its rows are stored. A write ClickHouse refuses (TOO_MANY_PARTS,
 * MEMORY_LIMIT_EXCEEDED) fails the create that carried it.
 *
 * Until then, ClickHouse acknowledged a create as soon as its rows were in
 * the buffer. A flush that failed, or a ClickHouse restart before the flush,
 * lost rows whose create had already succeeded. Only a line in
 * system.asynchronous_insert_log recorded it.
 *
 * The caller passes the policy: AnalyticsDatabaseService's
 * shouldWaitForAsyncInsert, set by TELEMETRY_WAIT_FOR_ASYNC_INSERT. When it
 * is false, the create sends the fire-and-forget settings it always sent.
 */
export function getCreateInsertSettings(data: {
  waitsForAsyncInsert: boolean;
}): string {
  if (!data.waitsForAsyncInsert) {
    return "async_insert=1, wait_for_async_insert=0";
  }

  return `async_insert=1, wait_for_async_insert=1, async_insert_busy_timeout_ms=${CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS}`;
}

/*
 * How a create writes a value into its INSERT, for each column type: as a
 * literal of the column's type, or not at all (null), and then the create is
 * refused with a BadDataException (400) naming what the column takes. A
 * value of another type is written only where it means one of the column's
 * own ("42" for a number, "true" for a boolean), so every value reaches the
 * INSERT as its column's type.
 */
type CreateValueWriter = {
  // What the column takes, as the refusal names it.
  expected: string;
  write: (value: RecordValue) => string | null;
};

// A string as a ClickHouse string literal: https://clickhouse.com/docs/en/sql-reference/syntax#string
function toStringLiteral(raw: string | undefined | null): string {
  if (raw === undefined || raw === null) {
    return "''";
  }

  return `'${raw.replace(/'|\\/g, "\\$&")}'`;
}

function isPlainObject(value: unknown): value is JSONObject {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const prototype: unknown = Object.getPrototypeOf(value);

  return prototype === Object.prototype || prototype === null;
}

function isNumberOrTimeText(value: unknown): value is string {
  return (
    typeof value === "string" && value.length <= MAX_NUMBER_OR_TIME_TEXT_LENGTH
  );
}

// Text, an ID, a number or a boolean, as text. A list or an object is none.
function writeText(value: RecordValue): string | null {
  if (Array.isArray(value) || isPlainObject(value)) {
    return null;
  }

  return toStringLiteral(value.toString());
}

function writeBoolean(value: RecordValue): string | null {
  if (value === true || value === 1) {
    return "true";
  }

  if (value === false || value === 0) {
    return "false";
  }

  if (typeof value === "string") {
    const text: string = value.trim().toLowerCase();

    if (text === "true" || text === "1") {
      return "true";
    }

    if (text === "false" || text === "0") {
      return "false";
    }
  }

  return null;
}

function parseWholeNumber(text: string): number {
  return parseInt(text, 10);
}

// A number as it is, and a string of one as the number it parses to.
function getNumberWriter(data: {
  textRegex: RegExp;
  parse: (text: string) => number;
}): (value: RecordValue) => string | null {
  return (value: RecordValue): string | null => {
    if (typeof value === "number") {
      return value.toString();
    }

    if (isNumberOrTimeText(value) && data.textRegex.test(value)) {
      return data.parse(value).toString();
    }

    return null;
  };
}

// A 64-bit or wider number, cast from its digits so that none is lost.
function getCastNumberWriter(data: {
  textRegex: RegExp;
  clickhouseType: string;
}): (value: RecordValue) => string | null {
  return (value: RecordValue): string | null => {
    let digits: string;

    if (typeof value === "number") {
      digits = value.toString();
    } else if (isNumberOrTimeText(value) && data.textRegex.test(value)) {
      digits = value;
    } else {
      return null;
    }

    return `CAST(${toStringLiteral(digits)} AS ${data.clickhouseType})`;
  };
}

// A Date, or a string of a time. An invalid time is none.
function getTimeWriter(
  format: (date: Date) => string,
): (value: RecordValue) => string | null {
  return (value: RecordValue): string | null => {
    let date: Date;

    if (value instanceof Date) {
      date = value;
    } else if (isNumberOrTimeText(value)) {
      date = OneUptimeDate.fromString(value);
    } else {
      return null;
    }

    if (Number.isNaN(date.getTime())) {
      return null;
    }

    return `parseDateTimeBestEffortOrNull(${toStringLiteral(format(date))})`;
  };
}

function writeJson(value: RecordValue): string {
  return toStringLiteral(JSON.stringify(value));
}

/*
 * A list of numbers, or of strings of numbers. A missing number, or one that
 * is not finite (NaN, Infinity), is NULL, so that ClickHouse can serialize
 * the row (as `toNumberOrNull` in OTLP ingest).
 */
function writeNumberList(value: RecordValue): string | null {
  if (!Array.isArray(value)) {
    return null;
  }

  const elements: Array<string> = [];

  for (const element of value as Array<unknown>) {
    let number: number;

    if (element === null || element === undefined) {
      elements.push("NULL");
      continue;
    }

    if (typeof element === "number") {
      number = element;
    } else if (
      isNumberOrTimeText(element) &&
      DECIMAL_NUMBER_TEXT_REGEX.test(element)
    ) {
      number = parseFloat(element);
    } else {
      return null;
    }

    elements.push(Number.isFinite(number) ? number.toString() : "NULL");
  }

  return `[${elements.join(", ")}]`;
}

// A list of strings. A missing one is the empty string.
function writeTextList(value: RecordValue): string | null {
  if (!Array.isArray(value)) {
    return null;
  }

  const elements: Array<string> = [];

  for (const element of value as Array<unknown>) {
    if (element === null || element === undefined) {
      elements.push(toStringLiteral(null));
      continue;
    }

    if (typeof element !== "string") {
      return null;
    }

    elements.push(toStringLiteral(element));
  }

  return `[${elements.join(", ")}]`;
}

// An object of strings. A key with no value is left out.
function writeTextMap(value: RecordValue): string | null {
  if (!isPlainObject(value)) {
    return null;
  }

  const entries: Array<string> = [];

  for (const [key, entryValue] of Object.entries(value)) {
    if (entryValue === null || entryValue === undefined) {
      continue;
    }

    if (typeof entryValue !== "string") {
      return null;
    }

    entries.push(`${toStringLiteral(key)}, ${toStringLiteral(entryValue)}`);
  }

  return `map(${entries.join(", ")})`;
}

const CREATE_VALUE_WRITERS: Record<TableColumnType, CreateValueWriter> = {
  [TableColumnType.ObjectID]: { expected: "an ID", write: writeText },
  [TableColumnType.Text]: { expected: "text", write: writeText },
  [TableColumnType.IP]: { expected: "text", write: writeText },
  [TableColumnType.Port]: { expected: "text or a number", write: writeText },
  [TableColumnType.Boolean]: {
    expected: "true or false",
    write: writeBoolean,
  },
  [TableColumnType.Number]: {
    expected: "a number",
    write: getNumberWriter({
      textRegex: SIGNED_WHOLE_NUMBER_TEXT_REGEX,
      parse: parseWholeNumber,
    }),
  },
  [TableColumnType.BigNumber]: {
    expected: "a number",
    write: getNumberWriter({
      textRegex: SIGNED_WHOLE_NUMBER_TEXT_REGEX,
      parse: parseWholeNumber,
    }),
  },
  [TableColumnType.UInt8]: {
    expected: "a number",
    write: getNumberWriter({
      textRegex: UNSIGNED_WHOLE_NUMBER_TEXT_REGEX,
      parse: parseWholeNumber,
    }),
  },
  [TableColumnType.Decimal]: {
    expected: "a number",
    write: getNumberWriter({
      textRegex: DECIMAL_NUMBER_TEXT_REGEX,
      parse: parseFloat,
    }),
  },
  [TableColumnType.LongNumber]: {
    expected: "a whole number, or a string of its digits",
    write: getCastNumberWriter({
      textRegex: SIGNED_WHOLE_NUMBER_TEXT_REGEX,
      clickhouseType: "Int128",
    }),
  },
  [TableColumnType.UInt64]: {
    expected: "a whole number, or a string of its digits",
    write: getCastNumberWriter({
      textRegex: UNSIGNED_WHOLE_NUMBER_TEXT_REGEX,
      clickhouseType: "UInt64",
    }),
  },
  [TableColumnType.Date]: {
    expected: "a date and time",
    write: getTimeWriter((date: Date): string => {
      return OneUptimeDate.toString(date);
    }),
  },
  [TableColumnType.DateTime64]: {
    expected: "a date and time",
    write: getTimeWriter((date: Date): string => {
      return OneUptimeDate.toClickhouseDateTime64(date);
    }),
  },
  [TableColumnType.JSON]: { expected: "JSON", write: writeJson },
  [TableColumnType.JSONArray]: { expected: "JSON", write: writeJson },
  [TableColumnType.ArrayNumber]: {
    expected: "a list of numbers",
    write: writeNumberList,
  },
  [TableColumnType.ArrayBigNumber]: {
    expected: "a list of numbers",
    write: writeNumberList,
  },
  [TableColumnType.ArrayDecimal]: {
    expected: "a list of numbers",
    write: writeNumberList,
  },
  [TableColumnType.ArrayText]: {
    expected: "a list of text values",
    write: writeTextList,
  },
  [TableColumnType.MapStringString]: {
    expected: "an object whose values are text",
    write: writeTextMap,
  },
  // An aggregate state: only ClickHouse writes one.
  [TableColumnType.AggregateFunction]: {
    expected: "left out, as the database computes it",
    write: (): null => {
      return null;
    },
  },
};

/*
 * A watchlist named in a query is read before the read is compiled, and only
 * by a read of security events (SecurityEventService): anywhere else - or
 * left unread - the name is refused rather than compiled into nothing.
 */
export const WATCHLIST_NOT_READ_MESSAGE: string =
  "A watchlist is matched only in a search of security events.";

/*
 * POSTGRES'S QUERY OPERATORS NEVER REACH A CLICKHOUSE READ (#12542).
 *
 * Postgres's QueryHelper (Server/Types/Database/QueryHelper) and typeorm's
 * In, Raw, Not, ... build TypeORM operators, which mean nothing to
 * ClickHouse. Its compiler had no branch for one, so a read that held one
 * failed far from its cause, or quietly read nothing: as a column's value
 * it was bound as the operator object, and the ClickHouse client failed
 * writing the request ("TypeError: Cannot convert a Symbol value to a
 * string" - a security case's Impact never read its changes); in a map or
 * JSON column, its fields read as keys nobody wrote. The compiler refuses
 * one now, naming its column, before anything is sent. ClickHouse's own
 * are Includes, InBetween and the rest of Types/BaseDatabase, or
 * Server/Types/AnalyticsDatabase/QueryHelper.
 *
 * Postgres's QueryHelper types what it returns as any, so the compiler
 * cannot tell either apart; Tests/Server/Utils/AnalyticsDatabase/
 * PostgresOperatorsStayOutOfClickhouseGuard reads the code for one.
 */
export function getPostgresQueryOperatorMessage(column: string): string {
  return `The filter on ${column} uses a Postgres (TypeORM) query operator, which ClickHouse cannot read. Use ClickHouse's: Includes, InBetween and the others in Types/BaseDatabase, or Server/Types/AnalyticsDatabase/QueryHelper.`;
}

/*
 * The marks TypeORM puts on its operators - FindOperator, and EqualOperator
 * beneath it - which TypeORM reads them by itself (InstanceChecker) rather
 * than instanceof: two copies of typeorm in one process have two classes.
 */
const TYPEORM_OPERATOR_MARKS: ReadonlyArray<symbol> = [
  Symbol.for("FindOperator"),
  Symbol.for("EqualOperator"),
];

// How deep a filter's lists and maps are looked through: a JSON column's filter nests.
const MAX_FILTER_DEPTH_SEARCHED: number = 8;

export function isPostgresQueryOperator(value: unknown): boolean {
  if (value === null || typeof value !== "object") {
    return false;
  }

  const mark: unknown = (value as { "@instanceof"?: unknown })["@instanceof"];

  return typeof mark === "symbol" && TYPEORM_OPERATOR_MARKS.includes(mark);
}

/*
 * Whether a column's filter is a Postgres operator or holds one: in a list
 * of operators, in a map column's keys, in a JSON column's object, or in
 * the values of a ClickHouse operator (an Includes of one would be sent as
 * '[object Object]').
 */
export function holdsPostgresQueryOperator(
  value: unknown,
  depth: number = 0,
): boolean {
  if (isPostgresQueryOperator(value)) {
    return true;
  }

  if (depth >= MAX_FILTER_DEPTH_SEARCHED) {
    return false;
  }

  if (Array.isArray(value)) {
    return value.some((element: unknown): boolean => {
      return holdsPostgresQueryOperator(element, depth + 1);
    });
  }

  if (!isPlainObject(value) && !(value instanceof QueryOperator)) {
    return false;
  }

  return Object.values(value).some((entry: unknown): boolean => {
    return holdsPostgresQueryOperator(entry, depth + 1);
  });
}

export default class StatementGenerator<TBaseModel extends AnalyticsBaseModel> {
  public static readonly EXCEPTION_SCOPE_MAX_OCCURRENCES: number = 10000;
  public static readonly EXCEPTION_SCOPE_TIME_SLACK_IN_MINUTES: number = 5;
  public static readonly EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS: number = 7;

  public model!: TBaseModel;
  public modelType!: { new (): TBaseModel };
  public database!: ClickhouseDatabase;

  private static toValidDate(value: unknown): Date | null {
    if (value instanceof Date) {
      return isNaN(value.getTime()) ? null : value;
    }
    if (typeof value === "string" && value.trim().length > 0) {
      const parsed: Date = OneUptimeDate.fromString(value);
      return isNaN(parsed.getTime()) ? null : parsed;
    }
    return null;
  }

  /*
   * Derives time bounds for the `exceptionScope` subquery on
   * ExceptionInstanceV3 from the outer query's `startTime` (or `time`)
   * predicate with ±5m slack, falling back to a bounded 7-day window when
   * the outer query specifies no time filter so the subquery never scans
   * all retention partitions.
   */
  private static resolveExceptionScopeTimeBounds(
    query: Record<string, unknown>,
  ): { lowerBound: Date; upperBound: Date } {
    const rawTime: unknown =
      query["startTime"] !== undefined ? query["startTime"] : query["time"];
    let lower: Date | null = null;
    let upper: Date | null = null;

    if (rawTime instanceof InBetween) {
      lower = StatementGenerator.toValidDate(rawTime.startValue);
      upper = StatementGenerator.toValidDate(rawTime.endValue);
    } else if (
      rawTime instanceof GreaterThan ||
      rawTime instanceof GreaterThanOrEqual
    ) {
      lower = StatementGenerator.toValidDate(rawTime.value);
    } else if (
      rawTime instanceof LessThan ||
      rawTime instanceof LessThanOrEqual
    ) {
      upper = StatementGenerator.toValidDate(rawTime.value);
    } else if (
      rawTime &&
      typeof rawTime === "object" &&
      (rawTime as Record<string, unknown>)["_type"] === "InBetween"
    ) {
      const record: Record<string, unknown> = rawTime as Record<
        string,
        unknown
      >;
      lower = StatementGenerator.toValidDate(record["startValue"]);
      upper = StatementGenerator.toValidDate(record["endValue"]);
    } else {
      const point: Date | null = StatementGenerator.toValidDate(rawTime);
      if (point) {
        lower = point;
        upper = point;
      }
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const slack: number =
      StatementGenerator.EXCEPTION_SCOPE_TIME_SLACK_IN_MINUTES;

    const upperBound: Date = upper
      ? OneUptimeDate.addRemoveMinutes(upper, slack)
      : OneUptimeDate.addRemoveMinutes(now, slack);

    const lowerBound: Date = lower
      ? OneUptimeDate.addRemoveMinutes(lower, -slack)
      : OneUptimeDate.addRemoveDurationInDays(
          upper || now,
          -StatementGenerator.EXCEPTION_SCOPE_DEFAULT_LOOKBACK_DAYS,
        );

    return { lowerBound, upperBound };
  }

  /*
   * What a condition compiled before the read is handed to read its column
   * by: the column itself, for text or an array of text. A watchlist holds
   * text, so a column of anything else refuses one.
   */
  private toBoundConditionExpression(
    tableColumn: AnalyticsTableColumn,
    column: string | QualifiedColumn,
  ): Statement {
    if (
      tableColumn.type !== TableColumnType.Text &&
      tableColumn.type !== TableColumnType.ArrayText
    ) {
      throw new BadDataException(
        `A watchlist is matched against a field of text, and ${tableColumn.key} is not one.`,
      );
    }

    return SQL`${column}`;
  }

  public constructor(data: {
    modelType: { new (): TBaseModel };
    database: ClickhouseDatabase;
  }) {
    this.modelType = data.modelType;
    this.model = new this.modelType();
    this.database = data.database;
  }

  /*
   * Map(String,String) and JSON columns have per-sub-key handling further
   * down the operator chain; a scalar operator applied to the whole column
   * would compile to SQL ClickHouse rejects with a cryptic type error.
   * Fail with the same loud BadDataException the fallback uses.
   */
  /*
   * `(<subject> ILIKE {p0} OR <subject> ILIKE {p1} ...)` — the disjunction a
   * multi-glob Wildcard compiles to. Always parenthesised, so a caller can
   * wrap it in `NOT` or AND it into a lambda body without the OR escaping
   * its intended scope.
   *
   * When any glob must stay out of ClickHouse's records (isKeptOutOfPlan:
   * the address search's token beside the address it stands for, a scan's
   * word), every glob is kept out of the plan: they travel together. No
   * index reads an ILIKE, so it costs nothing.
   */
  private static buildIlikeDisjunction(input: {
    patterns: Array<string>;
    subject: Statement;
    keepOutOfPlan?: boolean | undefined;
  }): Statement {
    if (input.patterns.length > MAX_WILDCARD_PATTERNS) {
      throw new BadDataException(
        `A wildcard filter cannot carry more than ${MAX_WILDCARD_PATTERNS} patterns`,
      );
    }

    const keepOutOfPlan: boolean =
      Boolean(input.keepOutOfPlan) || anyKeptOutOfPlan(input.patterns);
    const disjunction: Statement = SQL`(`;

    input.patterns.forEach((pattern: string, index: number) => {
      if (index > 0) {
        disjunction.append(SQL` OR `);
      }

      disjunction.append(input.subject).append(
        SQL` ILIKE ${{
          value: pattern,
          type: TableColumnType.Text,
          keepOutOfPlan,
        }}`,
      );
    });

    return disjunction.append(SQL`)`);
  }

  /*
   * `<column> = <value>`, or - for a text that must stay out of
   * ClickHouse's records (isKeptOutOfPlan) - `<column> IN <a set of it>`,
   * built from a subquery: the primary key and the bloom filters prune by
   * it as by the value, which a value decoded only as the query runs would
   * not let them do (issue #11622).
   */
  private static equalsValue(input: {
    column: string | QualifiedColumn;
    value: unknown;
    type: TableColumnType;
  }): Statement {
    if (input.type === TableColumnType.Text && isKeptOutOfPlan(input.value)) {
      return SQL`${input.column} IN ${{
        value: new Includes([input.value as string]),
        type: TableColumnType.Text,
        keepOutOfPlan: true,
      }}`;
    }

    return SQL`${input.column} = ${{
      value: input.value as RecordValue,
      type: input.type,
    }}`;
  }

  /*
   * ` = <value>` after an attribute's subscript, or ` IN <a set of it>` for
   * a value that must stay out of ClickHouse's records: the bloom filter
   * over the attributes' values prunes by either (issue #11622).
   */
  private static mapValueEquals(value: string): Statement {
    if (isKeptOutOfPlan(value)) {
      return SQL` IN ${{
        value: new Includes([value]),
        type: TableColumnType.Text,
        keepOutOfPlan: true,
      }}`;
    }

    return SQL` = ${{
      value: value,
      type: TableColumnType.Text,
    }}`;
  }

  private throwIfMapOrJsonColumn(input: {
    operator: QueryOperator<GenericObject | number | string>;
    tableColumn: AnalyticsTableColumn;
    key: string;
  }): void {
    if (
      input.tableColumn.type === TableColumnType.MapStringString ||
      input.tableColumn.type === TableColumnType.JSON ||
      input.tableColumn.type === TableColumnType.JSONArray
    ) {
      throw new BadDataException(
        `Unsupported query operator ${input.operator.constructor.name} on column: ${input.key}`,
      );
    }
  }

  /*
   * The branches a security event scope ORs (Types/SecurityEvent/
   * SecurityEventScope), each over a column this model has: the events
   * naming any of the record's identities, then the events carrying its
   * attribute. The attribute branch asks the map's key column first, as the
   * Security card's count does, so its bloom index skips the granules no
   * event of the record is in.
   */
  private toSecurityEventScopeBranches(data: {
    scope: SecurityEventScope | null;
    columnRef: (columnName: string) => string | QualifiedColumn;
  }): Array<Statement> {
    const scope: SecurityEventScope | null = data.scope;
    const observablesColumn: AnalyticsTableColumn | null =
      this.model.getTableColumn("observables");

    /*
     * Only a table of security events - the one with observables - reads a
     * security event scope: on any other (the logs, whose attributes are a
     * map too) it matches nothing, so the key is never a way round the
     * table's own filters.
     */
    if (
      !scope ||
      !observablesColumn ||
      observablesColumn.type !== TableColumnType.ArrayText
    ) {
      return [];
    }

    const branches: Array<Statement> = [];

    if (scope.observables.length > 0) {
      branches.push(
        SQL`hasAny(${data.columnRef(observablesColumn.key)}, ${{
          value: scope.observables,
          type: TableColumnType.ArrayText,
        }})`,
      );
    }

    const attributeValues: Array<string> = scope.attributeValues || [];
    const attributesColumn: AnalyticsTableColumn | null =
      this.model.getTableColumn("attributes");

    if (
      scope.attributeKey &&
      attributeValues.length > 0 &&
      attributesColumn &&
      attributesColumn.type === TableColumnType.MapStringString
    ) {
      const branch: Statement = SQL`(`;
      const keysColumn: AnalyticsTableColumn | null =
        attributesColumn.mapKeysColumn
          ? this.model.getTableColumn(attributesColumn.mapKeysColumn)
          : null;

      if (keysColumn && keysColumn.type === TableColumnType.ArrayText) {
        branch.append(
          SQL`has(${data.columnRef(keysColumn.key)}, ${{
            value: scope.attributeKey,
            type: TableColumnType.Text,
          }}) AND `,
        );
      }

      branch.append(
        attributeValues.length === 1
          ? SQL`${data.columnRef(attributesColumn.key)}[${{
              value: scope.attributeKey,
              type: TableColumnType.Text,
            }}] = ${{
              value: attributeValues[0]!,
              type: TableColumnType.Text,
            }}`
          : SQL`${data.columnRef(attributesColumn.key)}[${{
              value: scope.attributeKey,
              type: TableColumnType.Text,
            }}] IN ${{
              value: new Includes(attributeValues),
              type: TableColumnType.Text,
            }}`,
      );
      branch.append(SQL`)`);
      branches.push(branch);
    }

    return branches;
  }

  private appendMapKeyPresenceFilter(input: {
    whereStatement: Statement;
    mapColumn: AnalyticsTableColumn;
    mapKey: string;
    skip?: boolean;
    tableAlias?: string | undefined;
  }): void {
    const mapKeysColumnName: string | undefined = input.mapColumn.mapKeysColumn;

    if (input.skip || !mapKeysColumnName) {
      return;
    }

    const mapKeysColumn: AnalyticsTableColumn | null =
      this.model.getTableColumn(mapKeysColumnName);

    if (!mapKeysColumn || mapKeysColumn.type !== TableColumnType.ArrayText) {
      return;
    }

    const keysColumnRef: string | QualifiedColumn = input.tableAlias
      ? new QualifiedColumn(input.tableAlias, mapKeysColumn.key)
      : mapKeysColumn.key;

    /*
     * Keep empty key-array rows eligible so data written before the
     * denormalized column existed, or by a lagging ingest path, is still
     * checked by the canonical map['key'] predicate that follows.
     */
    input.whereStatement.append(
      SQL`AND (empty(${keysColumnRef}) OR hasAny(${keysColumnRef}, ${{
        value: [input.mapKey],
        type: TableColumnType.ArrayText,
      }})) `,
    );
  }

  public toUpdateStatement(updateBy: UpdateBy<TBaseModel>): Statement {
    const setStatement: Statement = this.toSetStatement(updateBy.data);
    const whereStatement: Statement = this.toWhereStatement(updateBy.query);

    /*
     * `ALTER TABLE … UPDATE` is a mutation and cannot target a Distributed
     * table, so in cluster mode it runs against the local storage table and is
     * dispatched to every shard via ON CLUSTER (replicated within each shard by
     * Keeper). onClusterClause() is appended as RAW SQL — it is not an
     * identifier and must not become a {pN:Identifier} parameter — and is empty
     * in single-node mode, leaving the original statement unchanged.
     */
    /* eslint-disable prettier/prettier */
    const statement: Statement = SQL`
            ALTER TABLE ${this.database.getDatasourceOptions().database!}.${getStorageTableName(
              this.model.tableName,
            )}`
      .append(onClusterClause())
      .append(
        SQL`
            UPDATE `,
      )
      .append(setStatement)
      .append(
        SQL`
            WHERE TRUE `,
      )
      .append(whereStatement);
    /* eslint-enable prettier/prettier */

    logger.debug(`${this.model.tableName} Update Statement`);
    logger.debug(statement);

    return statement;
  }

  public getColumnNames(
    tableColumns: Array<AnalyticsTableColumn>,
  ): Array<string> {
    const columnNames: Array<string> = [];
    for (const column of tableColumns) {
      columnNames.push(column.key);
    }

    return columnNames;
  }

  // A row's values, each already a literal of its column's type (getRecord).
  public getRecordValuesStatement(record: Array<string>): string {
    return record.join(", ");
  }

  public getValuesStatement(records: Array<Array<string>>): string {
    return records
      .map((record: Array<string>): string => {
        return `(${this.getRecordValuesStatement(record)})`;
      })
      .join(", ");
  }

  public toCreateStatement(data: {
    item: Array<TBaseModel>;
    /*
     * Whether ClickHouse acknowledges the INSERT only once its rows are
     * stored (getCreateInsertSettings). The service passes its policy. If
     * this is left out, the INSERT waits.
     */
    waitsForAsyncInsert?: boolean | undefined;
  }): string {
    if (!data.item) {
      throw new BadDataException("Item cannot be null");
    }

    const columnNames: Array<string> = this.getColumnNames(
      this.model.getTableColumns(),
    );

    const records: Array<Array<string>> = [];

    for (const item of data.item) {
      const record: Array<string> = this.getRecord(item);
      records.push(record);
    }

    const settings: string = getCreateInsertSettings({
      waitsForAsyncInsert: data.waitsForAsyncInsert !== false,
    });

    const statement: string = `INSERT INTO ${
      this.database.getDatasourceOptions().database
    }.${this.model.tableName}
        (
            ${columnNames.join(", ")}
        ) SETTINGS ${settings}
        VALUES
        ${this.getValuesStatement(records)}
        `;

    logger.debug(`${this.model.tableName} Create Statement`);
    logger.debug(statement);

    return statement;
  }

  private getRecord(item: CommonModel): Array<string> {
    const record: Array<string> = [];

    for (const column of item.getTableColumns()) {
      record.push(this.toValueLiteral(item.getColumnValue(column.key), column));
    }

    return record;
  }

  /*
   * A value as the INSERT writes it: NULL when there is none, otherwise a
   * literal of its column's type (CREATE_VALUE_WRITERS). A value that is not
   * one is refused, so the create is refused before anything is written.
   */
  private toValueLiteral(
    value: RecordValue | undefined,
    column: AnalyticsTableColumn,
  ): string {
    if (!value && value !== 0 && value !== false) {
      return "NULL";
    }

    const writer: CreateValueWriter = CREATE_VALUE_WRITERS[column.type];
    const literal: string | null = writer.write(value);

    if (literal === null) {
      throw new BadDataException(
        `Invalid value for ${column.key}. It must be ${writer.expected}.`,
      );
    }

    return literal;
  }

  public toSetStatement(data: TBaseModel): Statement {
    const setStatement: Statement = new Statement();

    let first: boolean = true;
    for (const column of data.getTableColumns()) {
      const value: RecordValue | undefined = data.getColumnValue(column.key);
      if (value !== undefined) {
        if (first) {
          first = false;
        } else {
          setStatement.append(SQL`, `);
        }

        /*
         * special case - ClickHouse does not support using query
         * parameters for column names in the SET statement so we
         * have to trust the column names here.
         */
        const keyStatement: string = column.key;

        setStatement.append(keyStatement).append(
          SQL` = ${{
            value,
            type: column.type,
          }}`,
        );
      }
    }

    return setStatement;
  }

  /**
   * Conditions to append to "WHERE TRUE".
   *
   * Compiles a Query into an `AND col <op> ...` chain. When
   * `options.tableAlias` is set, every column reference is emitted
   * table-qualified (`alias.col`). Builders whose SELECT aliases an
   * expression to a real column name (aggregate statements — see
   * AggregateUtil.buildBucketTimestampSelect) MUST pass the alias of the
   * table the WHERE executes against: ClickHouse substitutes SELECT
   * aliases into same-level unqualified WHERE references, which turns a
   * `Total` aggregation's `min(col) as col` into an ILLEGAL_AGGREGATION
   * error and silently snaps bucketed time filters to bucket boundaries.
   * Statements that embed this WHERE against a different table (MV
   * paths, cascade deletes) must stay unqualified.
   */
  public toWhereStatement(
    query: Query<TBaseModel>,
    options?: { tableAlias?: string | undefined },
  ): Statement {
    const whereStatement: Statement = new Statement();

    type ColumnRefFunction = (columnName: string) => string | QualifiedColumn;
    const columnRef: ColumnRefFunction = (
      columnName: string,
    ): string | QualifiedColumn => {
      return options?.tableAlias
        ? new QualifiedColumn(options.tableAlias, columnName)
        : columnName;
    };

    let first: boolean = true;
    for (const key in query) {
      const value: any = query[key];

      // A Postgres (TypeORM) operator, refused before anything is compiled (#12542, above the class).
      if (holdsPostgresQueryOperator(value)) {
        throw new BadDataException(getPostgresQueryOperatorMessage(key));
      }

      /*
       * MultiSearch is a synthetic operator that fans out into an ILIKE OR
       * across multiple columns — it does not correspond to `key` itself, so
       * we resolve column metadata per field below.
       */
      if (value instanceof MultiSearch) {
        const ms: MultiSearch = value;
        if (!ms.value || ms.fields.length === 0) {
          continue;
        }

        const resolvedColumns: Array<AnalyticsTableColumn> = [];
        for (const field of ms.fields) {
          const col: AnalyticsTableColumn | null =
            this.model.getTableColumn(field);
          if (col) {
            resolvedColumns.push(col);
          }
        }

        if (resolvedColumns.length === 0) {
          continue;
        }

        if (first) {
          first = false;
          whereStatement.append(SQL`AND (`);
        } else {
          whereStatement.append(SQL` AND (`);
        }

        let isFirstCol: boolean = true;
        for (const col of resolvedColumns) {
          if (isFirstCol) {
            isFirstCol = false;
          } else {
            whereStatement.append(SQL` OR `);
          }
          whereStatement.append(
            SQL`${columnRef(col.key)} ILIKE ${{
              value: new Search<string>(ms.value),
              type: col.type,
              keepOutOfPlan: isKeptOutOfPlan(ms.value),
            }}`,
          );
        }

        whereStatement.append(SQL`)`);
        continue;
      }

      /*
       * "securityEventScope" is a synthetic query key (not a column): the
       * security events about one record, as its own Security Events page
       * reads them (Types/SecurityEvent/SecurityEventScope):
       *   (hasAny(observables, [...]) OR
       *    (has(attributeKeys, 'k') AND attributes['k'] IN (...)))
       * - the events naming one of its identities, or read from its own
       * logs. Either branch alone when the scope has only one. A scope
       * left with no branch - malformed, empty, or on a model without the
       * columns - is AND 0: a record's page narrows, and must never widen
       * to every event. Every value is parameter-bound.
       */
      if (key === SECURITY_EVENT_SCOPE_QUERY_KEY) {
        if (first) {
          first = false;
        } else {
          whereStatement.append(SQL` `);
        }

        const branches: Array<Statement> = this.toSecurityEventScopeBranches({
          scope: readSecurityEventScope(value),
          columnRef,
        });

        if (branches.length === 0) {
          whereStatement.append(SQL`AND 0`);
          continue;
        }

        whereStatement.append(SQL`AND (`);

        branches.forEach((branch: Statement, index: number) => {
          if (index > 0) {
            whereStatement.append(SQL` OR `);
          }

          whereStatement.append(branch);
        });

        whereStatement.append(SQL`)`);
        continue;
      }

      /*
       * "securityEventArrival" is a synthetic query key (not a column): the
       * security events that ARRIVED in a range, within a day of when they
       * happened, as a scheduled hunt counts them and its notification's
       * link lists them (Types/SecurityEvent/SecurityEventArrival, #10488):
       *   (createdAt > after AND createdAt <= until
       *     AND time >= createdAt - toIntervalSecond(86400))
       * - the condition a scheduled detection rule judges what arrived with
       * (DetectionArrivalRead), the one both read by. A range it cannot
       * read, or a model without the two columns, is AND 0: it narrows a
       * read, and must never widen one to every event. Every value is
       * parameter-bound.
       */
      if (key === SECURITY_EVENT_ARRIVAL_QUERY_KEY) {
        if (first) {
          first = false;
        } else {
          whereStatement.append(SQL` `);
        }

        const range: SecurityEventArrivalRange | null =
          readSecurityEventArrivalRange(value);

        if (
          !range ||
          !this.model.getTableColumn("createdAt") ||
          !this.model.getTableColumn("time")
        ) {
          whereStatement.append(SQL`AND 0`);
          continue;
        }

        const happened: { happenedAfter: Date; happenedBefore: Date } =
          getArrivalEventTimeBounds(range);

        whereStatement.append(SQL`AND `);
        whereStatement.append(
          isDetectionArrivalCandidate(
            {
              kind: "run",
              arrivedAfter: range.arrivedAfter,
              arrivedUntil: range.arrivedUntil,
              candidateStartTime: happened.happenedAfter,
              candidateEndTime: happened.happenedBefore,
            },
            columnRef,
          ),
        );
        continue;
      }

      /*
       * "entityScope" is a synthetic query key (not a column):
       * { entityKeys, attributeKey, attributeValue } compiles to
       *   (hasAny(entityKeys, [...]) OR attributes['k'] = 'v')
       * so new rows ride the bloom-indexed `entityKeys` membership column
       * while pre-column rows (empty array — no backfill by decision) still
       * match via the resource attribute. Both sides are parameter-bound:
       * the array exactly like the Includes/hasAny path above, the
       * attribute lookup exactly like the map-equality fast path below.
       * Ignored (no predicate, no throw) for models without an
       * `entityKeys` Array(String) column.
       */
      if (key === "entityScope") {
        const scope: EntityScopeQueryValue | undefined = value as
          | EntityScopeQueryValue
          | undefined;

        const entityKeysColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("entityKeys");

        if (
          !scope ||
          !entityKeysColumn ||
          entityKeysColumn.type !== TableColumnType.ArrayText
        ) {
          continue;
        }

        const scopeEntityKeys: Array<string> = scope.entityKeys || [];

        const attributesColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("attributes");
        const hasAttributeFallback: boolean =
          Boolean(scope.attributeKey) &&
          Boolean(attributesColumn) &&
          attributesColumn!.type === TableColumnType.MapStringString;

        if (scopeEntityKeys.length === 0 && !hasAttributeFallback) {
          continue;
        }

        if (first) {
          first = false;
        } else {
          whereStatement.append(SQL` `);
        }

        if (scopeEntityKeys.length > 0 && hasAttributeFallback) {
          whereStatement.append(
            SQL`AND (hasAny(${columnRef(entityKeysColumn.key)}, ${{
              value: scopeEntityKeys,
              type: TableColumnType.ArrayText,
            }}) OR ${columnRef(attributesColumn!.key)}[${{
              value: scope.attributeKey,
              type: TableColumnType.Text,
            }}] = ${{
              value: String(scope.attributeValue ?? ""),
              type: TableColumnType.Text,
            }})`,
          );
        } else if (scopeEntityKeys.length > 0) {
          whereStatement.append(
            SQL`AND hasAny(${columnRef(entityKeysColumn.key)}, ${{
              value: scopeEntityKeys,
              type: TableColumnType.ArrayText,
            }})`,
          );
        } else {
          whereStatement.append(
            SQL`AND ${columnRef(attributesColumn!.key)}[${{
              value: scope.attributeKey,
              type: TableColumnType.Text,
            }}] = ${{
              value: String(scope.attributeValue ?? ""),
              type: TableColumnType.Text,
            }}`,
          );
        }

        continue;
      }

      /*
       * "exceptionScope" is a synthetic query key (not a column) that narrows
       * spans to the ones an exception group's occurrences were raised in:
       *   (traceId, spanId) GLOBAL IN (SELECT traceId, spanId FROM <occurrences>
       *     WHERE projectId = ... AND fingerprint = ... [AND primaryEntityId = ...])
       * The subquery is pinned to the query's own projectId. Without one — or
       * with a malformed scope — the predicate matches nothing rather than
       * silently widening back to every span. Ignored for models without
       * traceId / spanId columns.
       *
       * GLOBAL IN, not plain IN: both tables are Distributed, and multi-shard
       * ClickHouse rejects a plain IN subquery over a Distributed table inside
       * a query on another one (Code 288). It would also be wrong shard-locally,
       * because spans shard by traceId and occurrences by fingerprint, so the
       * occurrence set has to be computed once, globally.
       */
      if (key === EXCEPTION_SPAN_SCOPE_QUERY_KEY) {
        const traceIdColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("traceId");
        const spanIdColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("spanId");

        if (!traceIdColumn || !spanIdColumn) {
          continue;
        }

        const scope: ExceptionSpanScope | null = parseExceptionSpanScope(value);
        const projectIdValue: unknown = (query as Record<string, unknown>)[
          "projectId"
        ];
        const projectId: string =
          projectIdValue instanceof ObjectID
            ? projectIdValue.toString()
            : typeof projectIdValue === "string"
              ? projectIdValue
              : "";

        if (first) {
          first = false;
        } else {
          whereStatement.append(SQL` `);
        }

        if (!scope || !projectId) {
          whereStatement.append(SQL`AND 0`);
          continue;
        }

        const exceptionScopeStatement: Statement = SQL`AND (${columnRef(
          traceIdColumn.key,
        )}, ${columnRef(spanIdColumn.key)}) GLOBAL IN (SELECT traceId, spanId FROM ${
          AnalyticsTableName.ExceptionInstance
        } WHERE projectId = ${{
          value: new ObjectID(projectId),
          type: TableColumnType.ObjectID,
        }}`;

        // Its own fingerprint, and those of the exceptions merged into it.
        const scopeFingerprints: Array<string> =
          getExceptionSpanScopeFingerprints(scope);
        exceptionScopeStatement.append(
          scopeFingerprints.length > 1
            ? SQL` AND fingerprint IN (${{
                value: new Includes(scopeFingerprints),
                type: TableColumnType.Text,
              }})`
            : SQL` AND fingerprint = ${{
                value: scope.fingerprint,
                type: TableColumnType.Text,
              }}`,
        );

        if (scope.primaryEntityId) {
          exceptionScopeStatement.append(
            SQL` AND primaryEntityId = ${{
              value: new ObjectID(scope.primaryEntityId),
              type: TableColumnType.ObjectID,
            }}`,
          );
        }

        const timeBounds: { lowerBound: Date; upperBound: Date } =
          StatementGenerator.resolveExceptionScopeTimeBounds(
            query as Record<string, unknown>,
          );

        exceptionScopeStatement.append(
          SQL` AND time >= ${{
            value: timeBounds.lowerBound,
            type: TableColumnType.Date,
          }} AND time <= ${{
            value: timeBounds.upperBound,
            type: TableColumnType.Date,
          }}`,
        );
        exceptionScopeStatement.append(
          ` AND retentionDate >= now() ORDER BY time DESC LIMIT ${StatementGenerator.EXCEPTION_SCOPE_MAX_OCCURRENCES})`,
        );
        whereStatement.append(exceptionScopeStatement);
        continue;
      }

      /*
       * "resourceEntityScopes" is a synthetic query key (not a column): an
       * array of already-resolved resource-facet selections. Each element
       * compiles to
       *   (primaryEntityId IN (...) OR hasAny(entityKeys, [...]) OR
       *    attributes['resource.x'] IN (...))
       * and the elements AND with each other.
       *
       * The OR is what makes one facet work across both ingestion shapes:
       * agent telemetry has the resource in `primaryEntityId`, OTLP
       * telemetry that carries a service.name only records it in
       * `entityKeys`. The AND is what makes two different facets intersect
       * ("cluster X" + "service Y") instead of union. See
       * Common/Server/Utils/Telemetry/ResourceEntityFilter.
       *
       * Every branch is parameter-bound; branches whose backing column is
       * absent on this model are dropped, and a scope left with no branch
       * at all emits no predicate (never an empty IN, which would match
       * nothing).
       */
      if (key === "resourceEntityScopes") {
        const scopes: Array<ResourceEntityScopeQueryValue> = Array.isArray(
          value,
        )
          ? (value as Array<ResourceEntityScopeQueryValue>)
          : [];

        const primaryEntityIdColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("primaryEntityId");
        const scopeEntityKeysColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("entityKeys");
        const scopeAttributesColumn: AnalyticsTableColumn | null =
          this.model.getTableColumn("attributes");

        for (const scope of scopes) {
          if (!scope || typeof scope !== "object") {
            continue;
          }

          const entityIds: Array<string> = (scope.entityIds || []).filter(
            (id: string): boolean => {
              return typeof id === "string" && id.length > 0;
            },
          );
          const membershipKeys: Array<string> = (scope.entityKeys || []).filter(
            (entityKey: string): boolean => {
              return typeof entityKey === "string" && entityKey.length > 0;
            },
          );
          const attributeValues: Array<string> = (
            scope.attributeValues || []
          ).filter((attributeValue: string): boolean => {
            return typeof attributeValue === "string";
          });

          const branches: Array<Statement> = [];

          if (entityIds.length > 0 && primaryEntityIdColumn) {
            branches.push(
              SQL`${columnRef(primaryEntityIdColumn.key)} IN ${{
                value: new Includes(entityIds),
                type: primaryEntityIdColumn.type,
              }}`,
            );
          }

          if (
            membershipKeys.length > 0 &&
            scopeEntityKeysColumn &&
            scopeEntityKeysColumn.type === TableColumnType.ArrayText
          ) {
            branches.push(
              SQL`hasAny(${columnRef(scopeEntityKeysColumn.key)}, ${{
                value: membershipKeys,
                type: TableColumnType.ArrayText,
              }})`,
            );
          }

          if (
            attributeValues.length > 0 &&
            scope.attributeKey &&
            scopeAttributesColumn &&
            scopeAttributesColumn.type === TableColumnType.MapStringString
          ) {
            branches.push(
              SQL`${columnRef(scopeAttributesColumn.key)}[${{
                value: scope.attributeKey,
                type: TableColumnType.Text,
              }}] IN ${{
                value: new Includes(attributeValues),
                type: TableColumnType.Text,
              }}`,
            );
          }

          if (branches.length === 0) {
            continue;
          }

          if (first) {
            first = false;
          } else {
            whereStatement.append(SQL` `);
          }

          /*
           * A resource the reader left out ("Host is not web-01") negates
           * the whole group, so a row that belongs to it in any of the ways
           * above is left out. A row without the resource attribute reads
           * it as '' - in no IN list - and is kept.
           */
          whereStatement.append(
            scope.isExcluded === true ? SQL`AND NOT (` : SQL`AND (`,
          );

          for (const [branchIndex, branch] of branches.entries()) {
            if (branchIndex > 0) {
              whereStatement.append(SQL` OR `);
            }
            whereStatement.append(branch);
          }

          whereStatement.append(SQL`)`);
        }

        continue;
      }

      const tableColumn: AnalyticsTableColumn | null =
        this.model.getTableColumn(key);

      if (!tableColumn) {
        throw new BadDataException(`Unknown column: ${key}`);
      }

      if (first) {
        first = false;
      } else {
        whereStatement.append(SQL` `);
      }

      /*
       * Several operators AND-ed onto ONE column — e.g.
       * `observables: [Includes([x]), IncludesNone([y])]` for "mentions x
       * AND does not mention y". The flat query map has a single slot per
       * column, so without this an AND of two predicates on the same column
       * is inexpressible (the Security Events correlation builder needs
       * it). Each element compiles through a single-key recursive call, so
       * every per-operator branch below applies unchanged; elements whose
       * branch drops the predicate (e.g. an empty Includes) contribute
       * nothing. A bare value array (exact-array equality on ArrayText)
       * has non-operator elements and falls through untouched.
       */
      if (
        Array.isArray(value) &&
        value.length > 0 &&
        value.every((element: unknown) => {
          return element instanceof QueryOperator;
        })
      ) {
        let isFirstFragment: boolean = true;
        for (const operator of value) {
          const fragment: Statement = this.toWhereStatement(
            { [key]: operator } as Query<TBaseModel>,
            options,
          );
          if (!fragment.query) {
            continue;
          }
          if (isFirstFragment) {
            isFirstFragment = false;
          } else {
            whereStatement.append(SQL` `);
          }
          whereStatement.append(fragment);
        }
        continue;
      }

      /*
       * A condition the service compiled before the read - a watchlist,
       * whose values it read from Postgres (SecurityWatchlistQueryBinder) -
       * placed on the column it filters: any element of an array column,
       * the text of any other.
       */
      if (value instanceof BoundQueryCondition) {
        whereStatement.append(SQL`AND `);
        whereStatement.append(
          value.toStatement({
            expression: this.toBoundConditionExpression(
              tableColumn,
              columnRef(key),
            ),
            isArray: tableColumn.type === TableColumnType.ArrayText,
          }),
        );
        continue;
      }

      // A watchlist only a read of security events reads, by its name: never compiled unread.
      if (value instanceof OnWatchlist || value instanceof NotOnWatchlist) {
        throw new BadDataException(WATCHLIST_NOT_READ_MESSAGE);
      }

      if (
        value instanceof Search &&
        tableColumn.type === TableColumnType.ArrayText
      ) {
        /*
         * Substring search over an Array(String) column ("any element
         * contains v"): `arrayExists(x -> x ILIKE '%v%', col)`. The scalar
         * `col ILIKE ...` form below would declare the bound parameter as
         * Array(String) while carrying a single pattern string, which
         * ClickHouse rejects at parameter-parse time — so array columns get
         * their own per-element form. This is what makes a plain text filter
         * on `observables` (Security Events) work at all.
         */
        whereStatement.append(
          SQL`AND arrayExists(x -> x ILIKE ${{
            value: value,
            type: TableColumnType.Text,
            keepOutOfPlan: isKeptOutOfPlan(value.value),
          }}, ${columnRef(key)})`,
        );
      } else if (value instanceof Search) {
        /*
         * No index reads an ILIKE, so a search for a scan's word, or the
         * address search's token, is kept out of the plan for free
         * (issues #11622, #11623).
         */
        whereStatement.append(
          SQL`AND ${columnRef(key)} ILIKE ${{
            value: value,
            type: tableColumn.type,
            keepOutOfPlan: isKeptOutOfPlan(value.value),
          }}`,
        );
      } else if (
        value instanceof NotEqual &&
        tableColumn.type === TableColumnType.ArrayText
      ) {
        /*
         * "not equal to v" on an Array(String) column means "does not
         * mention v" — the scalar `col != v` form would bind a single
         * string against an Array(String) parameter and fail at
         * ClickHouse parameter-parse time.
         */
        const notMentioned: string = String(
          (value as NotEqual<string>).value ?? "",
        );

        whereStatement.append(
          SQL`AND NOT has(${columnRef(key)}, ${{
            value: notMentioned,
            type: TableColumnType.Text,
            keepOutOfPlan: isKeptOutOfPlan(notMentioned),
          }})`,
        );
      } else if (value instanceof NotEqual) {
        // No index skips a granule for what it does not hold: kept out for free.
        whereStatement.append(
          SQL`AND ${columnRef(key)} != ${{
            value: value,
            type: tableColumn.type,
            keepOutOfPlan: isKeptOutOfPlan(value.value),
          }}`,
        );
      } else if (value instanceof NotEqualOrNull) {
        /*
         * Anything but the value, an empty column included (#10581): a
         * table's "Not equal to" filter keeps the rows that have none here
         * as on Postgres. Its value is bound as a NotEqual's is. An
         * Array(String) column is never NULL - "not set" is the empty array,
         * which mentions nothing - so there it asks what NotEqual asks.
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });

        if (tableColumn.type === TableColumnType.ArrayText) {
          const notMentioned: string = String(
            (value as NotEqualOrNull<string>).value ?? "",
          );

          whereStatement.append(
            SQL`AND NOT has(${columnRef(key)}, ${{
              value: notMentioned,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(notMentioned),
            }})`,
          );
        } else {
          whereStatement.append(
            SQL`AND (${columnRef(key)} != ${{
              value: new NotEqual(value.value),
              type: tableColumn.type,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }} OR ${columnRef(key)} IS NULL)`,
          );
        }
      } else if (value instanceof GreaterThan) {
        whereStatement.append(
          SQL`AND ${columnRef(key)} > ${{
            value: value,
            type: tableColumn.type,
          }}`,
        );
      } else if (value instanceof LessThan) {
        whereStatement.append(
          SQL`AND ${columnRef(key)} < ${{
            value: value,
            type: tableColumn.type,
          }}`,
        );
      } else if (value instanceof LessThanOrEqual) {
        whereStatement.append(
          SQL`AND ${columnRef(key)} <= ${{
            value: value,
            type: tableColumn.type,
          }}`,
        );
      } else if (value instanceof LessThanOrNull) {
        whereStatement.append(
          SQL`AND (${columnRef(key)} <= ${{
            value: value,
            type: tableColumn.type,
          }} OR ${columnRef(key)} IS NULL)`,
        );
      } else if (value instanceof GreaterThanOrNull) {
        whereStatement.append(
          SQL`AND (${columnRef(key)} >= ${{
            value: value,
            type: tableColumn.type,
          }} OR ${columnRef(key)} IS NULL)`,
        );
      } else if (value instanceof GreaterThanOrEqual) {
        whereStatement.append(
          SQL`AND ${columnRef(key)} >= ${{
            value: value,
            type: tableColumn.type,
          }}`,
        );
      } else if (value instanceof InBetween && !value.includesEnd) {
        /*
         * A telemetry check's window: its start and not its end, so a
         * record stamped where one window ends and the next begins is
         * counted by one check, the later one (issue #11334).
         */
        whereStatement.append(
          SQL`AND ${columnRef(key)} >= ${{
            value: value.startValue,
            type: tableColumn.type,
          }} AND ${columnRef(key)} < ${{
            value: value.endValue,
            type: tableColumn.type,
          }}`,
        );
      } else if (value instanceof InBetween) {
        whereStatement.append(
          SQL`AND ${columnRef(key)} >= ${{
            value: value.startValue,
            type: tableColumn.type,
          }} AND ${columnRef(key)} <= ${{
            value: value.endValue,
            type: tableColumn.type,
          }}`,
        );
      } else if (
        value instanceof Includes &&
        tableColumn.type === TableColumnType.ArrayText
      ) {
        /*
         * Array(String) membership (e.g. `entityKeys` / `attributeKeys`):
         * `hasAny(col, [v1, v2])` — true when the row's array contains any
         * of the values. Repurposes Includes for array columns, where the
         * scalar `col IN (...)` form is invalid. The bloom_filter skip index
         * on these columns prunes granules for this predicate. An empty
         * Includes drops to no predicate (mirrors the map-Includes behavior),
         * never `hasAny(col, [])`.
         */
        const arrayIncludeValues: Array<string> =
          ((value as Includes).values as Array<string>) || [];
        if (arrayIncludeValues.length > 0) {
          /*
           * Values that must stay out of ClickHouse's records are decoded
           * by a scalar subquery, which the bloom filter still prunes by
           * (readByIndex, issue #11622).
           */
          whereStatement.append(
            SQL`AND hasAny(${columnRef(key)}, ${{
              value: arrayIncludeValues,
              type: TableColumnType.ArrayText,
              readByIndex: anyKeptOutOfPlan(arrayIncludeValues),
            }})`,
          );
        }
      } else if (value instanceof Includes) {
        /*
         * A list that holds a value no record may keep - a scan's word, or
         * the address search's address beside its token - is a set built
         * from a subquery, which the primary key and the bloom filters prune
         * by as by the list (issues #11622, #11623).
         */
        whereStatement.append(
          SQL`AND ${columnRef(key)} IN ${{
            value: value,
            type: tableColumn.type,
            keepOutOfPlan: anyKeptOutOfPlan(value.values),
          }}`,
        );
      } else if (
        value instanceof IncludesNone &&
        tableColumn.type === TableColumnType.ArrayText
      ) {
        /*
         * Array(String) exclusion — the negation of the Includes/hasAny
         * branch above. An empty IncludesNone excludes nothing, so it
         * drops to no predicate (mirrors the empty-Includes behavior).
         */
        const arrayExcludeValues: Array<string> =
          ((value as IncludesNone).values as Array<string>) || [];
        if (arrayExcludeValues.length > 0) {
          // No index skips a granule for what it does not hold: kept out for free.
          whereStatement.append(
            SQL`AND NOT hasAny(${columnRef(key)}, ${{
              value: arrayExcludeValues,
              type: TableColumnType.ArrayText,
              keepOutOfPlan: anyKeptOutOfPlan(arrayExcludeValues),
            }})`,
          );
        }
      } else if (value instanceof IncludesNone) {
        /*
         * Scalar exclusion ("is none of"): `col NOT IN (v1, v2, ...)`.
         * An empty IncludesNone means "exclude nothing" — skip the
         * predicate entirely rather than emitting `NOT IN ()`.
         */
        const excludeValues: Array<string | ObjectID | number> =
          ((value as IncludesNone).values as Array<string | ObjectID>) || [];
        if (excludeValues.length > 0) {
          whereStatement.append(
            SQL`AND ${columnRef(key)} NOT IN ${{
              value: value,
              type: tableColumn.type,
              keepOutOfPlan: anyKeptOutOfPlan(excludeValues),
            }}`,
          );
        }
      } else if (value instanceof IncludesNoneOrNull) {
        /*
         * None of these, an empty column included (#10581): `NOT IN` is not
         * true of NULL. Its values are bound as an IncludesNone's are;
         * nothing to exclude, no predicate. An Array(String) column is never
         * NULL (see NotEqualOrNull above), so there it asks what IncludesNone
         * asks.
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });

        const excludeValues: Array<string | ObjectID | number> =
          ((value as IncludesNoneOrNull).values as Array<
            string | ObjectID | number
          >) || [];

        if (excludeValues.length > 0) {
          const keepOutOfPlan: boolean = anyKeptOutOfPlan(excludeValues);

          if (tableColumn.type === TableColumnType.ArrayText) {
            whereStatement.append(
              SQL`AND NOT hasAny(${columnRef(key)}, ${{
                value: excludeValues.map(
                  (excluded: string | ObjectID | number): string => {
                    return excluded.toString();
                  },
                ),
                type: TableColumnType.ArrayText,
                keepOutOfPlan,
              }})`,
            );
          } else {
            whereStatement.append(
              SQL`AND (${columnRef(key)} NOT IN ${{
                value: new IncludesNone(
                  (value as IncludesNoneOrNull)
                    .values as IncludesNoneOrNullType,
                ),
                type: tableColumn.type,
                keepOutOfPlan,
              }} OR ${columnRef(key)} IS NULL)`,
            );
          }
        }
      } else if (value instanceof IsNull) {
        if (tableColumn.type === TableColumnType.ArrayText) {
          /*
           * Array(String) columns are non-Nullable — `IS NULL` would be
           * constant-false. "Not set" for an array is the empty array.
           */
          whereStatement.append(SQL`AND empty(${columnRef(key)})`);
        } else if (tableColumn.type === TableColumnType.Text) {
          whereStatement.append(
            SQL`AND (${columnRef(key)} IS NULL OR ${columnRef(key)} = '')`,
          );
        } else {
          whereStatement.append(SQL`AND ${columnRef(key)} IS NULL`);
        }
      } else if (value instanceof NotNull) {
        /*
         * Mirror of IsNull above: Text columns store '' as their "not set"
         * default (they are non-nullable Strings unless optional), so a
         * present-value check must reject the empty string too; Array
         * columns are non-Nullable, so `IS NOT NULL` would be constant-true
         * — presence for an array means "has at least one element".
         */
        if (tableColumn.type === TableColumnType.ArrayText) {
          whereStatement.append(SQL`AND notEmpty(${columnRef(key)})`);
        } else if (tableColumn.type === TableColumnType.Text) {
          whereStatement.append(
            SQL`AND (${columnRef(key)} IS NOT NULL AND ${columnRef(key)} != '')`,
          );
        } else {
          whereStatement.append(SQL`AND ${columnRef(key)} IS NOT NULL`);
        }
      } else if (value instanceof EqualTo) {
        /*
         * Explicit equality wrapper. Before this branch existed an EqualTo
         * instance fell through to the bare-value fallback, which bound the
         * operator OBJECT as the parameter — a silent match-nothing filter.
         * Scalars bind the wrapped value exactly like a bare value; on an
         * Array(String) column "equals v" means membership (`has`), which
         * is what a table filter's Equal To on `observables` intends. Map
         * and JSON columns have no scalar equality — fail loudly instead
         * of emitting SQL ClickHouse will reject with a cryptic error.
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        if (tableColumn.type === TableColumnType.ArrayText) {
          const mentioned: string = String(
            (value as EqualTo<string>).value ?? "",
          );

          whereStatement.append(
            SQL`AND has(${columnRef(key)}, ${{
              value: mentioned,
              type: TableColumnType.Text,
              readByIndex: isKeptOutOfPlan(mentioned),
            }})`,
          );
        } else {
          whereStatement.append(SQL`AND `).append(
            StatementGenerator.equalsValue({
              column: columnRef(key),
              value: (value as EqualTo<string>).value,
              type: tableColumn.type,
            }),
          );
        }
      } else if (value instanceof EqualToOrNull) {
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        if (tableColumn.type === TableColumnType.ArrayText) {
          throw new BadDataException(
            `Unsupported query operator EqualToOrNull on column: ${key}`,
          );
        }
        if (tableColumn.type === TableColumnType.Text) {
          whereStatement
            .append(SQL`AND (`)
            .append(
              StatementGenerator.equalsValue({
                column: columnRef(key),
                value: (value as EqualToOrNull<string>).value,
                type: tableColumn.type,
              }),
            )
            .append(
              SQL` OR ${columnRef(key)} IS NULL OR ${columnRef(key)} = '')`,
            );
        } else {
          whereStatement.append(
            SQL`AND (${columnRef(key)} = ${{
              value: (value as EqualToOrNull<string>).value,
              type: tableColumn.type,
            }} OR ${columnRef(key)} IS NULL)`,
          );
        }
      } else if (value instanceof StartsWith) {
        /*
         * Prefix / suffix / negated-substring matching, previously only
         * implemented for map (attributes) sub-keys. Array(String) columns
         * get the per-element arrayExists form (see the Search branch
         * above); scalars get a plain ILIKE. Patterns bind as Text because
         * the pattern itself is a string whatever the column type is, and
         * the user value is escaped so it matches literally rather than as
         * wildcard syntax.
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        const startsWithPattern: string = `${escapeIlikePattern(
          (value.value as string) || "",
        )}%`;
        if (tableColumn.type === TableColumnType.ArrayText) {
          whereStatement.append(
            SQL`AND arrayExists(x -> x ILIKE ${{
              value: startsWithPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}, ${columnRef(key)})`,
          );
        } else {
          whereStatement.append(
            SQL`AND ${columnRef(key)} ILIKE ${{
              value: startsWithPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}`,
          );
        }
      } else if (value instanceof EndsWith) {
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        const endsWithPattern: string = `%${escapeIlikePattern(
          (value.value as string) || "",
        )}`;
        if (tableColumn.type === TableColumnType.ArrayText) {
          whereStatement.append(
            SQL`AND arrayExists(x -> x ILIKE ${{
              value: endsWithPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}, ${columnRef(key)})`,
          );
        } else {
          whereStatement.append(
            SQL`AND ${columnRef(key)} ILIKE ${{
              value: endsWithPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}`,
          );
        }
      } else if (value instanceof NotContains) {
        /*
         * On a nullable scalar, `NOT (NULL ILIKE ...)` is NULL and would
         * filter the row out — but a row with no value at all trivially
         * "does not contain" the needle, so NULL rows are let through
         * explicitly (mirrors how missing map keys pass the map-branch
         * NotContains).
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        const notContainsPattern: string = `%${escapeIlikePattern(
          (value.value as string) || "",
        )}%`;
        if (tableColumn.type === TableColumnType.ArrayText) {
          whereStatement.append(
            SQL`AND NOT arrayExists(x -> x ILIKE ${{
              value: notContainsPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}, ${columnRef(key)})`,
          );
        } else {
          whereStatement.append(
            SQL`AND (NOT (${columnRef(key)} ILIKE ${{
              value: notContainsPattern,
              type: TableColumnType.Text,
              keepOutOfPlan: isKeptOutOfPlan(value.value),
            }}) OR ${columnRef(key)} IS NULL)`,
          );
        }
      } else if (value instanceof Wildcard || value instanceof NotWildcard) {
        /*
         * Glob matching (`api-*`, `*.internal`, `svc-?`), one ILIKE per glob
         * OR-ed together so an any-of list can mix patterns with literals.
         * The patterns come from `toLikePattern`, which is the only place
         * that decides which `%`/`_` are wildcards and which are literal
         * characters the user typed — escaping here as well would escape the
         * wildcards it just produced.
         *
         * The negated form mirrors NotContains rather than simply wrapping
         * the positive one in NOT: on a nullable scalar `NOT (NULL ILIKE
         * ...)` is NULL, and a row with no value at all trivially fails to
         * match a glob, so NULL rows are let through explicitly.
         */
        this.throwIfMapOrJsonColumn({ operator: value, tableColumn, key });
        const wildcardPatterns: Array<string> = value.toPatterns();
        const isNegated: boolean = value instanceof NotWildcard;

        /*
         * An empty pattern list constrains nothing — "All", the same reading
         * the empty Includes branch below takes. Emitting `()` would be a
         * parse error and dropping to a bare NOT would match everything.
         */
        if (wildcardPatterns.length > 0) {
          if (tableColumn.type === TableColumnType.ArrayText) {
            const elementDisjunction: Statement =
              StatementGenerator.buildIlikeDisjunction({
                patterns: wildcardPatterns,
                subject: SQL`x`,
                keepOutOfPlan: anyKeptOutOfPlan(value.values),
              });

            whereStatement.append(
              (isNegated
                ? SQL`AND NOT arrayExists(x -> `
                : SQL`AND arrayExists(x -> `
              )
                .append(elementDisjunction)
                .append(SQL`, ${columnRef(key)})`),
            );
          } else {
            const columnDisjunction: Statement =
              StatementGenerator.buildIlikeDisjunction({
                patterns: wildcardPatterns,
                subject: SQL`${columnRef(key)}`,
                keepOutOfPlan: anyKeptOutOfPlan(value.values),
              });

            if (isNegated) {
              whereStatement.append(
                SQL`AND (NOT `
                  .append(columnDisjunction)
                  .append(SQL` OR ${columnRef(key)} IS NULL)`),
              );
            } else {
              whereStatement.append(SQL`AND `.append(columnDisjunction));
            }
          }
        }
      } else if (
        value instanceof IncludesAll &&
        tableColumn.type === TableColumnType.ArrayText
      ) {
        /*
         * Array(String) conjunction ("mentions ALL of these"): `hasAll`,
         * the AND-counterpart of the Includes/hasAny branch above. This is
         * what a correlation like "events naming host X AND ip Y" compiles
         * to on the `observables` column. An empty IncludesAll constrains
         * nothing — drop the predicate (hasAll(col, []) is vacuously true
         * anyway, but skipping keeps parity with the empty-Includes path).
         */
        const arrayAllValues: Array<string> =
          ((value as IncludesAll).values as Array<string>) || [];
        if (arrayAllValues.length > 0) {
          whereStatement.append(
            SQL`AND hasAll(${columnRef(key)}, ${{
              value: arrayAllValues,
              type: TableColumnType.ArrayText,
            }})`,
          );
        }
      } else if (
        tableColumn.type === TableColumnType.MapStringString &&
        typeof value === "object"
      ) {
        const mapValue: Record<string, unknown> = value as Record<
          string,
          unknown
        >;
        for (const mapKey in mapValue) {
          const mapEntry: unknown = mapValue[mapKey];
          if (mapEntry === undefined || mapEntry === null) {
            continue;
          }

          /*
           * Map filters split into two paths:
           *
           * 1. Programmatic equality / null / numeric comparisons —
           *    EqualTo, NotEqual, IsNull, NotNull, GreaterThan, etc.,
           *    or bare string/number values. Callers are dashboard
           *    pages and services that pass canonical keys already
           *    matching the stored casing, so we use ClickHouse's
           *    direct Map subscript `attributes['k']`. That's an O(1)
           *    hash lookup per row and lets the query planner push the
           *    predicate into PREWHERE, instead of paying the
           *    `arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(...))`
           *    cost which materializes mapKeys/mapValues per row and
           *    lowercases every stored key on every query. Restoring
           *    this fast path is the single biggest performance fix
           *    for Host / Logs / Traces detail pages.
           *
           * 2. User-typed substring/wildcard operators — Search,
           *    StartsWith, EndsWith, NotContains. These come from the
           *    search bar where users shouldn't have to remember
           *    whether the attribute key is `requestId` or `requestid`,
           *    so we keep the case-insensitive `arrayExists` form. The
           *    cost is acceptable because a search-bar query is
           *    bounded (one user, one click) and these operators
           *    already imply a row scan.
           *
           * ClickHouse Map subscripts return the value type's default
           * for missing keys (empty string for String values), which
           * is what the IsNull / NotNull / NotEqual branches below
           * mirror to preserve the previous semantics.
           */
          /*
           * Several operators AND-ed onto ONE attribute — `@k:a* @k:*b`, or
           * a chip plus a typed filter on the same key. The attributes map
           * has a single slot per key, so without this the second predicate
           * either overwrote the first or (worse) an array reached the
           * bare-value branch below and bound as `String(array)`, a silent
           * match-nothing. Each element compiles through a single-key
           * recursive call, so every branch below applies unchanged.
           */
          if (
            Array.isArray(mapEntry) &&
            mapEntry.length > 0 &&
            mapEntry.every((element: unknown) => {
              return element instanceof QueryOperator;
            })
          ) {
            for (const operator of mapEntry) {
              const fragment: Statement = this.toWhereStatement(
                { [key]: { [mapKey]: operator } } as Query<TBaseModel>,
                options,
              );

              if (!fragment.query) {
                continue;
              }

              whereStatement.append(fragment);
            }

            continue;
          }

          // A watchlist on a source attribute, as a rule reads `attributes[...]`.
          if (mapEntry instanceof BoundQueryCondition) {
            whereStatement.append(SQL`AND `);
            whereStatement.append(
              mapEntry.toStatement({
                expression: SQL`${columnRef(key)}[${{
                  value: mapKey,
                  type: TableColumnType.Text,
                }}]`,
                isArray: false,
              }),
            );
            continue;
          }

          if (
            mapEntry instanceof OnWatchlist ||
            mapEntry instanceof NotOnWatchlist
          ) {
            throw new BadDataException(WATCHLIST_NOT_READ_MESSAGE);
          }

          if (mapEntry instanceof IsNull) {
            whereStatement.append(
              SQL`AND ((NOT mapContains(${columnRef(key)}, ${{
                value: mapKey,
                type: TableColumnType.Text,
              }})) OR ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}] = '')`,
            );
            continue;
          }

          if (mapEntry instanceof NotNull) {
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND mapContains(${columnRef(key)}, ${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}] != ''`,
            );
            continue;
          }

          if (mapEntry instanceof Search) {
            whereStatement.append(
              SQL`AND arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND v ILIKE ${{
                value: mapEntry as Search<string>,
                type: TableColumnType.Text,
                keepOutOfPlan: isKeptOutOfPlan(
                  (mapEntry as Search<string>).value,
                ),
              }}, mapKeys(${columnRef(key)}), mapValues(${columnRef(key)}))`,
            );
            continue;
          }

          if (mapEntry instanceof Wildcard || mapEntry instanceof NotWildcard) {
            /*
             * Glob matching on an attribute value — `@platform.team:a*`.
             *
             * Case-insensitive key match (the arrayExists form) for the same
             * reason Search / StartsWith / EndsWith use it: the key was typed
             * by a person, not read off a column list, so `requestId` and
             * `requestid` have to be the same filter. That also rules out
             * `appendMapKeyPresenceFilter`, whose `hasAny` prunes on an
             * EXACT key and would drop rows whose stored key differs only in
             * case.
             *
             * The negated form is `NOT arrayExists(...)`, so a row that does
             * not carry the attribute at all passes — it trivially does not
             * match the glob. That mirrors the NotContains branch below and
             * the missing-key semantics of the scalar map subscript.
             */
            const wildcardPatterns: Array<string> = mapEntry.toPatterns();

            if (wildcardPatterns.length === 0) {
              // Empty means "All" — see the Includes branch below.
              continue;
            }

            const negated: boolean = mapEntry instanceof NotWildcard;

            const valueDisjunction: Statement =
              StatementGenerator.buildIlikeDisjunction({
                patterns: wildcardPatterns,
                subject: SQL`v`,
                keepOutOfPlan: anyKeptOutOfPlan(mapEntry.values),
              });

            const wildcardPredicate: Statement =
              SQL`arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND `
                .append(valueDisjunction)
                .append(
                  SQL`, mapKeys(${columnRef(key)}), mapValues(${columnRef(
                    key,
                  )}))`,
                );

            whereStatement.append(
              (negated ? SQL`AND NOT ` : SQL`AND `).append(wildcardPredicate),
            );
            continue;
          }

          if (mapEntry instanceof NotContains) {
            const literalValue: string = `%${escapeIlikePattern(
              (mapEntry.value as string) || "",
            )}%`;
            whereStatement.append(
              SQL`AND NOT arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND v ILIKE ${{
                value: literalValue,
                type: TableColumnType.Text,
                keepOutOfPlan: isKeptOutOfPlan(mapEntry.value),
              }}, mapKeys(${columnRef(key)}), mapValues(${columnRef(key)}))`,
            );
            continue;
          }

          if (mapEntry instanceof StartsWith) {
            const literalValue: string = `${escapeIlikePattern(
              (mapEntry.value as string) || "",
            )}%`;
            whereStatement.append(
              SQL`AND arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND v ILIKE ${{
                value: literalValue,
                type: TableColumnType.Text,
                keepOutOfPlan: isKeptOutOfPlan(mapEntry.value),
              }}, mapKeys(${columnRef(key)}), mapValues(${columnRef(key)}))`,
            );
            continue;
          }

          if (mapEntry instanceof EndsWith) {
            const literalValue: string = `%${escapeIlikePattern(
              (mapEntry.value as string) || "",
            )}`;
            whereStatement.append(
              SQL`AND arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(${{
                value: mapKey,
                type: TableColumnType.Text,
              }}) AND v ILIKE ${{
                value: literalValue,
                type: TableColumnType.Text,
                keepOutOfPlan: isKeptOutOfPlan(mapEntry.value),
              }}, mapKeys(${columnRef(key)}), mapValues(${columnRef(key)}))`,
            );
            continue;
          }

          if (mapEntry instanceof NotEqual) {
            whereStatement.append(
              SQL`AND ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}] != ${{
                value: String((mapEntry as NotEqual<string>).value ?? ""),
                type: TableColumnType.Text,
                keepOutOfPlan: isKeptOutOfPlan(
                  (mapEntry as NotEqual<string>).value,
                ),
              }}`,
            );
            continue;
          }

          if (mapEntry instanceof EqualTo) {
            const equalityValue: string = String(
              (mapEntry as EqualTo<any>).value ?? "",
            );
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              skip: equalityValue === "",
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}]`.append(StatementGenerator.mapValueEquals(equalityValue)),
            );
            continue;
          }

          /*
           * Map values are stored as text; cast to Float64 for numeric
           * comparisons. toFloat64OrNull yields NULL for non-numeric
           * values (including the empty-string default for missing
           * keys), which compares to false against any numeric
           * threshold and naturally drops those rows.
           *
           * The threshold binds as Decimal (ClickHouse `Double`), not
           * Number (`Int32`): the attribute filter form builds these
           * with `Number(input)` (see buildDictionaryValue in
           * Common/UI/Components/Dictionary/DictionaryFilterOperator.ts),
           * so a user can legitimately ask for `duration > 0.5` and an
           * Int32 bind would fail to parse the fractional value. Double
           * represents every Int32 exactly, so integer thresholds are
           * unaffected, and it matches the Float64 comparison side.
           */
          if (mapEntry instanceof GreaterThan) {
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND toFloat64OrNull(${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}]) > ${{
                value: Number((mapEntry as GreaterThan<any>).value),
                type: TableColumnType.Decimal,
              }}`,
            );
            continue;
          }

          if (mapEntry instanceof GreaterThanOrEqual) {
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND toFloat64OrNull(${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}]) >= ${{
                value: Number((mapEntry as GreaterThanOrEqual<any>).value),
                type: TableColumnType.Decimal,
              }}`,
            );
            continue;
          }

          if (mapEntry instanceof LessThan) {
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND toFloat64OrNull(${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}]) < ${{
                value: Number((mapEntry as LessThan<any>).value),
                type: TableColumnType.Decimal,
              }}`,
            );
            continue;
          }

          if (mapEntry instanceof LessThanOrEqual) {
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND toFloat64OrNull(${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}]) <= ${{
                value: Number((mapEntry as LessThanOrEqual<any>).value),
                type: TableColumnType.Decimal,
              }}`,
            );
            continue;
          }

          /*
           * Multi-value selection (dashboard variables, ad-hoc filters):
           * an empty `Includes` would expand to `IN ()`, which ClickHouse
           * treats as "match nothing" and is never the user's intent
           * here — skip the predicate instead so a cleared multi-select
           * behaves like "All".
           */
          if (mapEntry instanceof Includes) {
            const includesValues: Array<string> = (
              (mapEntry as Includes).values || []
            ).map((v: string | ObjectID | number) => {
              return String(v);
            });
            if (includesValues.length === 0) {
              continue;
            }
            this.appendMapKeyPresenceFilter({
              whereStatement,
              mapColumn: tableColumn,
              mapKey,
              skip: includesValues.includes(""),
              tableAlias: options?.tableAlias,
            });
            whereStatement.append(
              SQL`AND ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}] IN ${{
                value: new Includes(includesValues),
                type: TableColumnType.Text,
                keepOutOfPlan: anyKeptOutOfPlan(includesValues),
              }}`,
            );
            continue;
          }

          /*
           * Multi-value exclusion (IncludesNone / "is none of"):
           * `attributes['k'] NOT IN (...)`. Map subscript returns '' for a
           * missing key, so (like NotEqual above) rows lacking the attribute
           * pass the NOT IN test, which matches "the value is none of these".
           * An empty IncludesNone is treated as "All" — skip the predicate
           * rather than emit `NOT IN ()`. Values bind via a fresh `Includes`
           * since Statement only types `Includes` as Array(String).
           */
          if (mapEntry instanceof IncludesNone) {
            const excludeValues: Array<string> = (
              (mapEntry as IncludesNone).values || []
            ).map((v: string | ObjectID | number) => {
              return String(v);
            });
            if (excludeValues.length === 0) {
              continue;
            }
            whereStatement.append(
              SQL`AND ${columnRef(key)}[${{
                value: mapKey,
                type: TableColumnType.Text,
              }}] NOT IN ${{
                value: new Includes(excludeValues),
                type: TableColumnType.Text,
                keepOutOfPlan: anyKeptOutOfPlan(excludeValues),
              }}`,
            );
            continue;
          }

          // Bare string/number/boolean — direct Map subscript.
          const equalityValue: string = String(mapEntry);
          this.appendMapKeyPresenceFilter({
            whereStatement,
            mapColumn: tableColumn,
            mapKey,
            skip: equalityValue === "",
            tableAlias: options?.tableAlias,
          });
          whereStatement.append(
            SQL`AND ${columnRef(key)}[${{
              value: mapKey,
              type: TableColumnType.Text,
            }}]`.append(StatementGenerator.mapValueEquals(equalityValue)),
          );
        }
      } else if (
        (tableColumn.type === TableColumnType.JSON ||
          tableColumn.type === TableColumnType.JSONArray) &&
        typeof value === "object"
      ) {
        const flatValue: JSONObject = JSONFunctions.flattenObject(value);

        for (const objKey in flatValue) {
          if (flatValue[objKey] === undefined) {
            continue;
          }

          if (flatValue[objKey] && typeof flatValue[objKey] === "string") {
            whereStatement.append(
              SQL`AND JSONExtractString(${columnRef(key)}, ${{
                value: objKey,
                type: TableColumnType.Text,
              }}) = ${{
                value: flatValue[objKey] as string,
                type: TableColumnType.Text,
              }}`,
            );
            continue;
          }

          if (flatValue[objKey] && typeof flatValue[objKey] === "number") {
            whereStatement.append(
              SQL`AND JSONExtractInt(${columnRef(key)}, ${{
                value: objKey,
                type: TableColumnType.Text,
              }}) = ${{
                value: flatValue[objKey] as number,
                type: TableColumnType.Number,
              }}`,
            );
            continue;
          }

          if (flatValue[objKey] && typeof flatValue[objKey] === "boolean") {
            whereStatement.append(
              SQL`AND JSONExtractBool(${columnRef(key)}, ${{
                value: objKey,
                type: TableColumnType.Text,
              }}) = ${{
                value: flatValue[objKey] as any,
                type: TableColumnType.Boolean,
              }}`,
            );
            continue;
          }
        }
      } else {
        /*
         * Bare-value equality. A query operator that reaches this point has
         * no branch for this column type (e.g. IncludesAll on a scalar) —
         * binding the operator object itself would produce a silent
         * match-nothing filter, so fail loudly instead.
         */
        if (value instanceof QueryOperator) {
          throw new BadDataException(
            `Unsupported query operator ${value.constructor.name} on column: ${key}`,
          );
        }
        whereStatement.append(SQL`AND `).append(
          StatementGenerator.equalsValue({
            column: columnRef(key),
            value,
            type: tableColumn.type,
          }),
        );
      }
    }

    return whereStatement;
  }

  public toGroupByStatement(groupBy: GroupBy<TBaseModel>): Statement {
    const groupByStatement: Statement = new Statement();

    let first: boolean = true;
    for (const key in groupBy) {
      if (!this.model.getTableColumn(key)) {
        throw new BadDataException(`Unknown column: ${key}`);
      }

      if (first) {
        first = false;
      } else {
        groupByStatement.append(SQL`, `);
      }
      groupByStatement.append(SQL`${key}`);
    }

    return groupByStatement;
  }

  public toSortStatement(sort: Sort<TBaseModel>): Statement {
    const sortStatement: Statement = new Statement();

    /*
     * Keys must be comma separated. Without the separator a multi-key sort
     * concatenates into a single malformed term (`time DESCseverity ASC`),
     * so every ORDER BY beyond the first key was unusable. Mirrors
     * toGroupByStatement above.
     */
    let first: boolean = true;
    for (const key in sort) {
      if (!this.model.getTableColumn(key)) {
        throw new BadDataException(
          `${this.model.pluralName} have no column ${SortValidator.quote(key)} to sort by. Sort by one of their columns, as in { ${JSON.stringify(this.model.defaultSortColumn)}: "DESC" }.`,
        );
      }

      const value: unknown = sort[key];

      /*
       * ASC or DESC, and nothing else: any other value was written into the
       * ORDER BY as "undefined", and ClickHouse failed the read as a server
       * fault (#8141).
       */
      if (value !== SortOrder.Ascending && value !== SortOrder.Descending) {
        throw new BadDataException(
          `${this.model.pluralName} cannot be sorted by ${SortValidator.quote(key)} with ${SortValidator.describe(value)}. Sort it "ASC" or "DESC".`,
        );
      }

      if (first) {
        first = false;
      } else {
        sortStatement.append(SQL`, `);
      }

      sortStatement.append(SQL`${key} `).append(
        {
          [SortOrder.Ascending]: SQL`ASC`,
          [SortOrder.Descending]: SQL`DESC`,
        }[value],
      );
    }

    return sortStatement;
  }

  public toSelectStatement(select: Select<TBaseModel>): {
    statement: Statement;
    columns: Array<string>;
  } {
    const selectStatement: Statement = new Statement();
    const columns: Array<string> = [];

    let first: boolean = true;
    for (const key in select) {
      const value: any = select[key];
      if (value) {
        if (!this.model.getTableColumn(key)) {
          throw new BadDataException(`Unknown column: ${key}`);
        }

        columns.push(key);
        if (first) {
          first = false;
        } else {
          selectStatement.append(SQL`, `);
        }
        selectStatement.append(SQL`${key}`);
      }
    }

    return {
      columns: columns,
      statement: selectStatement,
    };
  }

  public toAggregateSelectStatement(aggregateBy: AggregateBy<TBaseModel>): {
    statement: Statement;
    columns: Array<string>;
  } {
    /*
     * EXAMPLE:
     * SELECT sum(Metric.value) as avg_value, date_trunc('hour', toStartOfInterval(createdAt, INTERVAL 1 hour)) as createdAt
     *
     * Percentile aggregations (P50/P75/P90/P95/P99) compile to ClickHouse's
     * `quantile(level)(column)`. This is the right thing for scalar
     * columns (Span.duration, Metric.value when the metric is a Sum or
     * Gauge, etc.). MetricService overrides this method when it has
     * histogram bucket data so the percentile is computed from the
     * actual sample distribution rather than from the per-row aggregated
     * value.
     */

    const selectStatement: Statement = new Statement();

    const aggregationInterval: AggregationInterval =
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp!,
        endDate: aggregateBy.endTimestamp!,
        aggregationInterval: aggregateBy.aggregationInterval,
      });
    const aggregationColumn: string =
      aggregateBy.aggregateColumnName.toString();
    const aggregationTimestampColumn: string =
      aggregateBy.aggregationTimestampColumnName.toString();

    const percentileLevel: number | null = getPercentileLevel(
      aggregateBy.aggregationType,
    );
    const aggregationExpression: string =
      percentileLevel !== null
        ? `quantile(${percentileLevel})(${aggregationColumn})`
        : `${aggregateBy.aggregationType.toLocaleLowerCase()}(${aggregationColumn})`;

    /*
     * The time bucket follows the reader's calendar when the request
     * carries their zone (AggregateBy.timezone, for a day and longer), so
     * a day chart files each day's total under its own day (#7277).
     */
    selectStatement
      .append(`${aggregationExpression} as ${aggregationColumn}, `)
      .append(
        AggregateUtil.buildBucketTimestampSelectStatement(
          aggregationInterval,
          aggregationTimestampColumn,
          aggregateBy.timezone,
        ),
      );

    const columns: Array<string> = [
      aggregateBy.aggregateColumnName.toString(),
      aggregateBy.aggregationTimestampColumnName.toString(),
    ];

    if (aggregateBy.groupBy && Object.keys(aggregateBy.groupBy).length > 0) {
      const groupByStatement: Statement = this.toGroupByStatement(
        aggregateBy.groupBy,
      );
      selectStatement.append(SQL`, `).append(groupByStatement);

      // add to columns.
      for (const key in aggregateBy.groupBy) {
        columns.push(key);
      }
    }

    return {
      columns: columns,
      statement: selectStatement,
    };
  }

  public getColumnTypesStatement(columnName: string): string {
    return `SELECT type FROM system.columns WHERE table = '${
      this.model.tableName
    }' AND database = '${
      this.database.getDatasourceOptions().database
    }' AND name = '${columnName}'`;
  }

  @CaptureSpan()
  public async toRenameColumnStatement(
    oldColumnName: string,
    newColumnName: string,
  ): Promise<Statement> {
    const statement: string = `ALTER TABLE ${
      this.database.getDatasourceOptions().database
    }.${getStorageTableName(
      this.model.tableName,
    )} RENAME COLUMN IF EXISTS ${oldColumnName} TO ${newColumnName}`;

    return SQL`${statement}`;
  }

  public toColumnsCreateStatement(
    tableColumns: Array<AnalyticsTableColumn>,
  ): Statement {
    const columns: Statement = new Statement();

    for (let i: number = 0; i < tableColumns.length; i++) {
      const column: AnalyticsTableColumn = tableColumns[i]!;

      if (i !== 0) {
        columns.append(SQL`, `);
      }

      /*
       * special case - ClickHouse does not support using an a query parameter
       * to specify the column name when creating the table
       */
      const keyStatement: string = column.key;

      columns
        .append(keyStatement)
        .append(SQL` `)
        .append(this.toFullColumnType(column))
        .append(StatementGenerator.toDefaultExpressionClause(column));

      // Append CODEC if specified
      if (column.codec) {
        columns.append(
          ` CODEC(${StatementGenerator.buildCodecString(column.codec)})`,
        );
      }
    }

    // Append skip indexes after column definitions, every one of each column.
    for (const col of tableColumns) {
      for (const index of col.getSkipIndexes()) {
        columns.append(
          `, INDEX ${StatementGenerator.toSkipIndexDefinition(col, index)}`,
        );
      }
    }

    // Append projections after indexes
    if (this.model.projections && this.model.projections.length > 0) {
      for (const projection of this.model.projections) {
        columns.append(`, PROJECTION ${projection.name} (${projection.query})`);
      }
    }

    return columns;
  }

  public toTableColumnType(
    clickhouseType: string,
  ): TableColumnType | undefined {
    return {
      String: TableColumnType.Text,
      Int32: TableColumnType.Number,
      Int64: TableColumnType.BigNumber,
      Int128: TableColumnType.LongNumber,
      UInt64: TableColumnType.UInt64,
      Float32: TableColumnType.Decimal,
      Float64: TableColumnType.Decimal,
      DateTime: TableColumnType.Date,
      "DateTime64(9)": TableColumnType.DateTime64,
      "Array(String)": TableColumnType.ArrayText,
      "Array(Int32)": TableColumnType.ArrayNumber,
      "Array(Int64)": TableColumnType.ArrayBigNumber,
      "Array(Float64)": TableColumnType.ArrayDecimal,
      "Map(String, String)": TableColumnType.MapStringString,
      JSON: TableColumnType.JSON, //JSONArray is also JSON
      Bool: TableColumnType.Boolean,
    }[clickhouseType];
  }

  /**
   * ClickHouse type fragment for a column. The full column object is
   * passed in (not just the type) because parameterized types like
   * `AggregateFunction(...)` need to read additional fields off the
   * column. Scalar types ignore the rest of the column.
   */
  public toColumnType(column: AnalyticsTableColumn): Statement {
    const simpleAggregateFunction: string | undefined =
      column.simpleAggregateFunction;

    if (simpleAggregateFunction !== undefined) {
      if (column.type === TableColumnType.AggregateFunction) {
        throw new BadDataException(
          `Column ${column.key} cannot declare both AggregateFunction and SimpleAggregateFunction.`,
        );
      }

      /*
       * The function name is emitted as raw ClickHouse DDL, so accept only a
       * plain function identifier. Besides catching accidental whitespace /
       * empty definitions, this prevents a model field from injecting another
       * type or table clause into generated schema SQL.
       */
      if (
        simpleAggregateFunction.trim() !== simpleAggregateFunction ||
        !SIMPLE_AGGREGATE_FUNCTION_NAME_REGEX.test(simpleAggregateFunction)
      ) {
        throw new BadDataException(
          `Column ${column.key} has invalid simpleAggregateFunction "${simpleAggregateFunction}".`,
        );
      }
    }

    if (column.type === TableColumnType.AggregateFunction) {
      const def: string | undefined = column.aggregateFunctionDefinition;
      if (!def) {
        throw new BadDataException(
          `Column ${column.key} is AggregateFunction but missing aggregateFunctionDefinition.`,
        );
      }
      return SQL`AggregateFunction(`.append(def).append(SQL`)`);
    }

    const scalarStatement: Statement | undefined = {
      [TableColumnType.Text]: SQL`String`,
      [TableColumnType.ObjectID]: SQL`String`,
      [TableColumnType.Boolean]: SQL`Bool`,
      [TableColumnType.Number]: SQL`Int32`,
      [TableColumnType.Decimal]: SQL`Double`,
      [TableColumnType.IP]: SQL`String`,
      [TableColumnType.Port]: SQL`String`,
      [TableColumnType.Date]: SQL`DateTime`,
      [TableColumnType.DateTime64]: SQL`DateTime64(9)`,
      [TableColumnType.JSON]: SQL`String`, // we use JSON as a string because ClickHouse has really good JSON support for string types
      [TableColumnType.JSONArray]: SQL`String`, // we use JSON as a string because ClickHouse has really good JSON support for string types
      [TableColumnType.ArrayNumber]: SQL`Array(Int32)`,
      [TableColumnType.ArrayBigNumber]: SQL`Array(Int64)`,
      [TableColumnType.ArrayDecimal]: SQL`Array(Float64)`,
      [TableColumnType.ArrayText]: SQL`Array(String)`,
      [TableColumnType.LongNumber]: SQL`Int128`,
      [TableColumnType.BigNumber]: SQL`Int64`,
      [TableColumnType.MapStringString]: SQL`Map(String, String)`,
      [TableColumnType.UInt8]: SQL`UInt8`,
      [TableColumnType.UInt64]: SQL`UInt64`,
    }[column.type];

    if (!scalarStatement) {
      throw new BadDataException(
        `Unknown column type: ${column.type}. Please add support for this column type.`,
      );
    }

    if (simpleAggregateFunction) {
      return SQL`SimpleAggregateFunction(`
        .append(simpleAggregateFunction)
        .append(SQL`, `)
        .append(scalarStatement)
        .append(SQL`)`);
    }

    return scalarStatement;
  }

  private static isAggregateFunctionColumn(
    column: AnalyticsTableColumn,
  ): boolean {
    return (
      column.type === TableColumnType.AggregateFunction ||
      Boolean(column.simpleAggregateFunction)
    );
  }

  // Whether toFullColumnType wraps the column in Nullable(...).
  public static isNullableColumn(column: AnalyticsTableColumn): boolean {
    return !(
      column.required || StatementGenerator.isAggregateFunctionColumn(column)
    );
  }

  /*
   * Whether ClickHouse stores the same for a row that writes null in the
   * column as for one that leaves the column out, which an insert that
   * names its columns once relies on (JsonCompactEachRowBody): true for
   * every column except a Nullable one with a DEFAULT, where a null is NULL
   * and a column left out is its DEFAULT. A null in a column that is not
   * Nullable is its DEFAULT (input_format_null_as_default), even an
   * expression that reads other columns.
   */
  public static isNullSameAsLeftOut(column: AnalyticsTableColumn): boolean {
    return !(
      StatementGenerator.isNullableColumn(column) &&
      column.defaultExpression !== undefined
    );
  }

  /**
   * Full ClickHouse type for a column, including the Nullable and
   * LowCardinality wrappers. Wrapping order matters:
   * `LowCardinality(Nullable(String))` — LowCardinality is the outermost
   * wrapper. AggregateFunction columns are never wrapped (ClickHouse rejects
   * `Nullable(AggregateFunction(...))`, and the engine already handles the
   * empty initial state).
   */
  public toFullColumnType(column: AnalyticsTableColumn): Statement {
    const isAggregateFunction: boolean =
      StatementGenerator.isAggregateFunctionColumn(column);

    let typeStatement: Statement = this.toColumnType(column);

    if (StatementGenerator.isNullableColumn(column)) {
      typeStatement = SQL`Nullable(`.append(typeStatement).append(SQL`)`);
    }

    if (column.isLowCardinality && !isAggregateFunction) {
      typeStatement = SQL`LowCardinality(`.append(typeStatement).append(SQL`)`);
    }

    return typeStatement;
  }

  /**
   * Renders a column's codec into the string that goes inside CODEC(...).
   * Accepts a single codec or an ordered pipeline; the pipeline is joined
   * with ", " so [{codec:"DoubleDelta"},{codec:"ZSTD",level:1}] becomes
   * "DoubleDelta, ZSTD(1)".
   */
  public static buildCodecString(codec: ColumnCodecValue): string {
    const specs: Array<ColumnCodecConfig> = Array.isArray(codec)
      ? codec
      : [codec];

    return specs
      .map((spec: ColumnCodecConfig) => {
        return spec.level !== undefined
          ? `${spec.codec}(${spec.level})`
          : spec.codec;
      })
      .join(", ");
  }

  /*
   * ` DEFAULT <expression>` for a column that declares one (see
   * AnalyticsTableColumn.defaultExpression), "" otherwise. It follows the
   * type and comes before CODEC, the order ClickHouse reads a column
   * definition in. Written as raw SQL, like the codec: an expression cannot be
   * a query parameter. It comes from a model, never from input, and an empty
   * one or one carrying a `;` (a second statement) is refused rather than
   * written into the DDL.
   */
  public static toDefaultExpressionClause(
    column: AnalyticsTableColumn,
  ): string {
    const expression: string | undefined = column.defaultExpression;

    if (expression === undefined) {
      return "";
    }

    if (expression.trim().length === 0 || expression.includes(";")) {
      throw new BadDataException(
        `Column ${column.key} has an invalid default expression.`,
      );
    }

    return ` DEFAULT ${expression.trim()}`;
  }

  public toDoesColumnExistStatement(columnName: string): string {
    const statement: string = `SELECT name FROM system.columns WHERE table = '${
      this.model.tableName
    }' AND database = '${this.database.getDatasourceOptions()
      .database!}' AND name = '${columnName}'`;

    logger.debug(`${this.model.tableName} Does Column Exist Statement`);
    logger.debug(statement);

    return statement;
  }

  public toAddColumnStatement(column: AnalyticsTableColumn): Statement {
    // Build column definition without skip index (indexes must be added separately via ADD INDEX)
    const columnDef: Statement = new Statement();

    /*
     * The DEFAULT goes in with the column, in the same statement: rows stored
     * before it read the expression only if the column was added with it.
     */
    columnDef
      .append(column.key)
      .append(SQL` `)
      .append(this.toFullColumnType(column))
      .append(StatementGenerator.toDefaultExpressionClause(column));

    if (column.codec) {
      columnDef.append(
        ` CODEC(${StatementGenerator.buildCodecString(column.codec)})`,
      );
    }

    /*
     * ON CLUSTER is appended as RAW SQL right after the table reference. The
     * analytics schema is ALWAYS a sharded + replicated cluster (see
     * ClusterConfig: a single node is just a "cluster of one"). A bare
     * `ALTER … ADD COLUMN` reaches only the shard the client is connected to —
     * Keeper replicates within a shard but never across shards — so the column
     * lands on one shard and a later scatter-gather read through the Distributed
     * wrapper hits a shard that lacks it and fails with
     * "Missing columns: '<col>'" (Code 47 UNKNOWN_IDENTIFIER). ON CLUSTER also
     * makes this ADD COLUMN wait for cluster-wide completion, so the separate
     * `ADD INDEX` that addColumnInDatabase issues next never races a column that
     * has not yet propagated to the node the index DDL lands on.
     */
    const statement: Statement = SQL`
            ALTER TABLE ${this.database.getDatasourceOptions().database!}.${getStorageTableName(
              this.model.tableName,
            )}`
      .append(onClusterClause())
      .append(" ADD COLUMN IF NOT EXISTS ")
      .append(columnDef);

    logger.debug(`${this.model.tableName} Add Column Statement`);
    logger.debug(statement);

    return statement;
  }

  /*
   * What a column's skip index is built over: the column itself, the column
   * under assumeNotNull() for the index types that refuse a Nullable column,
   * or the expression the index declares (see SkipIndexExpression). Shared by
   * CREATE TABLE and ADD INDEX, so a table created fresh and a table that
   * gained the index on a later boot carry the same definition. `index` is
   * one of the column's indexes (getSkipIndexes); absent, its skipIndex.
   */
  public static toSkipIndexExpression(
    column: AnalyticsTableColumn,
    index?: SkipIndex | undefined,
  ): string {
    const idx: SkipIndex | undefined = index || column.skipIndex;

    if (!idx) {
      throw new BadDataException(`Column ${column.key} has no skip index.`);
    }

    if (
      idx.expression === SkipIndexExpression.MapValues ||
      idx.expression === SkipIndexExpression.MapKeys
    ) {
      if (column.type !== TableColumnType.MapStringString) {
        throw new BadDataException(
          `Skip index ${idx.name} is built over ${idx.expression}(), but column ${column.key} is not a Map(String, String).`,
        );
      }

      return `${idx.expression}(${column.key})`;
    }

    if (idx.expression !== undefined) {
      throw new BadDataException(
        `Skip index ${idx.name} declares an unknown expression.`,
      );
    }

    /*
     * tokenbf_v1 and ngrambf_v1 indexes do not support Nullable columns in
     * ClickHouse. Wrap with assumeNotNull() for Nullable (non-required)
     * columns.
     */
    const needsAssumeNotNull: boolean =
      !column.required &&
      (idx.type === SkipIndexType.TokenBF ||
        idx.type === SkipIndexType.NgramBF);

    return needsAssumeNotNull ? `assumeNotNull(${column.key})` : column.key;
  }

  /*
   * `<name> <expression> TYPE <type>(<params>) GRANULARITY <n>` - what
   * follows `INDEX` in CREATE TABLE and `ADD INDEX IF NOT EXISTS` in ALTER.
   */
  public static toSkipIndexDefinition(
    column: AnalyticsTableColumn,
    index?: SkipIndex | undefined,
  ): string {
    const idx: SkipIndex | undefined = index || column.skipIndex;

    if (!idx) {
      throw new BadDataException(`Column ${column.key} has no skip index.`);
    }

    const paramsStr: string =
      idx.params && idx.params.length > 0 ? `(${idx.params.join(", ")})` : "";

    return `${idx.name} ${StatementGenerator.toSkipIndexExpression(column, idx)} TYPE ${idx.type}${paramsStr} GRANULARITY ${idx.granularity}`;
  }

  // ADD INDEX for one of the column's indexes; absent, its skipIndex.
  public toAddSkipIndexStatement(
    column: AnalyticsTableColumn,
    index?: SkipIndex | undefined,
  ): Statement | null {
    const idx: SkipIndex | undefined = index || column.skipIndex;

    if (!idx) {
      return null;
    }

    const indexDefinition: string = StatementGenerator.toSkipIndexDefinition(
      column,
      idx,
    );

    const databaseName: string = this.database.getDatasourceOptions().database!;
    const statement: Statement = new Statement();
    /*
     * ON CLUSTER (raw SQL) so the skip index is added on every shard, matching
     * toAddColumnStatement. A bare ADD INDEX only reaches the connected shard,
     * and if the column it references has not propagated to that node yet it
     * fails with "Missing columns: '<col>'" (Code 47).
     */
    statement.append(
      `ALTER TABLE ${databaseName}.${getStorageTableName(this.model.tableName)}${onClusterClause()} ADD INDEX IF NOT EXISTS ${indexDefinition}`,
    );

    logger.debug(`${this.model.tableName} Add Skip Index Statement`);
    logger.debug(statement);

    return statement;
  }

  public toDropSkipIndexStatement(indexName: string): string {
    const databaseName: string = this.database.getDatasourceOptions().database!;
    const statement: string = `ALTER TABLE ${databaseName}.${getStorageTableName(this.model.tableName)}${onClusterClause()} DROP INDEX IF EXISTS ${indexName}`;

    logger.debug(`${this.model.tableName} Drop Skip Index Statement`);
    logger.debug(statement);

    return statement;
  }

  public toDropColumnStatement(columnName: string): string {
    const statement: string = `ALTER TABLE ${this.database.getDatasourceOptions()
      .database!}.${getStorageTableName(
      this.model.tableName,
    )}${onClusterClause()} DROP COLUMN IF EXISTS ${columnName}`;

    logger.debug(`${this.model.tableName} Drop Column Statement`);
    logger.debug(statement);

    return statement;
  }

  public toTableCreateStatement(): Statement {
    const databaseName: string = this.database.getDatasourceOptions().database!;
    const columnsStatement: Statement = this.toColumnsCreateStatement(
      this.model.tableColumns,
    );

    /*
     * special case - ClickHouse does not support using a query parameter to
     * specify the table name, engine, or ON CLUSTER clause, so these are
     * interpolated as raw SQL (the SQL tag only parameterizes ${{value,type}}
     * objects, not plain string interpolations).
     *
     * In cluster mode this builds the LOCAL storage table
     * (`<tableName>Local` with a Replicated* engine) `ON CLUSTER '<name>'`; the
     * app-facing Distributed table is created separately via
     * toDistributedTableCreateStatement(). In single-node mode it builds the
     * model's own table with its plain engine, exactly as before.
     */
    const tableEngineStatement: string = getStorageEngine(
      this.model.tableEngine,
    );

    const storageTableName: string = getStorageTableName(this.model.tableName);

    const onCluster: string = onClusterClause();

    const partitionKey: string = this.model.partitionKey;

    const statement: Statement = SQL`
            CREATE TABLE IF NOT EXISTS ${databaseName}.${storageTableName}`
      /*
       * ON CLUSTER is appended as RAW SQL — the SQL tag turns every ${..}
       * interpolation into a {pN:Identifier} parameter, which would wrongly
       * quote the whole " ON CLUSTER '<name>'" clause as a single identifier.
       * onCluster is "" in single-node mode, so this is a no-op there.
       */
      .append(onCluster)
      .append(
        SQL`
            (\n`,
      )
      .append(columnsStatement)
      .append(
        SQL`
            )
            ENGINE = `,
      )
      .append(tableEngineStatement).append(`
        PARTITION BY (${partitionKey})
        `).append(SQL`
            PRIMARY KEY (`);

    for (let i: number = 0; i < this.model.primaryKeys.length; i++) {
      const key: string = this.model.primaryKeys[i]!;
      if (i !== 0) {
        statement.append(SQL`, `);
      }
      statement.append(SQL`${key}`);
    }

    statement.append(SQL`)
            ORDER BY (`);

    for (let i: number = 0; i < this.model.sortKeys.length; i++) {
      const key: string = this.model.sortKeys[i]!;
      if (i !== 0) {
        statement.append(SQL`, `);
      }
      statement.append(SQL`${key}`);
    }

    statement.append(SQL`)`);

    // Append TTL if specified
    if (this.model.ttlExpression) {
      statement.append(`\nTTL ${this.model.ttlExpression}`);
    }

    /*
     * Append table-level SETTINGS if specified (e.g. ttl_only_drop_parts = 1
     * so TTL drops whole time-partitions instead of rewriting parts). In
     * cluster mode the non-replicated dedup window is rewritten to its
     * replicated equivalent so insert idempotency survives.
     */
    const tableSettings: string | undefined = adaptTableSettingsForStorage(
      this.model.tableSettings,
    );
    if (tableSettings) {
      statement.append(`\nSETTINGS ${tableSettings}`);
    }

    /* eslint-enable prettier/prettier */

    logger.debug(`${this.model.tableName} Table Create Statement`);
    logger.debug(statement);

    return statement;
  }

  /*
   * The app-facing Distributed table that wraps the model's local storage table.
   * Built with `AS <db>.<local>` so its column layout is copied from — and stays
   * identical to — the local table, and with `CREATE OR REPLACE` so re-running it
   * every boot atomically re-syncs the wrapper after a column is reconciled onto
   * the local table (the Distributed table holds no data, so the replace is cheap
   * and lossless). The Distributed engine routes writes by the model's sharding
   * key and scatter-gathers reads across all shards.
   *
   * ifNotExists: `CREATE TABLE IF NOT EXISTS` instead, for a host of the cluster
   * that lacks the table (#12657). It makes the table there and does nothing on
   * the hosts that have it, where `CREATE OR REPLACE` would give each of their
   * copies a new UUID under its in-flight async inserts.
   */
  public toDistributedTableCreateStatement(data?: {
    ifNotExists?: boolean | undefined;
  }): Statement {
    const databaseName: string = this.database.getDatasourceOptions().database!;
    const distributedTableName: string = this.model.tableName;
    const localTableName: string = getStorageTableName(this.model.tableName);
    const onCluster: string = onClusterClause();
    const distributedEngine: string = getDistributedEngine(
      localTableName,
      this.model.shardingKey,
    );
    const create: string = data?.ifNotExists
      ? "CREATE TABLE IF NOT EXISTS"
      : "CREATE OR REPLACE TABLE";

    const statement: Statement = new Statement();
    statement.append(
      `${create} ${databaseName}.${distributedTableName}${onCluster} AS ${databaseName}.${localTableName} ENGINE = ${distributedEngine}`,
    );

    logger.debug(`${this.model.tableName} Distributed Table Create Statement`);
    logger.debug(statement);

    return statement;
  }
}
