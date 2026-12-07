import ClickhouseDatabase from "../Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
  InsertJsonRowsOptions,
} from "./AnalyticsDatabaseService";
import MonitorLog from "../../Models/AnalyticsModels/MonitorLog";
import AggregateBy, {
  AggregateUtil,
} from "../Types/AnalyticsDatabase/AggregateBy";
import CountBy from "../Types/AnalyticsDatabase/CountBy";
import DeleteBy from "../Types/AnalyticsDatabase/DeleteBy";
import ExistsBy from "../Types/AnalyticsDatabase/ExistsBy";
import FindBy from "../Types/AnalyticsDatabase/FindBy";
import FindOneBy from "../Types/AnalyticsDatabase/FindOneBy";
import Select from "../Types/AnalyticsDatabase/Select";
import Sort from "../Types/AnalyticsDatabase/Sort";
import UpdateBy from "../Types/AnalyticsDatabase/UpdateBy";
import logger from "../Utils/Logger";
import MonitorLogUtil from "../Utils/Monitor/MonitorLogUtil";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { FORMER_MONITOR_LOG_TABLE_NAME } from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import AggregatedModel from "../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../Types/BaseDatabase/AggregationType";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import { JSONObject, JSONValue } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";

/*
 * MONITOR LOGS MOVED FROM MonitorLogV3 TO MonitorLogV4 (#12229).
 *
 * MonitorLogV3 is sorted by (projectId, time, monitorId), MonitorLogV4 by
 * (projectId, monitorId, time): the way every read of a monitor's logs
 * narrows (MonitorLog). ClickHouse cannot change a table's sorting key, so
 * the logs are in a new table.
 *
 * Every write goes to MonitorLogV4. Nothing copies the old rows over: they
 * leave MonitorLogV3 when the monitor log retention ends (a day unless an
 * admin set it longer), as they always did. Until then a read takes
 * MonitorLogV3's rows too, so the Logs tab and the monitor's overview show
 * the same logs across the upgrade:
 *
 *   - a list (findBy) reads the page's first `skip + limit` rows from each
 *     table, each read the way a read of one table is (in the list's order,
 *     stopping there), and keeps the page from the two, in that order;
 *   - one row (findOneBy, findOneById) is the first of such a list;
 *   - a count adds the two tables' counts, and exists asks MonitorLogV3
 *     when MonitorLogV4 has none;
 *   - a Count aggregate in time order adds the two tables' counts in each
 *     bucket. Every other aggregate reads MonitorLogV4 alone, as does a
 *     count by group: no MonitorLog column is a number, and nothing the
 *     product shows aggregates monitor logs;
 *   - a delete or an update reaches the rows of both tables.
 *
 * Whether MonitorLogV3 still holds a row a read would show is asked at most
 * once every FORMER_TABLE_CHECK_INTERVAL_MS, and the answer for a table that
 * is not there is no: an install that never had it (every new one) reads
 * MonitorLogV4 alone from its first read, and every install does once the
 * old rows have expired.
 *
 * On Kubernetes the migrate Job, which makes MonitorLogV4, does not hold the
 * servers back. Until it has, a write that finds no MonitorLogV4 goes to
 * MonitorLogV3, and reads read MonitorLogV3 alone, so no check's log is
 * dropped in that window.
 *
 * MonitorLogV3 and all of this go in a later release, once every supported
 * upgrade has passed this one by the longest retention (see the follow-up
 * linked from #12229).
 */

// How MonitorLogV3 is sorted.
export const FORMER_MONITOR_LOG_SORT_KEYS: ReadonlyArray<string> = [
  "projectId",
  "time",
  "monitorId",
];

// How long a "MonitorLogV3 still has rows to show, or not" answer is kept.
export const FORMER_TABLE_CHECK_INTERVAL_MS: number = 5 * 60 * 1000;

// How long writes go to MonitorLogV3 after one found no MonitorLogV4.
export const NO_CURRENT_TABLE_RETRY_INTERVAL_MS: number = 60 * 1000;

