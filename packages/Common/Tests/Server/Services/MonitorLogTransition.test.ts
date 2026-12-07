import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import MonitorLog from "../../../Models/AnalyticsModels/MonitorLog";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "../../../Server/Services/AnalyticsDatabaseService";
import {
  FORMER_TABLE_CHECK_INTERVAL_MS,
  FormerMonitorLog,
  NO_CURRENT_TABLE_RETRY_INTERVAL_MS,
  Service as MonitorLogService,
  isUnknownTableError,
} from "../../../Server/Services/MonitorLogService";
import AggregateBy from "../../../Server/Types/AnalyticsDatabase/AggregateBy";
import CountBy from "../../../Server/Types/AnalyticsDatabase/CountBy";
import DeleteBy from "../../../Server/Types/AnalyticsDatabase/DeleteBy";
import ExistsBy from "../../../Server/Types/AnalyticsDatabase/ExistsBy";
import FindBy from "../../../Server/Types/AnalyticsDatabase/FindBy";
import UpdateBy from "../../../Server/Types/AnalyticsDatabase/UpdateBy";
import logger from "../../../Server/Utils/Logger";
import AnalyticsTableName, {
  FORMER_MONITOR_LOG_TABLE_NAME,
} from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * MONITOR LOGS ACROSS THE MOVE TO MonitorLogV4 (#12229).
 *
 * Writes go to MonitorLogV4; until MonitorLogV3's rows expire, a read takes
 * them too. Each table here is a list of rows that the base service's own
 * statements answer from (stubbed, by the table the service reads), so what
 * is checked is what MonitorLogService asks of each table and what it makes
 * of the answers. App's Tests/Telemetry/MonitorLogV4Clickhouse.test.ts reads
 * both tables in a real ClickHouse.
 */

const PROJECT: ObjectID = new ObjectID("aaaaaaaa-0000-4000-8000-000000000001");
const MONITOR: ObjectID = new ObjectID("bbbbbbbb-0000-4000-8000-000000000001");
const OTHER_MONITOR: ObjectID = new ObjectID(
  "bbbbbbbb-0000-4000-8000-000000000002",
);
const ROOT: { isRoot: true } = { isRoot: true };

// On the hour, so a row's minutes before it say which hour's bucket it is in.
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

type Table = "current" | "former";

interface Asked {
  table: Table;
  method: string;
  argument: unknown;
}

let rows: Record<Table, Array<MonitorLog>>;
let asked: Array<Asked>;
let failures: Partial<Record<string, Error>>;
let now: Date;
let service: MonitorLogService;

function tableOf(target: AnalyticsDatabaseService<MonitorLog>): Table {
  return target.model.tableName === FORMER_MONITOR_LOG_TABLE_NAME
    ? "former"
    : "current";
}

// What ClickHouse answers for a table that is not there.
function unknownTable(table: string): Error {
  const error: Error & { code?: string; type?: string } = new Error(
    `Code: 60. DB::Exception: Unknown table expression identifier 'oneuptime.${table}' in scope SELECT 1. (UNKNOWN_TABLE)`,
  );
  error.code = "60";
  error.type = "UNKNOWN_TABLE";
  return error;
}

function failIfAsked(table: Table, method: string): void {
  const failure: Error | undefined = failures[`${table}.${method}`];

  if (failure) {
    throw failure;
  }
}

function idOf(n: number): string {
  return `cccccccc-0000-4000-8000-${String(n).padStart(12, "0")}`;
}

// A row of a monitor's logs, `minutesAgo` minutes before NOW.
function log(
  minutesAgo: number,
  n: number,
  table: Table,
  monitorId: ObjectID = MONITOR,
): MonitorLog {
  const row: MonitorLog =
    table === "former" ? new FormerMonitorLog() : new MonitorLog();

  row._id = new ObjectID(idOf(n));
  row.projectId = PROJECT;
  row.monitorId = monitorId;
  row.time = OneUptimeDate.addRemoveMinutes(NOW, -minutesAgo);
  row.logBody = { minutesAgo: minutesAgo };
  row.retentionDate = OneUptimeDate.addRemoveDays(NOW, 1);

  return row;
}

function textOf(value: unknown): string {
  return value instanceof Date ? value.toISOString() : String(value);
}

// The rows a query's columns pick out (equality on each, as the stubs need).
function matching(table: Table, query: unknown): Array<MonitorLog> {
  return rows[table].filter((row: MonitorLog): boolean => {
    return Object.entries((query || {}) as Record<string, unknown>).every(
      ([key, value]: [string, unknown]): boolean => {
        return (
          value === undefined ||
          textOf(row.getColumnValue(key)) === textOf(value)
        );
      },
    );
  });
}

// What one table answers a find with: its rows in the find's order, then the page.
function answerFind(
  table: Table,
  findBy: FindBy<MonitorLog>,
): Array<MonitorLog> {
  const order: Array<[string, SortOrder]> = Object.entries(
    (findBy.sort || { time: SortOrder.Descending }) as Record<
      string,
      SortOrder
    >,
  );
  const groupColumns: Array<string> = Object.keys(findBy.groupBy || {});

  if (
    groupColumns.length === 0 &&
    !order.some(([key]: [string, SortOrder]) => {
      return key === "_id";
    })
  ) {
    order.push(["_id", order[order.length - 1]![1]]);
  }

  let found: Array<MonitorLog> = matching(table, findBy.query);

  // A grouped find's rows are its groups: one row each, with the group's columns.
  if (groupColumns.length > 0) {
    const groups: Map<string, MonitorLog> = new Map();

    for (const row of found) {
      const key: string = groupColumns
        .map((column: string): string => {
          return textOf(row.getColumnValue(column));
        })
        .join("|");

      if (!groups.has(key)) {
        const group: MonitorLog =
          table === "former" ? new FormerMonitorLog() : new MonitorLog();

        for (const column of groupColumns) {
          group.setColumnValue(column, row.getColumnValue(column) as never);
        }

        groups.set(key, group);
      }
    }

    found = Array.from(groups.values());
  }

  const sorted: Array<MonitorLog> = [...found].sort(
    (a: MonitorLog, b: MonitorLog): number => {
      for (const [key, direction] of order) {
        const left: string = textOf(a.getColumnValue(key));
        const right: string = textOf(b.getColumnValue(key));

        if (left !== right) {
          const ascending: number = left < right ? -1 : 1;
          return direction === SortOrder.Ascending ? ascending : -ascending;
        }
      }
      return 0;
    },
  );

  const skip: number = Number(findBy.skip);
  const limit: number = Number(findBy.limit);

  if (groupColumns.length > 0) {
    return sorted.slice(skip, skip + limit);
  }

  const selected: Array<string> = [
    ...Object.keys(findBy.select || {}).filter((key: string): boolean => {
      return Boolean((findBy.select as Record<string, boolean>)[key]);
    }),
    "_id",
  ];

  return sorted.slice(skip, skip + limit).map((row: MonitorLog) => {
    const copy: MonitorLog =
      table === "former" ? new FormerMonitorLog() : new MonitorLog();

    for (const key of selected) {
      copy.setColumnValue(key, row.getColumnValue(key) as never);
    }

    return copy;
  });
}

// What one table answers a Count with: a bucket an hour (or one for a Total), in the asked order.
function answerAggregate(
  table: Table,
  aggregateBy: AggregateBy<MonitorLog>,
): AggregatedResult {
  const isTotal: boolean =
    aggregateBy.aggregationInterval === AggregationInterval.Total;
  const buckets: Map<number, { timestamp: Date; value: number }> = new Map();

  for (const row of matching(table, aggregateBy.query)) {
    const at: number = row.time!.getTime();
    const key: number = isTotal ? 0 : Math.floor(at / 3600000) * 3600000;
    const bucket: { timestamp: Date; value: number } = buckets.get(key) || {
      timestamp: new Date(isTotal ? at : key),
      value: 0,
    };

    bucket.value += 1;

    if (isTotal && at < bucket.timestamp.getTime()) {
      bucket.timestamp = new Date(at);
    }

    buckets.set(key, bucket);
  }

  const direction: SortOrder =
    (aggregateBy.sort as Record<string, SortOrder> | undefined)?.["time"] ??
    SortOrder.Descending;

  const sorted: Array<{ timestamp: Date; value: number }> = Array.from(
    buckets.values(),
  ).sort(
    (
      a: { timestamp: Date; value: number },
      b: { timestamp: Date; value: number },
    ): number => {
      const ascending: number = a.timestamp.getTime() - b.timestamp.getTime();
      return direction === SortOrder.Ascending ? ascending : -ascending;
    },
  );

  const skip: number = Number(aggregateBy.skip);
  const limit: number = Number(aggregateBy.limit) || 10;
  const data: Array<{ timestamp: Date; value: number }> = sorted.slice(
    skip,
    skip + limit,
  );

  return { data: data, truncated: data.length >= limit };
}

beforeEach(() => {
  rows = { current: [], former: [] };
  asked = [];
  failures = {};
  now = NOW;

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return now;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });

  const prototype: AnalyticsDatabaseService<MonitorLog> =
    AnalyticsDatabaseService.prototype as AnalyticsDatabaseService<MonitorLog>;

  jest.spyOn(prototype, "findBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    findBy: FindBy<MonitorLog>,
  ): Promise<Array<MonitorLog>> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "findBy", argument: findBy });
    failIfAsked(table, "findBy");
    return answerFind(table, findBy);
  });

  jest.spyOn(prototype, "countBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    countBy: CountBy<MonitorLog>,
  ): Promise<PositiveNumber> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "countBy", argument: countBy });
    failIfAsked(table, "countBy");
    return new PositiveNumber(matching(table, countBy.query).length);
  });

  jest.spyOn(prototype, "existsBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    existsBy: ExistsBy<MonitorLog>,
  ): Promise<boolean> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "existsBy", argument: existsBy });
    failIfAsked(table, "existsBy");
    return matching(table, existsBy.query).length > 0;
  });

  jest.spyOn(prototype, "aggregateBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    aggregateBy: AggregateBy<MonitorLog>,
  ): Promise<AggregatedResult> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "aggregateBy", argument: aggregateBy });
    failIfAsked(table, "aggregateBy");
    return answerAggregate(table, aggregateBy);
  });

  jest.spyOn(prototype, "deleteBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    deleteBy: DeleteBy<MonitorLog>,
  ): Promise<void> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "deleteBy", argument: deleteBy });
    failIfAsked(table, "deleteBy");
    const deleted: Array<MonitorLog> = matching(table, deleteBy.query);
    rows[table] = rows[table].filter((row: MonitorLog): boolean => {
      return !deleted.includes(row);
    });
  });

  jest.spyOn(prototype, "updateBy").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    updateBy: UpdateBy<MonitorLog>,
  ): Promise<void> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "updateBy", argument: updateBy });
    failIfAsked(table, "updateBy");
  });

  jest.spyOn(prototype, "insertJsonRows").mockImplementation(async function (
    this: AnalyticsDatabaseService<MonitorLog>,
    inserted: Array<JSONObject>,
  ): Promise<void> {
    const table: Table = tableOf(this);
    asked.push({ table, method: "insertJsonRows", argument: inserted });
    failIfAsked(table, "insertJsonRows");
    for (const json of inserted) {
      rows[table].push(log(0, Number(json["n"]), table));
    }
  });

  service = new MonitorLogService(
    new ClickhouseDatabase({ url: "http://127.0.0.1:1", database: "test" }),
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

function asks(table: Table, method: string): number {
  return asked.filter((entry: Asked): boolean => {
    return entry.table === table && entry.method === method;
  }).length;
}

function argumentsOf(table: Table, method: string): Array<unknown> {
  return asked
    .filter((entry: Asked): boolean => {
      return entry.table === table && entry.method === method;
    })
    .map((entry: Asked): unknown => {
      return entry.argument;
    });
}

// A page of the Logs tab: one monitor, newest first.
function page(skip: number, limit: number): Promise<Array<MonitorLog>> {
  return service.findBy({
    query: { projectId: PROJECT, monitorId: MONITOR },
    select: { logBody: true, time: true },
    sort: { time: SortOrder.Descending },
    skip: new PositiveNumber(skip),
    limit: new PositiveNumber(limit),
    props: ROOT,
  });
}

function minutesAgoOf(list: Array<MonitorLog>): Array<number> {
  return list.map((row: MonitorLog): number => {
    return (row.logBody as { minutesAgo: number }).minutesAgo;
  });
}

function countByHour(
  overrides: Partial<AggregateBy<MonitorLog>> = {},
): AggregateBy<MonitorLog> {
  return {
    aggregateColumnName: "time",
    aggregationType: AggregationType.Count,
    aggregationTimestampColumnName: "time",
    aggregationInterval: AggregationInterval.Hour,
    startTimestamp: OneUptimeDate.addRemoveDays(NOW, -1),
    endTimestamp: NOW,
    query: { monitorId: MONITOR },
    limit: 100,
    skip: 0,
    props: ROOT,
    ...overrides,
  } as AggregateBy<MonitorLog>;
}

function valuesOf(result: AggregatedResult): Array<number> {
  return result.data.map((bucket: { value: number }): number => {
    return bucket.value;
  });
}

describe("the tables", () => {
  test("MonitorLog is kept in MonitorLogV4, sorted by monitor before time; MonitorLogV3 was sorted by time first", () => {
    const current: MonitorLog = new MonitorLog();
    const former: MonitorLog = new FormerMonitorLog();

    expect(AnalyticsTableName.MonitorLog).toBe("MonitorLogV4");
    expect(current.tableName).toBe("MonitorLogV4");
    expect(current.sortKeys).toEqual(["projectId", "monitorId", "time"]);
    expect(current.primaryKeys).toEqual(["projectId", "monitorId", "time"]);

    expect(FORMER_MONITOR_LOG_TABLE_NAME).toBe("MonitorLogV3");
    expect(former.tableName).toBe("MonitorLogV3");
    expect(former.sortKeys).toEqual(["projectId", "time", "monitorId"]);
    expect(former.primaryKeys).toEqual(["projectId", "time", "monitorId"]);

    // A MonitorLog made after a FormerMonitorLog keeps its own table and keys.
    expect(new MonitorLog().tableName).toBe("MonitorLogV4");
    expect(new MonitorLog().sortKeys).toEqual([
      "projectId",
      "monitorId",
      "time",
    ]);
  });

  test("MonitorLogV3's rows are the same records: columns, partitions, expiry, sharding, access and owner", () => {
    const current: MonitorLog = new MonitorLog();
    const former: MonitorLog = new FormerMonitorLog();

    expect(
      former.tableColumns.map((column: { key: string }): string => {
        return column.key;
      }),
    ).toEqual(
      current.tableColumns.map((column: { key: string }): string => {
        return column.key;
      }),
    );
    expect(former.partitionKey).toBe(current.partitionKey);
    expect(former.ttlExpression).toBe(current.ttlExpression);
    expect(former.shardingKey).toBe(current.shardingKey);
    expect(former.tableSettings).toBe(current.tableSettings);
    expect(former.defaultSortColumn).toBe(current.defaultSortColumn);
    expect(former.accessControl).toEqual(current.accessControl);
    expect(former.getColumnAccessControlForAllColumns()).toEqual(
      current.getColumnAccessControlForAllColumns(),
    );

    // Read through its monitor, as a MonitorLog is (@OwnedThrough).
    const ownedThrough: (model: MonitorLog) => unknown = (
      model: MonitorLog,
    ): unknown => {
      return (model as unknown as { ownedThrough?: unknown }).ownedThrough;
    };
    expect(ownedThrough(current)).toBeDefined();
    expect(ownedThrough(former)).toBe(ownedThrough(current));
  });

  test("an UNKNOWN_TABLE refusal is the table's it names, and no other refusal is", () => {
    expect(
      isUnknownTableError(unknownTable("MonitorLogV4"), "MonitorLogV4"),
    ).toBe(true);
    expect(
      isUnknownTableError(unknownTable("MonitorLogV4"), "MonitorLogV3"),
    ).toBe(false);

    // An insert's words for it, and a shard's local table.
    expect(
      isUnknownTableError(
        new Error(
          "Code: 60. DB::Exception: Table oneuptime.MonitorLogV4Local does not exist. (UNKNOWN_TABLE)",
        ),
        "MonitorLogV4",
      ),
    ).toBe(true);
    expect(
      isUnknownTableError(
        new Error(
          "Code: 159. DB::Exception: Timeout exceeded: elapsed 45 seconds, reading MonitorLogV4. (TIMEOUT_EXCEEDED)",
        ),
        "MonitorLogV4",
      ),
    ).toBe(false);
    expect(isUnknownTableError(undefined, "MonitorLogV4")).toBe(false);
  });
});

describe("once MonitorLogV3 has no rows to show, or never was", () => {
  test("a list reads MonitorLogV4 alone, and whether MonitorLogV3 has rows is asked once every few minutes", async () => {
    rows.current = [log(1, 1, "current"), log(2, 2, "current")];

    expect(minutesAgoOf(await page(0, 10))).toEqual([1, 2]);
    expect(minutesAgoOf(await page(0, 10))).toEqual([1, 2]);

    expect(asks("former", "existsBy")).toBe(1);
    expect(asks("former", "findBy")).toBe(0);
    expect(asks("current", "findBy")).toBe(2);

    // The question is asked of every row a read would show, as root.
    expect(argumentsOf("former", "existsBy")[0]).toEqual({
      query: {},
      props: { isRoot: true },
    });

    // Asked again once its answer is older than the interval.
    now = new Date(NOW.getTime() + FORMER_TABLE_CHECK_INTERVAL_MS - 1);
    await page(0, 10);
    expect(asks("former", "existsBy")).toBe(1);

    now = new Date(NOW.getTime() + FORMER_TABLE_CHECK_INTERVAL_MS);
    await page(0, 10);
    expect(asks("former", "existsBy")).toBe(2);
  });

  test("MonitorLogV3 not there, as on every new install: the same, the answer is kept, and nothing is logged", async () => {
    failures["former.existsBy"] = unknownTable("MonitorLogV3");
    rows.current = [log(1, 1, "current")];

    expect(minutesAgoOf(await page(0, 10))).toEqual([1]);
    expect(minutesAgoOf(await page(0, 10))).toEqual([1]);

    expect(asks("former", "existsBy")).toBe(1);
    expect(asks("former", "findBy")).toBe(0);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("many reads at once ask about MonitorLogV3 once between them", async () => {
    rows.current = [log(1, 1, "current")];

    await Promise.all([page(0, 10), page(0, 10), page(0, 10)]);

    expect(asks("former", "existsBy")).toBe(1);
  });

  test("a count, an exists, an aggregate, a delete and an update leave MonitorLogV3 alone", async () => {
    rows.current = [log(1, 1, "current")];

    expect(
      (
        await service.countBy({ query: { monitorId: MONITOR }, props: ROOT })
      ).toNumber(),
    ).toBe(1);
    expect(
      await service.existsBy({ query: { monitorId: MONITOR }, props: ROOT }),
    ).toBe(true);
    expect(valuesOf(await service.aggregateBy(countByHour()))).toEqual([1]);
    await service.deleteBy({ query: { monitorId: MONITOR }, props: ROOT });
    await service.updateBy({
      query: { monitorId: MONITOR },
      data: new MonitorLog(),
      props: ROOT,
    });

    expect(asks("current", "deleteBy")).toBe(1);
    expect(asks("current", "updateBy")).toBe(1);
    for (const method of [
      "findBy",
      "countBy",
      "aggregateBy",
      "deleteBy",
      "updateBy",
    ]) {
      expect(asks("former", method)).toBe(0);
    }
    // Only the question whether it has rows.
    expect(asks("former", "existsBy")).toBe(1);
  });

  test("a check's log is written to MonitorLogV4", async () => {
    await service.insertJsonRows([{ n: 1 }, { n: 2 }]);

    expect(rows.current).toHaveLength(2);
    expect(asks("former", "insertJsonRows")).toBe(0);
  });
});

describe("while MonitorLogV3 still has rows", () => {
  beforeEach(() => {
    // Written since the upgrade: the newest ten.
    for (let i: number = 1; i <= 10; i++) {
      rows.current.push(log(i, i, "current"));
    }
    // Written before it: the ten before them.
    for (let i: number = 11; i <= 20; i++) {
      rows.former.push(log(i, i, "former"));
    }
    // Another monitor's, in both.
    rows.current.push(log(3, 103, "current", OTHER_MONITOR));
    rows.former.push(log(13, 113, "former", OTHER_MONITOR));
  });

  test("the Logs tab pages through both tables' rows, newest first, with no gap and no repeat", async () => {
    for (const size of [1, 3, 7, 10, 25]) {
      const seen: Array<number> = [];

      for (let skip: number = 0; skip < 20; skip += size) {
        seen.push(...minutesAgoOf(await page(skip, size)));
      }

      expect(seen).toEqual(
        Array.from({ length: 20 }, (_: unknown, i: number): number => {
          return i + 1;
        }),
      );
      expect(await page(20, size)).toEqual([]);
    }
  });

  test("each table is read for the page's first skip + limit rows, in the list's order, as one table is", async () => {
    await page(6, 3);

    for (const table of ["current", "former"] as Array<Table>) {
      const read: FindBy<MonitorLog> = argumentsOf(
        table,
        "findBy",
      )[0] as FindBy<MonitorLog>;

      expect(Number(read.skip)).toBe(0);
      expect(Number(read.limit)).toBe(9);
      expect(read.sort).toEqual({ time: SortOrder.Descending });
      expect(read.query).toEqual({ projectId: PROJECT, monitorId: MONITOR });
      expect(read.select).toEqual({ logBody: true, time: true });
    }
  });

  test("rows from MonitorLogV3 come back as MonitorLog, with only the columns the list asked for", async () => {
    const list: Array<MonitorLog> = await service.findBy({
      query: { monitorId: MONITOR },
      select: { logBody: true },
      sort: { time: SortOrder.Descending },
      skip: new PositiveNumber(9),
      limit: new PositiveNumber(2),
      props: ROOT,
    });

    expect(minutesAgoOf(list)).toEqual([10, 11]);

    for (const row of list) {
      expect(row).toBeInstanceOf(MonitorLog);
      expect(row).not.toBeInstanceOf(FormerMonitorLog);
      // Read to put the rows in order, and taken out again.
      expect(row.time).toBeUndefined();
      expect(row.toJSON()["time"]).toBeUndefined();
      expect(row._id).toBeDefined();
    }

    // The order's column was read from both tables.
    for (const table of ["current", "former"] as Array<Table>) {
      expect(
        (argumentsOf(table, "findBy")[0] as FindBy<MonitorLog>).select,
      ).toEqual({ logBody: true, time: true });
    }
  });

  test("a list with no sort is newest first, as one table's is", async () => {
    const list: Array<MonitorLog> = await service.findBy({
      query: { monitorId: MONITOR },
      select: { logBody: true },
      skip: new PositiveNumber(8),
      limit: new PositiveNumber(4),
      props: ROOT,
    });

    expect(minutesAgoOf(list)).toEqual([9, 10, 11, 12]);
  });

  test("rows of the same moment are in _id order, as one table's list breaks the tie", async () => {
    rows.current = [log(0, 3, "current"), log(0, 1, "current")];
    rows.former = [log(0, 2, "former"), log(0, 4, "former")];

    const ids: (list: Array<MonitorLog>) => Array<string> = (
      list: Array<MonitorLog>,
    ): Array<string> => {
      return list.map((row: MonitorLog): string => {
        return row._id!.toString();
      });
    };

    expect(ids(await page(0, 4))).toEqual([idOf(4), idOf(3), idOf(2), idOf(1)]);
    expect([
      ...ids(await page(0, 1)),
      ...ids(await page(1, 1)),
      ...ids(await page(2, 2)),
    ]).toEqual([idOf(4), idOf(3), idOf(2), idOf(1)]);
  });

  test("oldest first works the same way", async () => {
    const list: Array<MonitorLog> = await service.findBy({
      query: { monitorId: MONITOR },
      select: { logBody: true },
      sort: { time: SortOrder.Ascending },
      skip: new PositiveNumber(0),
      limit: new PositiveNumber(12),
      props: ROOT,
    });

    expect(minutesAgoOf(list)).toEqual([
      20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9,
    ]);
  });

  test("a grouped list's groups are one row each, though both tables hold them", async () => {
    const list: Array<MonitorLog> = await service.findBy({
      query: { projectId: PROJECT },
      select: { monitorId: true },
      groupBy: { monitorId: true },
      sort: { monitorId: SortOrder.Ascending },
      skip: new PositiveNumber(0),
      limit: new PositiveNumber(10),
      props: ROOT,
    });

    expect(
      list.map((row: MonitorLog): string => {
        return row.monitorId!.toString();
      }),
    ).toEqual([MONITOR.toString(), OTHER_MONITOR.toString()]);
  });

  test("a page that is not whole rows from a whole offset is read as MonitorLogV4 reads it", async () => {
    expect(
      await service.findBy({
        query: { monitorId: MONITOR },
        select: { logBody: true },
        skip: 0,
        limit: 0,
        props: ROOT,
      }),
    ).toEqual([]);

    expect(asks("current", "findBy")).toBe(1);
    expect(asks("former", "findBy")).toBe(0);
  });

  test("one row is found in either table", async () => {
    const fromFormer: MonitorLog | null = await service.findOneById({
      id: new ObjectID(idOf(15)),
      select: { logBody: true },
      props: ROOT,
    });
    const fromCurrent: MonitorLog | null = await service.findOneBy({
      query: { monitorId: MONITOR },
      select: { logBody: true },
      sort: { time: SortOrder.Descending },
      props: ROOT,
    });

    expect(minutesAgoOf([fromFormer!])).toEqual([15]);
    expect(fromFormer).not.toBeInstanceOf(FormerMonitorLog);
    expect(minutesAgoOf([fromCurrent!])).toEqual([1]);
    expect(
      await service.findOneById({
        id: new ObjectID(idOf(99)),
        props: ROOT,
      }),
    ).toBeNull();
  });

  test("a count adds both tables'; a count by group, which would count a group twice, is MonitorLogV4's", async () => {
    expect(
      (
        await service.countBy({ query: { monitorId: MONITOR }, props: ROOT })
      ).toNumber(),
    ).toBe(20);

    asked = [];
    await service.countBy({
      query: { projectId: PROJECT },
      groupBy: { monitorId: true },
      props: ROOT,
    });
    expect(asks("current", "countBy")).toBe(1);
    expect(asks("former", "countBy")).toBe(0);
  });

  test("exists asks MonitorLogV3 when MonitorLogV4 has none", async () => {
    expect(
      await service.existsBy({
        query: { _id: idOf(15) } as never,
        props: ROOT,
      }),
    ).toBe(true);
    expect(
      await service.existsBy({
        query: { _id: idOf(99) } as never,
        props: ROOT,
      }),
    ).toBe(false);

    asked = [];
    expect(
      await service.existsBy({ query: { _id: idOf(5) } as never, props: ROOT }),
    ).toBe(true);
    expect(asks("former", "existsBy")).toBe(0);
  });

  test("a Count adds both tables' counts in each bucket, then takes the page of buckets", async () => {
    // Ten more in MonitorLogV3, in the hour before: 10:00 to 11:00.
    for (let i: number = 71; i <= 80; i++) {
      rows.former.push(log(i, i, "former"));
    }

    // 11:00 holds MonitorLogV4's ten and MonitorLogV3's first ten.
    expect(valuesOf(await service.aggregateBy(countByHour()))).toEqual([
      20, 10,
    ]);
    expect(
      valuesOf(
        await service.aggregateBy(
          countByHour({ sort: { time: SortOrder.Ascending } }),
        ),
      ),
    ).toEqual([10, 20]);

    const first: AggregatedResult = await service.aggregateBy(
      countByHour({ limit: 1 }),
    );
    expect(valuesOf(first)).toEqual([20]);
    expect(first.truncated).toBe(true);

    const second: AggregatedResult = await service.aggregateBy(
      countByHour({ skip: 1, limit: 1 }),
    );
    expect(valuesOf(second)).toEqual([10]);

    // Each table was read for the page's first skip + limit buckets.
    const read: AggregateBy<MonitorLog> = argumentsOf(
      "former",
      "aggregateBy",
    ).pop() as AggregateBy<MonitorLog>;
    expect(read.skip).toBe(0);
    expect(read.limit).toBe(2);
  });

  test("a whole-window Count is one bucket, at the earlier first time", async () => {
    const total: AggregatedResult = await service.aggregateBy(
      countByHour({ aggregationInterval: AggregationInterval.Total }),
    );

    expect(valuesOf(total)).toEqual([20]);
    expect(new Date(total.data[0]!.timestamp).toISOString()).toBe(
      OneUptimeDate.addRemoveMinutes(NOW, -20).toISOString(),
    );
  });

  test("an aggregate that cannot be added up reads MonitorLogV4 alone", async () => {
    for (const aggregateBy of [
      countByHour({ aggregationType: AggregationType.Avg }),
      countByHour({ aggregationType: AggregationType.Max }),
      countByHour({ groupBy: { monitorId: true } }),
      countByHour({ topK: { count: 5, rankBy: "max" } }),
      countByHour({ sort: { value: SortOrder.Descending } as never }),
    ]) {
      asked = [];
      await service.aggregateBy(aggregateBy);
      expect(asks("current", "aggregateBy")).toBe(1);
      expect(asks("former", "aggregateBy")).toBe(0);
    }
  });

  test("a delete reaches both tables, and a row deleted by id may be in MonitorLogV3", async () => {
    expect(
      await service.deleteOneById({ id: new ObjectID(idOf(12)), props: ROOT }),
    ).toBe(1);
    expect(rows.current).toHaveLength(11);
    expect(rows.former).toHaveLength(10);
    expect(
      rows.former.some((row: MonitorLog): boolean => {
        return row._id!.toString() === idOf(12);
      }),
    ).toBe(false);

    // Neither table holds it now.
    expect(
      await service.deleteOneById({ id: new ObjectID(idOf(12)), props: ROOT }),
    ).toBe(0);

    await service.deleteBy({ query: { monitorId: MONITOR }, props: ROOT });
    expect(minutesAgoOf(rows.current)).toEqual([3]);
    expect(minutesAgoOf(rows.former)).toEqual([13]);
  });

  test("an update reaches both tables", async () => {
    await service.updateBy({
      query: { monitorId: MONITOR },
      data: new MonitorLog(),
      props: ROOT,
    });

    expect(asks("current", "updateBy")).toBe(1);
    expect(asks("former", "updateBy")).toBe(1);
  });

  test("MonitorLogV3 failing to answer leaves the list MonitorLogV4's rows, with a warning", async () => {
    failures["former.findBy"] = new Error("Code: 159. Timeout exceeded");

    expect(minutesAgoOf(await page(0, 20))).toEqual([
      1, 2, 3, 4, 5, 6, 7, 8, 9, 10,
    ]);
    expect(logger.warn).toHaveBeenCalled();
  });

  test("MonitorLogV4 failing is the caller's, as before", async () => {
    failures["current.findBy"] = new Error("Code: 159. Timeout exceeded");

    await expect(page(0, 20)).rejects.toThrow("Timeout exceeded");
  });

  test("a delete that fails in MonitorLogV3 is the caller's: the row would still show", async () => {
    failures["former.deleteBy"] = new Error("Code: 159. Timeout exceeded");

    await expect(
      service.deleteBy({ query: { monitorId: MONITOR }, props: ROOT }),
    ).rejects.toThrow("Timeout exceeded");
  });

  test("a question about MonitorLogV3 that fails is answered yes, and not kept", async () => {
    failures["former.existsBy"] = new Error("Code: 159. Timeout exceeded");

    expect(minutesAgoOf(await page(0, 20))).toHaveLength(20);
    await page(0, 20);

    expect(asks("former", "existsBy")).toBe(2);
  });

  test("MonitorLogV3 gone between the question and the read: MonitorLogV4's rows, and it is not read again", async () => {
    failures["former.findBy"] = unknownTable("MonitorLogV3");

    expect(minutesAgoOf(await page(0, 20))).toEqual([
      1, 2, 3, 4, 5, 6, 7, 8, 9, 10,
    ]);
    await page(0, 20);

    expect(asks("former", "findBy")).toBe(1);
    expect(logger.warn).not.toHaveBeenCalled();
  });
});

describe("before the migrate Job has made MonitorLogV4", () => {
  beforeEach(() => {
    failures["current.insertJsonRows"] = unknownTable("MonitorLogV4");
    failures["current.findBy"] = unknownTable("MonitorLogV4");
    rows.former = [log(5, 5, "former")];
  });

  test("a check's log goes to MonitorLogV3, and reads read MonitorLogV3 alone, for a minute at a time", async () => {
    await service.insertJsonRows([{ n: 1 }]);

    expect(asks("current", "insertJsonRows")).toBe(1);
    expect(asks("former", "insertJsonRows")).toBe(1);
    expect(rows.former).toHaveLength(2);
    expect(logger.warn).toHaveBeenCalledTimes(1);

    // MonitorLogV4 is not asked again within the minute.
    now = new Date(NOW.getTime() + NO_CURRENT_TABLE_RETRY_INTERVAL_MS - 1);
    await service.insertJsonRows([{ n: 2 }]);
    expect(asks("current", "insertJsonRows")).toBe(1);
    expect(minutesAgoOf(await page(0, 10))).toHaveLength(3);
    expect(asks("current", "findBy")).toBe(0);

    // Then it is, and once it is there the rows go to it.
    delete failures["current.insertJsonRows"];
    delete failures["current.findBy"];
    now = new Date(NOW.getTime() + NO_CURRENT_TABLE_RETRY_INTERVAL_MS);
    await service.insertJsonRows([{ n: 3 }]);
    expect(asks("current", "insertJsonRows")).toBe(2);
    expect(rows.current).toHaveLength(1);

    // And a list reads both: MonitorLogV3 took rows meanwhile.
    expect(minutesAgoOf(await page(0, 10))).toHaveLength(4);
  });

  test("a read that finds no MonitorLogV4 reads MonitorLogV3 alone, as the list asked", async () => {
    rows.former = [
      log(5, 5, "former"),
      log(6, 6, "former"),
      log(7, 7, "former"),
    ];

    expect(minutesAgoOf(await page(1, 1))).toEqual([6]);
    expect(asks("current", "findBy")).toBe(1);

    // Not asked again within the minute.
    expect(minutesAgoOf(await page(0, 2))).toEqual([5, 6]);
    expect(asks("current", "findBy")).toBe(1);
  });

  test("a delete reaches MonitorLogV3's rows", async () => {
    failures["current.deleteBy"] = unknownTable("MonitorLogV4");

    await service.deleteBy({ query: { monitorId: MONITOR }, props: ROOT });

    expect(rows.former).toHaveLength(0);
  });

  test("a failure that is not UNKNOWN_TABLE, or is another table's, is the caller's, as before", async () => {
    failures["current.insertJsonRows"] = new Error(
      "Code: 252. DB::Exception: Too many parts. (TOO_MANY_PARTS)",
    );

    await expect(service.insertJsonRows([{ n: 1 }])).rejects.toThrow(
      "TOO_MANY_PARTS",
    );

    failures["current.insertJsonRows"] = unknownTable("SomeOtherTable");

    await expect(service.insertJsonRows([{ n: 1 }])).rejects.toThrow(
      "SomeOtherTable",
    );
    expect(asks("former", "insertJsonRows")).toBe(0);
  });

  test("with neither table there, the write fails as it would have", async () => {
    failures["former.insertJsonRows"] = unknownTable("MonitorLogV3");

    await expect(service.insertJsonRows([{ n: 1 }])).rejects.toThrow(
      "UNKNOWN_TABLE",
    );
  });
});
