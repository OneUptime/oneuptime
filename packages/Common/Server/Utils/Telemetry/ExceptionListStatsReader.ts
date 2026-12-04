import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  clampExceptionTrendBucket,
  emptyExceptionTrend,
  ExceptionListStats,
  ExceptionListStatsItem,
  getExceptionTrendBucketSizeInSeconds,
  MAX_EXCEPTION_LIST_STATS_IDS,
} from "../../../Types/Telemetry/ExceptionListStats";
import {
  DbJSONResponse,
  Results,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../Services/TelemetryExceptionService";
import QueryHelper from "../../Types/Database/QueryHelper";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import logger from "../Logger";
import {
  buildHoldsScrubPlaceholderSql,
  buildHoldsSharedScrubPlaceholderSql,
  buildIsScrubPseudonymSql,
} from "./ScrubPlaceholderSql";
import TelemetryReadAccess from "./TelemetryReadAccess";
import TelemetryReadScopeUtil, {
  TelemetryServiceFilter,
} from "./TelemetryReadScope";

/*
 * THE NUMBERS BESIDE EACH ROW OF THE EXCEPTIONS LIST, FOR ONE PAGE.
 *
 * Asked for the exceptions on the page and the range the list shows, it
 * answers, per exception, how many distinct users its occurrences in the
 * range happened to and how many occurrences fell in each slice of the range
 * (Common/Types/Telemetry/ExceptionListStats).
 *
 * Read as the person asking: the exceptions through their permissions (one
 * they may not read is not answered for), then the occurrences in ClickHouse
 * with their telemetry read scope applied, and only for those exceptions'
 * fingerprints - never the whole project's. One GROUP BY read over the same
 * narrow slice the list's chart reads answers both numbers (#12273).
 */

const TABLE_NAME: string = AnalyticsTableName.ExceptionInstance;

/*
 * How ClickHouse refuses a read that names a column its table lacks:
 * UNKNOWN_IDENTIFIER from either analyzer, NO_SUCH_COLUMN_IN_TABLE and
 * NOT_FOUND_COLUMN_IN_BLOCK where a table's parts or a shard's answer lack
 * it (as MonitorStepColumnReads reads them). Read from the client's error,
 * which names the code as a string.
 */
const MISSING_COLUMN_ERROR_CODES: Set<string> = new Set(["47", "16", "10"]);

const MISSING_COLUMN_ERROR_TYPES: Array<string> = [
  "UNKNOWN_IDENTIFIER",
  "NO_SUCH_COLUMN_IN_TABLE",
  "NOT_FOUND_COLUMN_IN_BLOCK",
];

export interface ExceptionListStatsQuery {
  projectId: ObjectID;
  /*
   * The fingerprints read, and beside each the exception it counts for: its
   * own, or the one it was merged into. The read groups by that exception,
   * so a user who met two merged exceptions counts once.
   */
  fingerprints: Array<string>;
  groupIds: Array<string>;
  startTime: Date;
  endTime: Date;
  bucketSizeInSeconds: number;
  serviceFilter: TelemetryServiceFilter;
}

interface TrendRow {
  groupId: string;
  bucket: number;
  count: number;
}

interface AffectedUsersRow {
  groupId: string;
  users: number;
  hiddenUsers: number;
  hiddenUserOccurrences: number;
}

// What the read answers: the trend, and the users - null when unknown.
interface StatsRows {
  trend: Array<TrendRow>;
  users: Array<AffectedUsersRow> | null;
}

function toNumber(value: unknown): number {
  const parsed: number =
    typeof value === "number"
      ? value
      : typeof value === "string"
        ? Number(value)
        : NaN;

  return Number.isFinite(parsed) ? parsed : NaN;
}

export default class ExceptionListStatsReader {
  /*
   * The range a request may ask about: two real times, the end after the
   * start. The list never sends anything else.
   */
  public static checkRange(startTime: Date, endTime: Date): void {
    if (
      !(startTime instanceof Date) ||
      !(endTime instanceof Date) ||
      Number.isNaN(startTime.getTime()) ||
      Number.isNaN(endTime.getTime())
    ) {
      throw new BadDataException("A start and an end time are required");
    }

    if (endTime.getTime() <= startTime.getTime()) {
      throw new BadDataException("The end time must be after the start time");
    }
  }

  // Shared by every read: the project, the range, the fingerprints, the scope.
  private static appendWhere(
    statement: Statement,
    query: ExceptionListStatsQuery,
  ): void {
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: query.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: query.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: query.endTime,
      }} AND fingerprint IN (${{
        type: TableColumnType.Text,
        value: new Includes(query.fingerprints),
      }})`,
    );

    /*
     * Rows past their retention stay on disk until the midnight after it
     * (RetentionTtl): the chart above the list leaves them out the same
     * way.
     */
    statement.append(" AND retentionDate >= now()");

    // One crash, counted once (ExceptionInstanceService, #9923).
    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);

    TelemetryReadScopeUtil.appendServiceFilter(statement, query.serviceFilter);
  }

  // The exception an occurrence counts for, from its fingerprint.
  private static groupColumn(query: ExceptionListStatsQuery): Statement {
    return SQL`transform(fingerprint, ${{
      type: TableColumnType.Text,
      value: new Includes(query.fingerprints),
    }}, ${{
      type: TableColumnType.Text,
      value: new Includes(query.groupIds),
    }}, '') AS grp`;
  }

  /*
   * The slice an occurrence falls in, counted from the range's own start, so
   * slice 0 is its first EXCEPTION_TREND_BUCKET_COUNT-th.
   */
  private static bucketColumn(query: ExceptionListStatsQuery): Statement {
    return SQL`intDiv(toInt64(toUnixTimestamp(time)) - ${{
      type: TableColumnType.BigNumber,
      value: Math.floor(query.startTime.getTime() / 1000),
    }}, ${{
      type: TableColumnType.Number,
      value: query.bucketSizeInSeconds,
    }})`;
  }

  /*
   * THE READ: per exception, its occurrences in each slice and its distinct
   * users, from one pass over its occurrences (#12273). The two were read
   * apart before, each pass reading every row of the range again, since no
   * index narrows a page's fingerprints to fewer.
   *
   * trend is sumMap's answer: the slices that hold occurrences and, in the
   * same order, how many each holds - every occurrence, whether it names a
   * user or not.
   *
   * The users are counted from the occurrences that name one: an exception
   * none of whose occurrences names one counts nobody rather than one
   * "empty" user. That is each count's own condition, not the read's, as
   * the trend counts the others. The user id is read as stored, after the
   * project's scrub rules, so it may be what a rule left (#10435). That is
   * never counted as a user:
   *
   *   - users: the ids no rule touched;
   *   - hiddenUsers: the ids a Hash rule left - one token per user, so each
   *     is still counted once, as a user nobody can name;
   *   - hiddenUserOccurrences: the occurrences whose id Redact or Mask left.
   *     "[REDACTED]" is everybody a rule hid, so they are counted as
   *     occurrences, never as one user - which is what every exception of
   *     such a project read before: "1 user".
   *
   * Asked of each stored id, so the occurrences stored before this are read
   * the same.
   */
  public static buildStatsStatement(query: ExceptionListStatsQuery): Statement {
    const statement: Statement = SQL`SELECT `;
    statement.append(ExceptionListStatsReader.groupColumn(query));
    statement.append(", sumMap([");
    statement.append(ExceptionListStatsReader.bucketColumn(query));
    statement.append(
      "], [toUInt64(1)]) AS trend, uniqIf(userId, userId != '' AND NOT ",
    );
    statement.append(buildHoldsScrubPlaceholderSql("userId"));
    statement.append(") AS users, uniqIf(userId, userId != '' AND ");
    statement.append(buildIsScrubPseudonymSql("userId"));
    statement.append(") AS hiddenUsers, countIf(userId != '' AND ");
    statement.append(buildHoldsSharedScrubPlaceholderSql("userId"));
    statement.append(SQL`) AS hiddenUserOccurrences FROM ${TABLE_NAME}`);

    ExceptionListStatsReader.appendWhere(statement, query);

    statement.append(" GROUP BY grp");
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  /*
   * The trend alone, one row per exception and slice: what is read when the
   * table cannot count users (readStats).
   */
  public static buildTrendStatement(query: ExceptionListStatsQuery): Statement {
    const statement: Statement = SQL`SELECT `;
    statement.append(ExceptionListStatsReader.groupColumn(query));
    statement.append(", ");
    statement.append(ExceptionListStatsReader.bucketColumn(query));
    statement.append(SQL` AS bucket, count() AS cnt FROM ${TABLE_NAME}`);

    ExceptionListStatsReader.appendWhere(statement, query);

    statement.append(" GROUP BY grp, bucket");
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  /*
   * Whether ClickHouse refused a read because the table has no userId
   * column yet. Only that: a stop at the time limit, or a refusal of
   * anything else, is the read's own failure.
   */
  public static isUserIdColumnMissing(error: unknown): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    const code: string = String((error as { code?: unknown }).code ?? "");
    const type: string = String((error as { type?: unknown }).type ?? "");
    const message: string = String(
      (error as { message?: unknown }).message ?? "",
    );

    const refusesAColumn: boolean =
      MISSING_COLUMN_ERROR_CODES.has(code) ||
      MISSING_COLUMN_ERROR_TYPES.includes(type) ||
      MISSING_COLUMN_ERROR_TYPES.some((errorType: string): boolean => {
        return message.includes(`(${errorType})`);
      });

    return refusesAColumn && message.includes("userId");
  }

  /*
   * The trend and the users, from the one read. A table that has not
   * gained the userId column yet refuses it - the column comes with a
   * schema sync, and a new release's pods can read before the sync ran - so
   * the trend is read alone then and the users are unknown: the list keeps
   * its charts. Any other failure fails the answer, as a failing trend read
   * always did; a read stopped at its time limit is not sent again.
   */
  private static async readStats(
    query: ExceptionListStatsQuery,
  ): Promise<StatsRows> {
    let rows: Array<JSONObject>;

    try {
      rows = await ExceptionListStatsReader.readRows(
        ExceptionListStatsReader.buildStatsStatement(query),
      );
    } catch (error) {
      if (!ExceptionListStatsReader.isUserIdColumnMissing(error)) {
        throw error;
      }

      logger.warn(
        `Could not count the affected users of the exceptions list, so its trends were read alone: ${
          error instanceof Error ? error.message : String(error)
        }`.slice(0, 2000),
      );

      return {
        trend: ExceptionListStatsReader.toTrendRows(
          await ExceptionListStatsReader.readRows(
            ExceptionListStatsReader.buildTrendStatement(query),
          ),
        ),
        users: null,
      };
    }

    return {
      trend: ExceptionListStatsReader.toStatsTrendRows(rows),
      users: ExceptionListStatsReader.toAffectedUsersRows(rows),
    };
  }

  private static async readRows(
    statement: Statement,
  ): Promise<Array<JSONObject>> {
    const result: Results =
      await ExceptionInstanceService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return response.data || [];
  }

  // One exception's occurrences in one slice; null for anything else.
  private static toTrendRow(
    group: unknown,
    bucket: unknown,
    count: unknown,
  ): TrendRow | null {
    const slice: number = toNumber(bucket);
    const occurrences: number = toNumber(count);

    if (Number.isNaN(slice) || Number.isNaN(occurrences) || occurrences <= 0) {
      return null;
    }

    return {
      groupId: String(group || "").toLowerCase(),
      bucket: slice,
      count: Math.floor(occurrences),
    };
  }

  // The trend read's rows: one per exception and slice.
  public static toTrendRows(rows: Array<JSONObject>): Array<TrendRow> {
    const out: Array<TrendRow> = [];

    for (const row of rows) {
      const trendRow: TrendRow | null = ExceptionListStatsReader.toTrendRow(
        row["grp"],
        row["bucket"],
        row["cnt"],
      );

      if (trendRow) {
        out.push(trendRow);
      }
    }

    return out;
  }

  /*
   * The trend the one read's rows hold: each row's sumMap answer, its slices
   * and their occurrences in the same order ([[0, 5], [3, 1]]: three in
   * slice 0, one in slice 5). A row holding anything else holds no trend.
   */
  public static toStatsTrendRows(rows: Array<JSONObject>): Array<TrendRow> {
    const out: Array<TrendRow> = [];

    for (const row of rows) {
      const trend: unknown = row["trend"];

      if (
        !Array.isArray(trend) ||
        !Array.isArray(trend[0]) ||
        !Array.isArray(trend[1])
      ) {
        continue;
      }

      const buckets: Array<unknown> = trend[0];
      const counts: Array<unknown> = trend[1];

      for (
        let index: number = 0;
        index < Math.min(buckets.length, counts.length);
        index++
      ) {
        const trendRow: TrendRow | null = ExceptionListStatsReader.toTrendRow(
          row["grp"],
          buckets[index],
          counts[index],
        );

        if (trendRow) {
          out.push(trendRow);
        }
      }
    }

    return out;
  }

  public static toAffectedUsersRows(
    rows: Array<JSONObject>,
  ): Array<AffectedUsersRow> {
    const out: Array<AffectedUsersRow> = [];

    // A count the row does not hold, or holds as no count, is none.
    const count: (value: unknown) => number = (value: unknown): number => {
      const parsed: number = toNumber(value);

      return Number.isNaN(parsed) || parsed < 0 ? 0 : Math.floor(parsed);
    };

    for (const row of rows) {
      const users: number = toNumber(row["users"]);

      if (Number.isNaN(users) || users < 0) {
        continue;
      }

      out.push({
        groupId: String(row["grp"] || "").toLowerCase(),
        users: Math.floor(users),
        hiddenUsers: count(row["hiddenUsers"]),
        hiddenUserOccurrences: count(row["hiddenUserOccurrences"]),
      });
    }

    return out;
  }

  /*
   * The exceptions' ids, without repeats and capped at the largest page the
   * list offers. A malformed id is refused: ObjectID accepts any string.
   */
  public static readIds(raw: unknown): Array<ObjectID> {
    if (!Array.isArray(raw)) {
      throw new BadDataException("telemetryExceptionIds must be a list");
    }

    if (raw.length > MAX_EXCEPTION_LIST_STATS_IDS) {
      throw new BadDataException(
        `Ask about at most ${MAX_EXCEPTION_LIST_STATS_IDS} exceptions at once`,
      );
    }

    const seen: Set<string> = new Set<string>();
    const ids: Array<ObjectID> = [];

    for (const value of raw) {
      if (typeof value !== "string" || !ObjectID.isValidUUID(value)) {
        throw new BadDataException("Invalid Telemetry Exception ID");
      }

      if (!seen.has(value.toLowerCase())) {
        seen.add(value.toLowerCase());
        ids.push(new ObjectID(value));
      }
    }

    return ids;
  }

  public static async read(data: {
    telemetryExceptionIds: Array<ObjectID>;
    startTime: Date;
    endTime: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<ExceptionListStats> {
    ExceptionListStatsReader.checkRange(data.startTime, data.endTime);

    if (!data.props.tenantId) {
      throw new BadDataException("Project ID is required");
    }

    const bucketSizeInSeconds: number = getExceptionTrendBucketSizeInSeconds(
      data.startTime,
      data.endTime,
    );

    const answer: ExceptionListStats = {
      items: [],
      bucketSizeInSeconds,
      startTime: data.startTime.toISOString(),
      endTime: data.endTime.toISOString(),
    };

    const requestedIds: Array<ObjectID> = data.telemetryExceptionIds.slice(
      0,
      MAX_EXCEPTION_LIST_STATS_IDS,
    );

    if (requestedIds.length === 0) {
      return answer;
    }

    // As the caller: an exception they may not read is not answered for.
    const exceptions: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: {
          projectId: data.props.tenantId,
          _id: QueryHelper.any(requestedIds),
        } as never,
        select: {
          _id: true,
          fingerprint: true,
          primaryEntityId: true,
        },
        limit: requestedIds.length,
        skip: 0,
        props: data.props,
      });

    const exceptionById: Map<string, TelemetryException> = new Map();
    // Each fingerprint read, and the exception it counts for.
    const groupByFingerprint: Map<string, string> = new Map();
    const entityIds: Array<string> = [];

    for (const exception of exceptions) {
      const id: string = exception.id?.toString().toLowerCase() || "";
      const fingerprint: string = exception.fingerprint || "";

      if (!id || !fingerprint) {
        continue;
      }

      exceptionById.set(id, exception);
      if (!groupByFingerprint.has(fingerprint)) {
        groupByFingerprint.set(fingerprint, id);
      }

      const entityId: string = exception.primaryEntityId?.toString() || "";
      if (entityId && !entityIds.includes(entityId)) {
        entityIds.push(entityId);
      }
    }

    if (exceptionById.size === 0) {
      return answer;
    }

    /*
     * The exceptions merged into these (TelemetryExceptionMerge): their
     * occurrences keep their own fingerprint and count here, so their
     * fingerprints are read for the exception they were merged into. As
     * the caller, as the exceptions themselves were.
     */
    const members: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: {
          projectId: data.props.tenantId,
          mergedIntoTelemetryExceptionId: QueryHelper.any(
            Array.from(exceptionById.keys()),
          ),
        } as never,
        select: {
          fingerprint: true,
          mergedIntoTelemetryExceptionId: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: data.props,
      });

    for (const member of members) {
      const survivorId: string =
        member.mergedIntoTelemetryExceptionId?.toString().toLowerCase() || "";
      const fingerprint: string = member.fingerprint || "";

      if (
        !fingerprint ||
        !exceptionById.has(survivorId) ||
        groupByFingerprint.has(fingerprint)
      ) {
        continue;
      }

      groupByFingerprint.set(fingerprint, survivorId);
    }

    // Their occurrences, within the caller's telemetry read scope.
    const serviceFilter: TelemetryServiceFilter =
      await TelemetryReadAccess.getServiceFilter({
        modelType: ExceptionInstance,
        props: data.props,
        requested: entityIds.length > 0 ? entityIds : undefined,
      });

    const query: ExceptionListStatsQuery = {
      projectId: data.props.tenantId,
      fingerprints: Array.from(groupByFingerprint.keys()),
      groupIds: Array.from(groupByFingerprint.values()),
      startTime: data.startTime,
      endTime: data.endTime,
      bucketSizeInSeconds,
      serviceFilter,
    };

    const stats: StatsRows = await ExceptionListStatsReader.readStats(query);

    const trendById: Map<string, Array<number>> = new Map();
    for (const row of stats.trend) {
      const bucket: number | null = clampExceptionTrendBucket(row.bucket);

      if (bucket === null || !exceptionById.has(row.groupId)) {
        continue;
      }

      const trend: Array<number> =
        trendById.get(row.groupId) || emptyExceptionTrend();
      trend[bucket] = (trend[bucket] || 0) + row.count;
      trendById.set(row.groupId, trend);
    }

    const usersById: Map<string, AffectedUsersRow> = new Map();
    for (const row of stats.users || []) {
      if (exceptionById.has(row.groupId)) {
        usersById.set(row.groupId, row);
      }
    }

    // In the order asked, each exception the caller may read, once.
    const answered: Set<string> = new Set<string>();

    for (const requestedId of requestedIds) {
      const id: string = requestedId.toString().toLowerCase();

      if (!exceptionById.has(id) || answered.has(id)) {
        continue;
      }

      answered.add(id);

      const users: AffectedUsersRow | undefined = usersById.get(id);
      const item: ExceptionListStatsItem = {
        telemetryExceptionId: exceptionById.get(id)!.id!.toString(),
        affectedUsers: stats.users ? users?.users || 0 : null,
        hiddenUsers: users?.hiddenUsers || 0,
        hiddenUserOccurrences: users?.hiddenUserOccurrences || 0,
        trend: trendById.get(id) || emptyExceptionTrend(),
      };

      answer.items.push(item);
    }

    return answer;
  }
}