/*
 * A monitor log as MonitorLogV3 keeps it: the same columns, access and
 * owner (the @OwnedThrough on MonitorLog), in the former table, sorted the
 * former way.
 */
export class FormerMonitorLog extends MonitorLog {
  public constructor() {
    super();
    this.tableName = FORMER_MONITOR_LOG_TABLE_NAME;
    this.sortKeys = [...FORMER_MONITOR_LOG_SORT_KEYS];
    this.primaryKeys = [...FORMER_MONITOR_LOG_SORT_KEYS];
  }
}

// MonitorLogV3's rows. Not in AnalyticsServices: nothing makes the table.
export class FormerMonitorLogService extends AnalyticsDatabaseService<MonitorLog> {
  public constructor(data: {
    database: ClickhouseDatabase;
    ingestDatabase: ClickhouseDatabase;
  }) {
    super({
      modelType: FormerMonitorLog,
      database: data.database,
      ingestDatabase: data.ingestDatabase,
    });
  }

  protected override async getRetentionDateOnCreate(
    monitorLog: MonitorLog,
  ): Promise<Date | null> {
    return await getMonitorLogRetentionDate(monitorLog);
  }
}

/*
 * As MonitorLogUtil stamps a check's log: the installation's monitor log
 * retention, from the moment the row is written.
 */
async function getMonitorLogRetentionDate(
  monitorLog: MonitorLog,
): Promise<Date | null> {
  if (!monitorLog.createdAt) {
    return null;
  }

  return OneUptimeDate.addRemoveDurationInDays(
    monitorLog.createdAt,
    await MonitorLogUtil.getRetentionDays(),
  );
}

/*
 * Whether ClickHouse refused a statement because `tableName` is not there:
 * UNKNOWN_TABLE (60), whose message names the table - "Table db.X does not
 * exist", or the analyzer's "Unknown table expression identifier 'db.X'".
 * Another table's (a shard's <table>Local counts as the table's own).
 */
const UNKNOWN_TABLE_WORD: RegExp = /\bUNKNOWN_TABLE\b/;

export function isUnknownTableError(
  error: unknown,
  tableName: string,
): boolean {
  const failure: { code?: unknown; type?: unknown; message?: unknown } =
    (error || {}) as { code?: unknown; type?: unknown; message?: unknown };

  const message: string =
    typeof failure.message === "string" ? failure.message : "";

  const isUnknownTable: boolean =
    String(failure.code) === "60" ||
    failure.type === "UNKNOWN_TABLE" ||
    UNKNOWN_TABLE_WORD.test(message);

  return isUnknownTable && message.includes(tableName);
}

// A row's value as a list sorts it, to put rows from both tables in one order.
function toSortableValue(value: unknown): number | string | null {
  if (value === undefined || value === null) {
    return null;
  }

  // MonitorLog's times are written from JavaScript dates: whole milliseconds.
  if (value instanceof Date) {
    return value.getTime();
  }

  if (typeof value === "number") {
    return value;
  }

  if (typeof value === "boolean") {
    return value ? 1 : 0;
  }

  if (value instanceof ObjectID) {
    return value.toString();
  }

  if (typeof value === "object") {
    return JSON.stringify(value);
  }

  return String(value);
}

/*
 * ClickHouse's order for two values of a column: numbers and times by value,
 * text byte by byte (every id is ASCII, where UTF-16 code units order the
 * same), and NULL last both ways (its NULLS LAST default).
 */
function compareSortableValues(
  a: number | string | null,
  b: number | string | null,
  order: SortOrder,
): number {
  if (a === b) {
    return 0;
  }

  if (a === null) {
    return 1;
  }

  if (b === null) {
    return -1;
  }

  const ascending: number = a < b ? -1 : 1;

  return order === SortOrder.Ascending ? ascending : -ascending;
}

// A row read from MonitorLogV3 as a MonitorLog: a caller cannot tell where it came from.
function toMonitorLog(row: MonitorLog): MonitorLog {
  if (!(row instanceof FormerMonitorLog)) {
    return row;
  }

  const monitorLog: MonitorLog = new MonitorLog();

  for (const column of monitorLog.tableColumns) {
    const value: unknown = row.getColumnValue(column.key);

    if (value !== undefined) {
      monitorLog.setColumnValue(column.key, value as JSONValue);
    }
  }

  return monitorLog;
}

