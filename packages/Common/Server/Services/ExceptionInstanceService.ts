import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  Results,
  WindowCount,
  WindowValueCount,
} from "./AnalyticsDatabaseService";
import ExceptionInstance from "../../Models/AnalyticsModels/ExceptionInstance";
import AggregateBy from "../Types/AnalyticsDatabase/AggregateBy";
import CountBy from "../Types/AnalyticsDatabase/CountBy";
import ExistsBy from "../Types/AnalyticsDatabase/ExistsBy";
import FindBy from "../Types/AnalyticsDatabase/FindBy";
import { OnFind } from "../Types/AnalyticsDatabase/Hooks";
import Query from "../Types/AnalyticsDatabase/Query";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { SQL, Statement } from "../Utils/AnalyticsDatabase/Statement";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import TelemetryRowRetention from "../Utils/Telemetry/TelemetryRowRetention";
import HashedAddressSearch from "../Utils/Telemetry/HashedAddressSearch";
import { HashedAddressSignal } from "../../Types/Telemetry/HashedAddressSearch";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { ResponseJSON } from "@clickhouse/client";
import ModelPermission, {
  CheckReadPermissionType,
} from "../Types/AnalyticsDatabase/ModelPermission";

// The longest exception message a trace's reader takes.
export const TRACE_EXCEPTION_MESSAGE_LENGTH: number = 500;

/*
 * How long the count per fingerprint an incident's or alert's text reads may
 * run. It is read while the incident or alert is being opened, so it never
 * holds a page back for long: one that has not finished by then is stopped,
 * and the record opens without the exceptions it would have named.
 */
export const FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS: number = 15;

// The occurrences of one fingerprint among the rows a query matched.
export interface ExceptionFingerprintCount {
  fingerprint: string;
  count: number;
  // The environment its newest occurrence among them was in, "" for none.
  latestEnvironment: string;
  // When that occurrence was, as ClickHouse writes the time: sorts as text.
  latestTime: string;
}

/*
 * ONE CRASH, COUNTED ONCE (#9923).
 *
 * An iOS crash KSCrash and MetricKit both report arrives twice. Ingest keeps
 * the second report as an occurrence of its own - the evidence it is - under
 * the first one's exception, with duplicateOf naming the first
 * (AppleCrashRegister). Everything that lists or counts occurrences reads
 * the ones that repeat none: the exceptions list and its charts, a
 * session's or an install's crashes, monitors and their baselines, the
 * Overview. A query reads repeats only by asking: by duplicateOf - the
 * repeats of an occurrence - or by an occurrence's own _id.
 *
 * SQL written by hand reads this table around these hooks, so it says the
 * same itself (EXCEPTION_ORIGINALS_SQL, held to by
 * ExceptionRepeatsCountedOnce.test.ts).
 */
export const EXCEPTION_ORIGINALS_SQL: string = "duplicateOf = ''";

export function readsOriginalOccurrences(
  query: Query<ExceptionInstance>,
): Query<ExceptionInstance> {
  if (
    Object.prototype.hasOwnProperty.call(query, "duplicateOf") ||
    Object.prototype.hasOwnProperty.call(query, "_id")
  ) {
    return query;
  }

  return { ...query, duplicateOf: "" };
}

