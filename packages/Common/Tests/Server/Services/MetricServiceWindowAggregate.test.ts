import "../TestingUtils/Init";
import { MetricService } from "../../../Server/Services/MetricService";
import { ClickhouseRowsRead } from "../../../Server/Utils/AnalyticsDatabase/ClickhouseReadResult";
import ModelPermission, {
  CheckReadPermissionType,
} from "../../../Server/Types/AnalyticsDatabase/ModelPermission";
import AggregateBy from "../../../Server/Types/AnalyticsDatabase/AggregateBy";
import Query from "../../../Server/Types/AnalyticsDatabase/Query";
import Sort from "../../../Server/Types/AnalyticsDatabase/Sort";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { getDistributionAwareAggregationExpression } from "../../../Server/Utils/AnalyticsDatabase/DistributionAggregation";
import Metric from "../../../Models/AnalyticsModels/Metric";
import AggregatedModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { keyForHost } from "../../../Utils/Telemetry/EntityKey";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * MetricService.aggregateWindowByAttributes (#12257): several aggregations
 * of a metric over one whole window, grouped by attribute keys, from ONE
 * read of the raw table - where aggregateBy reads the window once an
 * aggregation. Right-sizing reads a resource type's CPU's 95th percentile,
 * highest reading and count this way.
 *
 * Each aggregation must be what aggregateBy answers for it: the statement
 * here is held, piece by piece, to the statements aggregateBy builds for
 * the same query (its scan, its filters, its grouping, order, limit and
 * settings), and the read to aggregateBy's handling of rows. The suite
 * against a real ClickHouse (App's CloudRightSizingReadsClickhouse) reads
 * both on the same rows.
 */

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012257",
);
const start: Date = new Date("2026-11-06T12:00:00.000Z");
const end: Date = new Date("2026-11-20T12:00:00.000Z");
const KEYS: Array<string> = ["cloud.account.id", "cloud.resource_id"];
const SORT: Sort<Metric> = { time: SortOrder.Descending } as Sort<Metric>;

function windowQuery(fields: Record<string, unknown> = {}): Query<Metric> {
  return {
    projectId,
    name: "amazonaws.com/aws/ec2/cpuutilization",
    time: new InBetween<Date>(start, end),
    attributes: { "cloud.account.id": "111122223333" },
    ...fields,
  } as unknown as Query<Metric>;
}

// aggregateBy's read of one aggregation over the same window, as right-sizing made it.
function aggregateByOf(
  aggregationType: AggregationType,
  query: Query<Metric>,
  limit: number = 10000,
): AggregateBy<Metric> {
  return {
    query: { ...query } as AggregateBy<Metric>["query"],
    aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    aggregationInterval: AggregationInterval.Total,
    startTimestamp: start,
    endTimestamp: end,
    groupByAttributeKeys: KEYS,
    limit,
    skip: 0,
    sort: { ...SORT } as AggregateBy<Metric>["sort"],
    props: { isRoot: true },
  };
}

// SQL with its layout taken out: a run of white space one space, none inside brackets.
function squash(sql: string): string {
  return sql
    .replace(/\s+/g, " ")
    .replace(/\( /g, "(")
    .replace(/ \)/g, ")")
    .trim();
}

/*
 * A statement as ClickHouse runs it: every bound parameter written in place
 * of its placeholder, so two statements that bind the same values in another
 * order still read the same.
 */
function inline(statement: Statement): string {
  const params: Record<string, unknown> = statement.query_params;

  return squash(
    statement.query.replace(
      /\{(p\d+(?:_\w+)?):[^}]+\}/g,
      (_placeholder: string, name: string): string => {
        return JSON.stringify(params[name]);
      },
    ),
  );
}

// What a statement reads: its subquery over the raw table, filters and all.
function scanOf(sql: string): string {
  const from: number = sql.indexOf(" FROM (");
  const groupBy: number = sql.lastIndexOf(" GROUP BY ");

  expect(from).toBeGreaterThan(-1);
  expect(groupBy).toBeGreaterThan(from);

  return sql.slice(from, groupBy);
}