function isGroupedBy(groupBy: unknown): boolean {
  return Boolean(
    groupBy && typeof groupBy === "object" && Object.keys(groupBy).length > 0,
  );
}

/*
 * A request of its own for each statement: the base service puts the
 * caller's scope into the query it is handed.
 */
function copyOf<T extends { query: unknown }>(request: T): T {
  return {
    ...request,
    query: { ...(request.query as Record<string, unknown>) },
  } as T;
}

export class Service extends AnalyticsDatabaseService<MonitorLog> {
  private formerService: FormerMonitorLogService | null = null;

  private formerTableState: { hasRows: boolean; checkedAt: number } | null =
    null;

  private formerTableCheck: Promise<boolean> | null = null;

  // When a statement last found no MonitorLogV4; null while it is there.
  private currentTableMissingAt: number | null = null;

  public constructor(clickhouseDatabase?: ClickhouseDatabase | undefined) {
    super({ modelType: MonitorLog, database: clickhouseDatabase });
  }

  protected override async getRetentionDateOnCreate(
    monitorLog: MonitorLog,
  ): Promise<Date | null> {
    return await getMonitorLogRetentionDate(monitorLog);
  }

  // MonitorLogV3's service, on this service's pools (made again if they change).
  public getFormerService(): FormerMonitorLogService {
    if (
      !this.formerService ||
      this.formerService.database !== this.database ||
      this.formerService.ingestDatabase !== this.ingestDatabase
    ) {
      this.formerService = new FormerMonitorLogService({
        database: this.database,
        ingestDatabase: this.ingestDatabase,
      });
    }

    return this.formerService;
  }

  // Forgets what it found of both tables, so the next statement asks again.
  public forgetTableState(): void {
    this.formerTableState = null;
    this.formerTableCheck = null;
    this.currentTableMissingAt = null;
  }

  /*
   * Whether reads take MonitorLogV3's rows too: while it holds a row a read
   * would show (one inside its retention). Asked at most once every
   * FORMER_TABLE_CHECK_INTERVAL_MS, once for all the reads waiting on it. A
   * question that fails is answered yes and not kept: the reads then try
   * both tables, and keep MonitorLogV4's rows if MonitorLogV3's fail.
   */
  public async readsFormerTable(): Promise<boolean> {
    const state: { hasRows: boolean; checkedAt: number } | null =
      this.formerTableState;

    if (
      state &&
      OneUptimeDate.getCurrentDate().getTime() - state.checkedAt <
        FORMER_TABLE_CHECK_INTERVAL_MS
    ) {
      return state.hasRows;
    }

    if (!this.formerTableCheck) {
      const check: Promise<boolean> = this.askWhetherFormerTableHasRows();
      const settled: () => void = (): void => {
        if (this.formerTableCheck === check) {
          this.formerTableCheck = null;
        }
      };

      this.formerTableCheck = check;
      check.then(settled, settled);
    }

    return await this.formerTableCheck;
  }

  // Never rejects: a question that fails is answered yes.
  private async askWhetherFormerTableHasRows(): Promise<boolean> {
    try {
      const hasRows: boolean = await this.getFormerService().existsBy({
        query: {},
        props: { isRoot: true },
      });

      this.keepFormerTableState(hasRows);

      return hasRows;
    } catch (error) {
      if (isUnknownTableError(error, FORMER_MONITOR_LOG_TABLE_NAME)) {
        this.keepFormerTableState(false);

        return false;
      }

      logger.warn(
        `MonitorLogService: could not tell whether ${FORMER_MONITOR_LOG_TABLE_NAME} still has rows; reading it too.`,
      );
      logger.warn(error as Error);

      return true;
    }
  }

  private keepFormerTableState(hasRows: boolean): void {
    this.formerTableState = {
      hasRows: hasRows,
      checkedAt: OneUptimeDate.getCurrentDate().getTime(),
    };
  }