export class ExceptionInstanceService extends AnalyticsDatabaseService<ExceptionInstance> {
  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: ExceptionInstance, database: clickhouseDatabase });
  }

  // A list reads the occurrences that repeat none (readsOriginalOccurrences).
  protected override async onBeforeFind(
    findBy: FindBy<ExceptionInstance>,
  ): Promise<OnFind<ExceptionInstance>> {
    return {
      findBy: { ...findBy, query: readsOriginalOccurrences(findBy.query) },
      carryForward: null,
    };
  }

  // And so does its count, so the two describe the same rows.
  protected override async onBeforeCount(
    countBy: CountBy<ExceptionInstance>,
  ): Promise<CountBy<ExceptionInstance>> {
    return { ...countBy, query: readsOriginalOccurrences(countBy.query) };
  }

  /*
   * A search for an IP address also finds the occurrences whose address an
   * IP Address rule hashed, by the project's token for it (#10418): every
   * read of occurrences takes it (AnalyticsDatabaseService.bindReadQuery) -
   * the exceptions explorer's attribute filters too, which it reads here.
   */
  protected override async bindReadQuery(data: {
    query: Query<ExceptionInstance>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Query<ExceptionInstance>> {
    return await HashedAddressSearch.bindQuery({
      query: data.query,
      props: data.props,
      signal: HashedAddressSignal.Exceptions,
    });
  }

  /*
   * The list's hook (onBeforeFind) narrows no one's read of an occurrence:
   * a read of one by its _id is left as it was, so whoever may read an
   * occurrence - repeat or not - still reads it, and hears that it was
   * written (its live update is decided by the read check and the read
   * scope, as it was before #9923).
   */
  public override getFindHookThatNarrowsNoRead(): (
    findBy: FindBy<ExceptionInstance>,
  ) => Promise<OnFind<ExceptionInstance>> {
    return ExceptionInstanceService.prototype.onBeforeFind;
  }

  /*
   * The reads below go around those hooks to the read permission, so each
   * takes the same rule itself: a rule's preview and an anomaly's baseline
   * count what the monitor counts, and a chart draws what the list shows.
   */
  public override async countPerWindow(data: {
    query: Query<ExceptionInstance>;
    timeColumnName: string;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<WindowCount>> {
    return await super.countPerWindow({
      ...data,
      query: readsOriginalOccurrences(data.query),
    });
  }

  public override async countPerWindowAndValue(data: {
    query: Query<ExceptionInstance>;
    timeColumnName: string;
    valueColumnName: string;
    windowInSeconds: number;
    windowsStartAt?: Date | undefined;
    withVisibleUntil?: boolean | undefined;
    props: DatabaseCommonInteractionProps;
    onRow: (count: WindowValueCount) => void;
  }): Promise<void> {
    return await super.countPerWindowAndValue({
      ...data,
      query: readsOriginalOccurrences(data.query),
    });
  }

  public override async countPerValueInWindows(data: {
    query: Query<ExceptionInstance>;
    valueColumnName: string;
    timeColumnName: string;
    windows: Array<{ startsAt: Date; endsAt: Date }>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Map<string, Array<number>>> {
    return await super.countPerValueInWindows({
      ...data,
      query: readsOriginalOccurrences(data.query),
    });
  }

  public override async existsBy(
    existsBy: ExistsBy<ExceptionInstance>,
  ): Promise<boolean> {
    return await super.existsBy({
      ...existsBy,
      query: readsOriginalOccurrences(existsBy.query),
    });
  }

  public override async aggregateBy(
    aggregateBy: AggregateBy<ExceptionInstance>,
  ): Promise<AggregatedResult> {
    return await super.aggregateBy({
      ...aggregateBy,
      query: readsOriginalOccurrences(aggregateBy.query),
    });
  }

  /*
   * Its resource's retention for traces of its span's status, as the
   * traces ingest gives the exceptions it records.
   */
  protected override async getRetentionDateOnCreate(
    exception: ExceptionInstance,
  ): Promise<Date | null> {
    return await TelemetryRowRetention.getRetentionDate({
      row: exception,
      pillar: "traces",
      bucketKey: exception.spanStatusCode,
    });
  }

  /*
   * The exceptions a few traces recorded, for the security events that
   * happened in them: which span threw, what (type, the start of its
   * message) and the fingerprint its exception group is found by - with the
   * service it was recorded under, which the group is unique within. One
   * project's, a bounded window's, the first `limitPerTrace` of a trace.
   */
  @CaptureSpan()
  public async findExceptionsOfTraces(data: {
    projectId: ObjectID;
    traceIds: Array<string>;
    after: Date;
    before: Date;
    limitPerTrace: number;
    limit: number;
  }): Promise<Array<JSONObject>> {
    if (data.traceIds.length === 0) {
      return [];
    }

    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = SQL`SELECT traceId, spanId, fingerprint, exceptionType, primaryEntityId, substring(message, 1, ${{
      type: TableColumnType.Number,
      value: TRACE_EXCEPTION_MESSAGE_LENGTH,
    }}) AS message, time FROM `;
    statement.append(`${databaseName}.${this.model.tableName}`);
    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: data.after,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: data.before,
      }} AND traceId IN (${{
        type: TableColumnType.Text,
        value: new Includes(data.traceIds),
      }}) AND retentionDate >= now() AND `,
    );
    // One crash, counted once (readsOriginalOccurrences).
    statement.append(EXCEPTION_ORIGINALS_SQL);
    statement.append(
      SQL` ORDER BY traceId ASC, time ASC LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.trunc(data.limitPerTrace)),
      }} BY traceId LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.trunc(data.limit)),
      }}`,
    );
    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    const result: Results = await this.executeQuery(statement);
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();

    return (response.data || []) as Array<JSONObject>;
  }

  /*
   * The fingerprints the occurrences a query matches carry, each with how
   * many of them carry it and the environment of its newest one: the
   * `limit` most frequent, the most first, ties by fingerprint. What an
   * Exceptions monitor's incident or alert names its exceptions from
   * (ExceptionMonitorTemplateExceptions), read with the very query the
   * monitor counted with.
   *
   * Read as countBy reads its query - its count hook, so the occurrences
   * that repeat none (readsOriginalOccurrences), its binding, then the read
   * permission - so it counts among exactly the rows a count of the same
   * query does. Bounded by FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS.
   */
  @CaptureSpan()
  public async countPerFingerprint(data: {
    query: Query<ExceptionInstance>;
    limit: number;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<ExceptionFingerprintCount>> {
    let countBy: CountBy<ExceptionInstance> = {
      query: data.query,
      props: data.props,
      skip: 0,
      limit: 1,
    };

    if (!countBy.props?.ignoreHooks) {
      countBy = await this.onBeforeCount(countBy);
    }

    const permission: CheckReadPermissionType<ExceptionInstance> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        await this.bindReadQueryOf(countBy.query, countBy.props),
        null,
        countBy.props,
      );

    const result: Results = await this.executeQuery(
      this.toCountPerFingerprintStatement({
        query: permission.query,
        limit: data.limit,
      }),
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();

    const counts: Array<ExceptionFingerprintCount> = [];

    for (const row of response.data || []) {
      const fingerprint: string =
        typeof row["fingerprint"] === "string" ? row["fingerprint"] : "";
      // A UInt64 arrives as a JSON string or a number (see countBy).
      const count: number = Number(row["occurrenceCount"]);

      if (!fingerprint || !Number.isFinite(count)) {
        continue;
      }

      counts.push({
        fingerprint,
        count,
        latestEnvironment:
          typeof row["latestEnvironment"] === "string"
            ? row["latestEnvironment"]
            : "",
        latestTime:
          typeof row["latestTime"] === "string" ? row["latestTime"] : "",
      });
    }

    return counts;
  }

  /*
   * How many occurrences a query matches per fingerprint: every fingerprint
   * among them, "" for those that carry none. An Exceptions monitor reads
   * its window this way, once a check (#12264): what it counts adds up the
   * fingerprints of the exceptions it does not leave out, and the new and
   * regressed exceptions of an entity filter are those fingerprints' groups
   * (ExceptionMonitorExclusion). Read as countBy reads its query - its count
   * hook, its binding, then the read permission - so the counts add up to
   * what a count of the same query counts, and handed on as they arrive.
   * A read the time limit stops fails (QueryTimeoutException): ClickHouse
   * answers a grouped read it breaks off with an empty or cut-off body,
   * never with counts to trust.
   */
  @CaptureSpan()
  public async countByFingerprint(data: {
    query: Query<ExceptionInstance>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Map<string, number>> {
    let countBy: CountBy<ExceptionInstance> = {
      query: data.query,
      props: data.props,
      skip: 0,
      limit: 1,
    };

    if (!countBy.props?.ignoreHooks) {
      countBy = await this.onBeforeCount(countBy);
    }

    const permission: CheckReadPermissionType<ExceptionInstance> =
      await ModelPermission.checkReadPermission(
        this.modelType,
        await this.bindReadQueryOf(countBy.query, countBy.props),
        null,
        countBy.props,
      );

    const counts: Map<string, number> = new Map<string, number>();

    await this.readRowsAsTheyArrive({
      statement: this.toCountByFingerprintStatement(permission.query),
      onRow: (row: JSONObject): void => {
        // A UInt64 arrives as a JSON string or a number (see countBy).
        const count: number = Number(row["occurrenceCount"]);

        if (!Number.isFinite(count)) {
          return;
        }

        const fingerprint: string =
          typeof row["fingerprint"] === "string" ? row["fingerprint"] : "";

        counts.set(fingerprint, (counts.get(fingerprint) || 0) + count);
      },
    });

    return counts;
  }

  // The statement of countByFingerprint, its count named apart from every column.
  public toCountByFingerprintStatement(
    query: Query<ExceptionInstance>,
  ): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = new Statement();

    statement.append("SELECT fingerprint, count() AS occurrenceCount");
    statement
      .append(SQL` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `)
      .append(this.statementGenerator.toWhereStatement(query))
      .append(this.getReadFilter())
      .append(" GROUP BY fingerprint")
      .append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));

    return statement;
  }

  /*
   * The statement of countPerFingerprint. Its aggregates are named apart from
   * every column, so the query's own filters - on `environment` too - read
   * the columns.
   */
  public toCountPerFingerprintStatement(data: {
    query: Query<ExceptionInstance>;
    limit: number;
  }): Statement {
    if (!this.database) {
      this.useDefaultDatabase();
    }

    const databaseName: string =
      this.database!.getDatasourceOptions().database!;

    const statement: Statement = new Statement();

    statement.append(
      "SELECT fingerprint, count() AS occurrenceCount, argMax(environment, time) AS latestEnvironment, toString(max(time)) AS latestTime",
    );
    statement
      .append(SQL` FROM ${databaseName}.${this.model.tableName} WHERE TRUE `)
      .append(this.statementGenerator.toWhereStatement(data.query))
      .append(this.getReadFilter())
      .append(" GROUP BY fingerprint")
      .append(" ORDER BY occurrenceCount DESC, fingerprint ASC")
      .append(
        SQL` LIMIT ${{
          type: TableColumnType.Number,
          value: Math.max(1, Math.trunc(data.limit)),
        }}`,
      )
      .append(
        getQuerySettings({
          maxExecutionTimeInSeconds: FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS,
          timeoutOverflowMode: "throw",
        }),
      );

    return statement;
  }
}

export default new ExceptionInstanceService();