// What it does with what it read: grouping, order, limit and settings.
function tailOf(sql: string): string {
  return sql.slice(sql.lastIndexOf(" GROUP BY "));
}

function count(sql: string, text: string): number {
  return sql.split(text).length - 1;
}

describe("MetricService.toWindowAggregateStatement", () => {
  let service: MetricService;

  beforeEach(() => {
    service = new MetricService();
  });

  function fanoutOf(level: number): string {
    return squash(
      (
        service as unknown as {
          getPercentileSampleFanoutExpression: (level: number) => string;
        }
      ).getPercentileSampleFanoutExpression(level),
    );
  }

  function windowStatement(
    aggregationTypes: Array<AggregationType>,
    query: Query<Metric> = windowQuery(),
    limit: number = 10000,
  ): string {
    return inline(
      service.toWindowAggregateStatement({
        query,
        aggregationTypes,
        groupByAttributeKeys: KEYS,
        sort: SORT,
        limit,
      }),
    );
  }

  function aggregateByStatement(
    aggregationType: AggregationType,
    query: Query<Metric> = windowQuery(),
    limit: number = 10000,
  ): string {
    return inline(
      service.toAggregateStatement(aggregateByOf(aggregationType, query, limit))
        .statement,
    );
  }

  test("the CPU's 95th percentile, highest and count: one scan of the raw table, no row fanned out", () => {
    const sql: string = windowStatement([
      AggregationType.P95,
      AggregationType.Max,
      AggregationType.Count,
    ]);

    // One FROM of the table, where aggregateBy had three statements.
    expect(count(sql, `.${new Metric().tableName} `)).toBe(1);
    expect(sql).not.toContain("arrayJoin(");
    expect(sql).not.toContain("MetricItemAggMV");

    expect(sql).toContain(
      `quantileExactWeightedArray(0.95)(arrayMap(__pcl_pair -> __pcl_pair.1, __pcl_pairs_0), arrayMap(__pcl_pair -> toUInt64(greatest(0, round(__pcl_pair.2))), __pcl_pairs_0)) AS __window_value_0`,
    );
    expect(sql).toContain(
      `${squash(getDistributionAwareAggregationExpression(AggregationType.Max, "value"))} AS __window_value_1`,
    );
    expect(sql).toContain(
      `${squash(getDistributionAwareAggregationExpression(AggregationType.Count, "value"))} AS __window_value_2`,
    );
    expect(sql).toContain("min(time) as time");
    expect(sql).toContain("AS attributes");
  });

  test("its scan is aggregateBy's: the same subquery, filters and read filter, word for word", () => {
    const query: Query<Metric> = windowQuery({
      name: new Includes([
        "azure_percentage_cpu_average",
        "azure_percentage_cpu_maximum",
      ]),
      attributes: {
        "azure.resource_id": "/subscriptions/0000/resourceGroups/shop",
        "cloud.account.id": new Includes(["1111", "2222"]),
      },
    });

    // Without a percentile, the scan of its highest reading's read, exactly.
    expect(
      scanOf(
        windowStatement([AggregationType.Max, AggregationType.Count], query),
      ),
    ).toBe(scanOf(aggregateByStatement(AggregationType.Max, query)));
    expect(scanOf(aggregateByStatement(AggregationType.Count, query))).toBe(
      scanOf(aggregateByStatement(AggregationType.Max, query)),
    );

    // With one, that scan and each row's samples beside it - as the percentile read fans them out.
    const withPercentile: string = scanOf(
      windowStatement(
        [AggregationType.P95, AggregationType.Max, AggregationType.Count],
        query,
      ),
    );

    expect(withPercentile).toBe(
      scanOf(aggregateByStatement(AggregationType.Max, query)).replace(
        "SELECT time, value, sum, count, min, max",
        `SELECT time, value, sum, count, min, max, ${fanoutOf(0.95)} AS __pcl_pairs_0`,
      ),
    );
    expect(aggregateByStatement(AggregationType.P95, query)).toContain(
      `arrayJoin(${fanoutOf(0.95)}) AS __pcl_pair`,
    );
  });

  test("its grouping, order, limit and settings are aggregateBy's", () => {
    const tail: string = tailOf(
      windowStatement(
        [AggregationType.P95, AggregationType.Max, AggregationType.Count],
        windowQuery(),
        250,
      ),
    );

    expect(tail).toBe(
      tailOf(aggregateByStatement(AggregationType.Max, windowQuery(), 250)),
    );
    expect(tail).toBe(
      tailOf(aggregateByStatement(AggregationType.P95, windowQuery(), 250)),
    );
    expect(tail).toContain("GROUP BY __attr_grp_0, __attr_grp_1 ");
    expect(tail).toContain("ORDER BY");
    expect(tail).toContain("DESC");
    expect(tail).toContain("LIMIT 250 OFFSET 0");
    expect(tail).toContain("max_execution_time");
    expect(tail).toContain("max_threads");
  });

  test("a percentile asked twice reads its samples once; two levels read two sample lists", () => {
    const twice: string = windowStatement([
      AggregationType.P95,
      AggregationType.Max,
      AggregationType.P95,
    ]);

    expect(count(twice, " AS __pcl_pairs_")).toBe(1);
    expect(twice).toContain("__pcl_pairs_0)) AS __window_value_0");
    expect(twice).toContain("__pcl_pairs_0)) AS __window_value_2");

    const two: string = windowStatement([
      AggregationType.P50,
      AggregationType.P99,
    ]);

    expect(count(two, " AS __pcl_pairs_")).toBe(2);
    expect(two).toContain(`${fanoutOf(0.5)} AS __pcl_pairs_0`);
    expect(two).toContain(`${fanoutOf(0.99)} AS __pcl_pairs_1`);
    expect(two).toContain("quantileExactWeightedArray(0.5)");
    expect(two).toContain("quantileExactWeightedArray(0.99)");
  });

  test("no percentile, no samples read", () => {
    const sql: string = windowStatement([
      AggregationType.Max,
      AggregationType.Count,
      AggregationType.Avg,
    ]);

    expect(sql).not.toContain("__pcl_pairs");
    expect(sql).not.toContain("quantile");
    expect(sql).toContain(
      `${squash(getDistributionAwareAggregationExpression(AggregationType.Avg, "value"))} AS __window_value_2`,
    );
  });

  test("a host's metrics: the scan is narrowed to its key, as aggregateBy narrows its raw reads", () => {
    const query: Query<Metric> = windowQuery({
      name: "system.memory.utilization",
      attributes: {
        state: "used",
        "resource.host.name": new Includes(["web-1", "web-2"]),
      },
    });
    const sql: string = windowStatement(
      [AggregationType.Max, AggregationType.Count],
      query,
    );

    expect(sql).toContain(
      JSON.stringify(keyForHost(projectId.toString(), "web-1")),
    );
    expect(sql).toContain(
      JSON.stringify(keyForHost(projectId.toString(), "web-2")),
    );
    expect(scanOf(sql)).toBe(
      scanOf(aggregateByStatement(AggregationType.Max, query)),
    );
  });

  test("the query it is given is left as it was", () => {
    const query: Query<Metric> = windowQuery({
      attributes: { "resource.host.name": "web-1" },
    });
    const before: string = JSON.stringify(query);

    windowStatement([AggregationType.Max], query);

    expect(JSON.stringify(query)).toBe(before);
  });
});