  // Whether a statement found no MonitorLogV4 in the last NO_CURRENT_TABLE_RETRY_INTERVAL_MS.
  private isCurrentTableMissing(): boolean {
    if (this.currentTableMissingAt === null) {
      return false;
    }

    if (
      OneUptimeDate.getCurrentDate().getTime() - this.currentTableMissingAt >=
      NO_CURRENT_TABLE_RETRY_INTERVAL_MS
    ) {
      this.currentTableMissingAt = null;

      return false;
    }

    return true;
  }

  /*
   * Runs `current` against MonitorLogV4; where MonitorLogV4 is not there
   * yet, `former` against MonitorLogV3 instead, and for the next minute
   * runs `former` alone. MonitorLogV3 takes the rows meanwhile, so whether
   * it has rows is asked again.
   */
  private async onCurrentTableOrFormer<T>(
    current: () => Promise<T>,
    former: () => Promise<T>,
  ): Promise<T> {
    if (this.isCurrentTableMissing()) {
      return await former();
    }

    try {
      return await current();
    } catch (error) {
      if (!isUnknownTableError(error, this.model.tableName)) {
        throw error;
      }

      logger.warn(
        `MonitorLogService: ${this.model.tableName} is not there yet (the migrate Job makes it); using ${FORMER_MONITOR_LOG_TABLE_NAME} until it is.`,
      );

      this.currentTableMissingAt = OneUptimeDate.getCurrentDate().getTime();
      this.formerTableState = null;

      return await former();
    }
  }

  /*
   * A read: `both` while MonitorLogV3 has rows to show, `current` (from
   * MonitorLogV4 alone) once it has none, and `former` (from MonitorLogV3
   * alone) while MonitorLogV4 is not there.
   */
  private async readTables<T>(read: {
    current: () => Promise<T>;
    former: () => Promise<T>;
    both: () => Promise<T>;
  }): Promise<T> {
    if (this.isCurrentTableMissing()) {
      return await read.former();
    }

    const readsBoth: boolean = await this.readsFormerTable();

    return await this.onCurrentTableOrFormer(
      readsBoth ? read.both : read.current,
      read.former,
    );
  }

  /*
   * MonitorLogV3's part of a read of both tables: what `read` answers, or
   * `fallback` when it fails - the read then answers from MonitorLogV4
   * alone, with a warning, rather than not at all.
   */
  private async readFormerPart<T>(
    read: () => Promise<T>,
    fallback: T,
  ): Promise<T> {
    try {
      return await read();
    } catch (error) {
      if (isUnknownTableError(error, FORMER_MONITOR_LOG_TABLE_NAME)) {
        this.keepFormerTableState(false);

        return fallback;
      }

      logger.warn(
        `MonitorLogService: reading ${FORMER_MONITOR_LOG_TABLE_NAME} failed; answering from ${this.model.tableName} alone.`,
      );
      logger.warn(error as Error);

      return fallback;
    }
  }

  // A delete's or an update's MonitorLogV3 part, while it holds rows a read would show.
  private async changeFormerTable(change: () => Promise<void>): Promise<void> {
    if (!(await this.readsFormerTable())) {
      return;
    }

    try {
      await change();
    } catch (error) {
      if (isUnknownTableError(error, FORMER_MONITOR_LOG_TABLE_NAME)) {
        this.keepFormerTableState(false);

        return;
      }

      throw error;
    }
  }

  // ---------------------------------------------------------------- writes

  @CaptureSpan()
  public override async insertJsonRows(
    rows: Array<JSONObject>,
    options?: InsertJsonRowsOptions,
  ): Promise<void> {
    await this.onCurrentTableOrFormer(
      (): Promise<void> => {
        return super.insertJsonRows(rows, options);
      },
      (): Promise<void> => {
        return this.getFormerService().insertJsonRows(rows, options);
      },
    );
  }

  @CaptureSpan()
  public override async deleteBy(
    deleteBy: DeleteBy<MonitorLog>,
  ): Promise<void> {
    await this.onCurrentTableOrFormer(
      (): Promise<void> => {
        return super.deleteBy(copyOf(deleteBy));
      },
      async (): Promise<void> => {
        // MonitorLogV3's rows are deleted below.
      },
    );

    await this.changeFormerTable((): Promise<void> => {
      return this.getFormerService().deleteBy(copyOf(deleteBy));
    });
  }

  @CaptureSpan()
  public override async updateBy(
    updateBy: UpdateBy<MonitorLog>,
  ): Promise<void> {
    await this.onCurrentTableOrFormer(
      (): Promise<void> => {
        return super.updateBy(copyOf(updateBy));
      },
      async (): Promise<void> => {
        // MonitorLogV3's rows are updated below.
      },
    );

    await this.changeFormerTable((): Promise<void> => {
      return this.getFormerService().updateBy(copyOf(updateBy));
    });
  }

  // ----------------------------------------------------------------- reads

  @CaptureSpan()
  public override async findBy(
    findBy: FindBy<MonitorLog>,
  ): Promise<Array<MonitorLog>> {
    return await this.readTables({
      current: (): Promise<Array<MonitorLog>> => {
        return super.findBy(copyOf(findBy));
      },
      former: async (): Promise<Array<MonitorLog>> => {
        return (await this.getFormerService().findBy(copyOf(findBy))).map(
          toMonitorLog,
        );
      },
      both: (): Promise<Array<MonitorLog>> => {
        return this.findInBothTables(findBy);
      },
    });
  }

  @CaptureSpan()
  public override async findOneBy(
    findOneBy: FindOneBy<MonitorLog>,
  ): Promise<MonitorLog | null> {
    const found: Array<MonitorLog> = await this.findBy({
      ...findOneBy,
      skip: new PositiveNumber(0),
      limit: new PositiveNumber(1),
    });

    return found[0] || null;
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<MonitorLog>,
  ): Promise<PositiveNumber> {
    return await this.readTables({
      current: (): Promise<PositiveNumber> => {
        return super.countBy(copyOf(countBy));
      },
      former: (): Promise<PositiveNumber> => {
        return this.getFormerService().countBy(copyOf(countBy));
      },
      both: async (): Promise<PositiveNumber> => {
        // A group both tables hold would be counted twice.
        if (isGroupedBy(countBy.groupBy)) {
          return await super.countBy(copyOf(countBy));
        }

        const [current, former]: [PositiveNumber, PositiveNumber] =
          await Promise.all([
            super.countBy(copyOf(countBy)),
            this.readFormerPart((): Promise<PositiveNumber> => {
              return this.getFormerService().countBy(copyOf(countBy));
            }, new PositiveNumber(0)),
          ]);

        return new PositiveNumber(current.toNumber() + former.toNumber());
      },
    });
  }

  @CaptureSpan()
  public override async existsBy(
    existsBy: ExistsBy<MonitorLog>,
  ): Promise<boolean> {
    return await this.readTables({
      current: (): Promise<boolean> => {
        return super.existsBy(copyOf(existsBy));
      },
      former: (): Promise<boolean> => {
        return this.getFormerService().existsBy(copyOf(existsBy));
      },
      both: async (): Promise<boolean> => {
        if (await super.existsBy(copyOf(existsBy))) {
          return true;
        }

        return await this.readFormerPart((): Promise<boolean> => {
          return this.getFormerService().existsBy(copyOf(existsBy));
        }, false);
      },
    });
  }

  @CaptureSpan()
  public override async aggregateBy(
    aggregateBy: AggregateBy<MonitorLog>,
  ): Promise<AggregatedResult> {
    return await this.readTables({
      current: (): Promise<AggregatedResult> => {
        return super.aggregateBy(copyOf(aggregateBy));
      },
      former: (): Promise<AggregatedResult> => {
        return this.getFormerService().aggregateBy(copyOf(aggregateBy));
      },
      both: (): Promise<AggregatedResult> => {
        return this.aggregateBothTables(aggregateBy);
      },
    });
  }