describe("MetricService.aggregateWindowByAttributes", () => {
  let service: MetricService;
  let statements: Array<Statement | string>;
  let rows: Array<JSONObject>;

  beforeEach(() => {
    service = new MetricService();
    statements = [];
    rows = [];

    jest
      .spyOn(service, "readRowsAsTheyArrive")
      .mockImplementation(
        async (read: {
          statement: Statement | string;
          onRow: (row: JSONObject) => void;
        }): Promise<ClickhouseRowsRead> => {
          statements.push(read.statement);

          for (const row of rows) {
            read.onRow(row);
          }

          return { columns: Object.keys(rows[0] || {}), rowCount: rows.length };
        },
      );
    jest.spyOn(service, "executeQuery").mockImplementation(async () => {
      throw new Error("A window's read is read as its rows arrive.");
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function read(
    aggregationTypes: Array<AggregationType>,
    fields: Record<string, unknown> = {},
    groupByAttributeKeys: Array<string> = KEYS,
  ): Promise<Array<Array<AggregatedModel>>> {
    return await service.aggregateWindowByAttributes({
      query: windowQuery(fields),
      aggregationTypes,
      groupByAttributeKeys,
      limit: 10000,
      props: { isRoot: true },
    });
  }

  test("a list of rows an aggregation, in the order asked, a row a group in each: as aggregateBy's rows", async () => {
    const web: JSONObject = {
      "cloud.account.id": "111122223333",
      "cloud.resource_id": "i-0web",
    };
    const batch: JSONObject = {
      "cloud.account.id": "111122223333",
      "cloud.resource_id": "i-0batch",
    };

    rows = [
      {
        __window_value_0: 12.5,
        __window_value_1: 30,
        // A 64-bit figure comes as text.
        __window_value_2: "4032",
        time: "2026-11-06 12:05:00.000000000",
        attributes: web,
      },
      {
        __window_value_0: 70,
        __window_value_1: 96.25,
        __window_value_2: "2016",
        time: "2026-11-06 12:00:00.000000000",
        attributes: batch,
      },
      // A row with no time is no group, as aggregateBy leaves it out.
      {
        __window_value_0: 1,
        __window_value_1: 1,
        __window_value_2: "1",
        time: null,
        attributes: web,
      },
    ];

    const answer: Array<Array<AggregatedModel>> = await read([
      AggregationType.P95,
      AggregationType.Max,
      AggregationType.Count,
    ]);

    const webTime: Date = OneUptimeDate.fromString(
      "2026-11-06 12:05:00.000000000",
    );
    const batchTime: Date = OneUptimeDate.fromString(
      "2026-11-06 12:00:00.000000000",
    );

    expect(answer).toEqual([
      [
        { timestamp: webTime, value: 12.5, attributes: web },
        { timestamp: batchTime, value: 70, attributes: batch },
      ],
      [
        { timestamp: webTime, value: 30, attributes: web },
        { timestamp: batchTime, value: 96.25, attributes: batch },
      ],
      [
        { timestamp: webTime, value: 4032, attributes: web },
        { timestamp: batchTime, value: 2016, attributes: batch },
      ],
    ]);

    // One statement, read as its rows arrive.
    expect(statements).toHaveLength(1);
    expect(service.executeQuery).not.toHaveBeenCalled();
  });

  test("its rows are aggregateBy's rows for the same answer, aggregation by aggregation", async () => {
    const attributes: JSONObject = {
      "cloud.account.id": "111122223333",
      "cloud.resource_id": "i-0web",
    };

    rows = [
      {
        __window_value_0: "17.25",
        __window_value_1: 88,
        time: "2026-11-07 03:00:00.000000000",
        attributes,
      },
    ];

    const together: Array<Array<AggregatedModel>> = await read([
      AggregationType.P95,
      AggregationType.Max,
    ]);

    // aggregateBy answered with the same figures, one statement each.
    const answers: Array<JSONObject> = [
      { value: "17.25", time: "2026-11-07 03:00:00.000000000", attributes },
      { value: 88, time: "2026-11-07 03:00:00.000000000", attributes },
    ];

    for (let index: number = 0; index < answers.length; index++) {
      rows = [answers[index]!];

      const alone: AggregatedModel[] = (
        await service.aggregateBy(
          aggregateByOf(
            [AggregationType.P95, AggregationType.Max][index]!,
            windowQuery(),
          ),
        )
      ).data;

      expect(together[index]).toEqual(alone);
    }
  });

  test("held to the reader's permission as aggregateBy holds its read, and built from the query it allows", async () => {
    const checkReadPermission: ReturnType<typeof jest.spyOn> = jest.spyOn(
      ModelPermission,
      "checkReadPermission",
    );

    await read([AggregationType.Max, AggregationType.Count]);

    const windowCall: Array<unknown> = checkReadPermission.mock.calls[0]!;

    await service.aggregateBy(
      aggregateByOf(AggregationType.Max, windowQuery()),
    );

    const aggregateByCall: Array<unknown> = checkReadPermission.mock.calls[1]!;

    // The model, the query, the columns read, the reader and the order: aggregateBy's.
    expect(checkReadPermission).toHaveBeenCalledTimes(2);
    expect(windowCall[0]).toBe(aggregateByCall[0]);
    expect(JSON.stringify(windowCall[1])).toBe(
      JSON.stringify(aggregateByCall[1]),
    );
    expect(windowCall[2]).toEqual(aggregateByCall[2]);
    expect(windowCall[3]).toEqual(aggregateByCall[3]);
    expect(windowCall[5]).toEqual(aggregateByCall[5]);

    // A query narrowed by the check is the one read.
    checkReadPermission.mockImplementationOnce(
      async (): Promise<CheckReadPermissionType<Metric>> => {
        return {
          query: windowQuery({
            projectId: new ObjectID("6a1d2c3b-0000-4000-8000-0000000000aa"),
          }),
        } as unknown as CheckReadPermissionType<Metric>;
      },
    );
    statements = [];

    await read([AggregationType.Max]);

    const sql: string = inline(statements[0] as Statement);
    expect(sql).toContain("6a1d2c3b-0000-4000-8000-0000000000aa");
    expect(sql).not.toContain(projectId.toString());
  });

  test("a reader refused by the check reads nothing", async () => {
    jest
      .spyOn(ModelPermission, "checkReadPermission")
      .mockRejectedValue(new BadDataException("Not allowed to read Metric."));

    await expect(read([AggregationType.Max])).rejects.toThrow(
      "Not allowed to read Metric.",
    );
    expect(statements).toHaveLength(0);
  });

  test.each([
    {
      name: "no attribute key",
      aggregationTypes: [AggregationType.Max],
      fields: {},
      keys: [],
      message: "at least one attribute key",
    },
    {
      name: "keys that are no keys",
      aggregationTypes: [AggregationType.Max],
      fields: {},
      keys: ["", "   "],
      message: "at least one attribute key",
    },
    {
      name: "no aggregation",
      aggregationTypes: [],
      fields: {},
      keys: KEYS,
      message: "at least one aggregation",
    },
    {
      name: "an aggregation there is none of",
      aggregationTypes: [AggregationType.Max, "Median" as AggregationType],
      fields: {},
      keys: KEYS,
      message: 'cannot make the aggregation "Median"',
    },
    {
      name: "a metric the mutable table holds",
      aggregationTypes: [AggregationType.Max],
      fields: { name: "oneuptime.incident.time_to_resolve" },
      keys: KEYS,
      message: "mutable metric table",
    },
    {
      name: "a classic histogram's percentile, read from its buckets",
      aggregationTypes: [AggregationType.Max, AggregationType.P95],
      fields: { name: "http_server_duration_seconds_bucket" },
      keys: KEYS,
      message: "classic histogram",
    },
  ])(
    "refused, before anything is read: $name",
    async (entry: {
      aggregationTypes: Array<AggregationType>;
      fields: Record<string, unknown>;
      keys: Array<string>;
      message: string;
    }) => {
      await expect(
        read(entry.aggregationTypes, entry.fields, entry.keys),
      ).rejects.toThrow(entry.message);
      await expect(
        read(entry.aggregationTypes, entry.fields, entry.keys),
      ).rejects.toBeInstanceOf(BadDataException);
      expect(statements).toHaveLength(0);
    },
  );

  test("a `_bucket` metric's highest reading and count are read: only its percentile is the buckets'", async () => {
    await read([AggregationType.Max, AggregationType.Count], {
      name: "http_server_duration_seconds_bucket",
    });

    expect(statements).toHaveLength(1);
  });

  test("a read that fails is thrown, as aggregateBy throws it", async () => {
    jest
      .spyOn(service, "readRowsAsTheyArrive")
      .mockRejectedValue(new Error("ClickHouse is away"));

    await expect(read([AggregationType.Max])).rejects.toThrow(
      "ClickHouse is away",
    );
  });
});