  /*
   * A list's page from both tables. Each is read for the page's first
   * `skip + limit` rows in the list's order, with the columns the order
   * compares, so each read stops where a read of one table stops; the page
   * is then those rows' `skip + limit` first, in that order. Ties are
   * broken by _id, as one table's list breaks them (toPaginationStableSort),
   * so the pages follow on from each other.
   */
  private async findInBothTables(
    findBy: FindBy<MonitorLog>,
  ): Promise<Array<MonitorLog>> {
    const skip: number = Number(findBy.skip);
    const limit: number = Number(findBy.limit);

    /*
     * A page that is not whole rows from a whole offset is read as one
     * table's: LIMIT 0 is nothing, and anything else is refused.
     */
    if (
      !Number.isSafeInteger(skip) ||
      !Number.isSafeInteger(limit) ||
      skip < 0 ||
      limit < 1
    ) {
      return await super.findBy(copyOf(findBy));
    }

    const isGrouped: boolean = isGroupedBy(findBy.groupBy);

    const sort: Sort<MonitorLog> =
      findBy.sort && Object.keys(findBy.sort).length > 0
        ? { ...findBy.sort }
        : ({
            [this.model.defaultSortColumn]: SortOrder.Descending,
          } as Sort<MonitorLog>);

    const order: Array<[string, SortOrder]> = Object.entries(
      sort as Record<string, SortOrder>,
    );

    // A grouped list's rows are its groups, with no _id.
    if (
      !isGrouped &&
      !order.some(([key]: [string, SortOrder]): boolean => {
        return key === "_id";
      })
    ) {
      order.push(["_id", order[order.length - 1]?.[1] ?? SortOrder.Descending]);
    }

    // The columns the order compares, read with the page's and taken out after.
    const select: Record<string, boolean> = {
      ...((findBy.select || {}) as Record<string, boolean>),
    };
    const addedColumns: Array<string> = [];

    if (!isGrouped) {
      for (const [key] of order) {
        if (key !== "_id" && !select[key]) {
          select[key] = true;
          addedColumns.push(key);
        }
      }
    }

    const firstRows: () => FindBy<MonitorLog> = (): FindBy<MonitorLog> => {
      return {
        ...copyOf(findBy),
        select: { ...select } as Select<MonitorLog>,
        sort: { ...sort },
        skip: new PositiveNumber(0),
        limit: new PositiveNumber(skip + limit),
      };
    };

    const [current, former]: [Array<MonitorLog>, Array<MonitorLog>] =
      await Promise.all([
        super.findBy(firstRows()),
        this.readFormerPart((): Promise<Array<MonitorLog>> => {
          return this.getFormerService().findBy(firstRows());
        }, []),
      ]);

    let rows: Array<MonitorLog> = [...current, ...former.map(toMonitorLog)];

    // A group both tables hold is one row.
    if (isGrouped) {
      const groupColumns: Array<string> = Object.keys(findBy.groupBy || {});
      const seen: Set<string> = new Set();

      rows = rows.filter((row: MonitorLog): boolean => {
        const group: string = JSON.stringify(
          groupColumns.map((column: string): number | string | null => {
            return toSortableValue(row.getColumnValue(column));
          }),
        );

        if (seen.has(group)) {
          return false;
        }

        seen.add(group);

        return true;
      });
    }

    const keyed: Array<{
      row: MonitorLog;
      values: Array<number | string | null>;
    }> = rows.map((row: MonitorLog) => {
      return {
        row: row,
        values: order.map(([key]: [string, SortOrder]) => {
          return toSortableValue(row.getColumnValue(key));
        }),
      };
    });

    keyed.sort(
      (
        a: { values: Array<number | string | null> },
        b: { values: Array<number | string | null> },
      ): number => {
        for (let i: number = 0; i < order.length; i++) {
          const compared: number = compareSortableValues(
            a.values[i]!,
            b.values[i]!,
            order[i]![1],
          );

          if (compared !== 0) {
            return compared;
          }
        }

        return 0;
      },
    );

    const page: Array<MonitorLog> = keyed
      .slice(skip, skip + limit)
      .map((entry: { row: MonitorLog }): MonitorLog => {
        return entry.row;
      });

    for (const row of page) {
      for (const key of addedColumns) {
        row.setColumnValue(key, undefined as unknown as JSONValue);
      }
    }

    return page;
  }

  /*
   * An aggregate from both tables: a Count in time order, by no group, adds
   * the two tables' counts in each bucket (a whole-window Total is one
   * bucket, at the earlier first time). Each table is read for the first
   * `skip + limit` buckets in that order, so the page's buckets are in both
   * reads. Any other aggregate reads MonitorLogV4 alone.
   */
  private async aggregateBothTables(
    aggregateBy: AggregateBy<MonitorLog>,
  ): Promise<AggregatedResult> {
    const timestampColumn: string = String(
      aggregateBy.aggregationTimestampColumnName,
    );
    const skip: number = Number(aggregateBy.skip);
    // As AnalyticsDatabaseService reads a missing limit.
    const limit: number = aggregateBy.limit ? Number(aggregateBy.limit) : 10;

    const sortKeys: Array<string> = Object.keys(aggregateBy.sort || {});

    const addsUp: boolean =
      aggregateBy.aggregationType === AggregationType.Count &&
      !aggregateBy.topK &&
      !isGroupedBy(aggregateBy.groupBy) &&
      !(
        aggregateBy.groupByAttributeKeys &&
        aggregateBy.groupByAttributeKeys.length > 0
      ) &&
      sortKeys.every((key: string): boolean => {
        return key === timestampColumn;
      }) &&
      Number.isSafeInteger(skip) &&
      Number.isSafeInteger(limit) &&
      skip >= 0 &&
      limit >= 1;

    if (!addsUp) {
      return await super.aggregateBy(copyOf(aggregateBy));
    }

    const direction: SortOrder =
      (aggregateBy.sort as Record<string, SortOrder> | undefined)?.[
        timestampColumn
      ] ?? SortOrder.Descending;

    const isTotal: boolean = AggregateUtil.isTotalAggregation(
      AggregateUtil.getAggregationInterval({
        startDate: aggregateBy.startTimestamp,
        endDate: aggregateBy.endTimestamp,
        aggregationInterval: aggregateBy.aggregationInterval,
      }),
    );

    const firstBuckets: () => AggregateBy<MonitorLog> =
      (): AggregateBy<MonitorLog> => {
        return {
          ...copyOf(aggregateBy),
          sort: { [timestampColumn]: direction } as Sort<MonitorLog>,
          skip: 0,
          limit: skip + limit,
        };
      };

    const [current, former]: [AggregatedResult, AggregatedResult] =
      await Promise.all([
        super.aggregateBy(firstBuckets()),
        this.readFormerPart(
          (): Promise<AggregatedResult> => {
            return this.getFormerService().aggregateBy(firstBuckets());
          },
          { data: [] },
        ),
      ]);

    const buckets: Map<string, AggregatedModel> = new Map();

    for (const bucket of [...current.data, ...former.data]) {
      const at: number = new Date(bucket.timestamp).getTime();
      const key: string = isTotal ? "total" : String(at);
      const existing: AggregatedModel | undefined = buckets.get(key);

      if (!existing) {
        buckets.set(key, { ...bucket });
        continue;
      }

      existing.value =
        (Number(existing.value) || 0) + (Number(bucket.value) || 0);

      if (at < new Date(existing.timestamp).getTime()) {
        existing.timestamp = bucket.timestamp;
      }
    }

    const merged: Array<AggregatedModel> = Array.from(buckets.values()).sort(
      (a: AggregatedModel, b: AggregatedModel): number => {
        const ascending: number =
          new Date(a.timestamp).getTime() - new Date(b.timestamp).getTime();

        return direction === SortOrder.Ascending ? ascending : -ascending;
      },
    );

    const page: Array<AggregatedModel> = merged.slice(skip, skip + limit);

    const result: AggregatedResult = {
      data: page,
      // As one table's: a full page may have had more after it.
      truncated: page.length >= limit,
    };

    const errorMessage: string | undefined =
      current.errorMessage || former.errorMessage;

    if (errorMessage) {
      result.errorMessage = errorMessage;
    }

    return result;
  }
}

export default new Service();
