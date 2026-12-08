import AnalyticsDatabaseService, {
  FIRST_ROW_READS_PER_STATEMENT,
} from "../../../Server/Services/AnalyticsDatabaseService";
import { ExceptionInstanceService } from "../../../Server/Services/ExceptionInstanceService";
import { LogService } from "../../../Server/Services/LogService";
import { MetricService } from "../../../Server/Services/MetricService";
import { Service as MonitorLogService } from "../../../Server/Services/MonitorLogService";
import { ProfileSampleService } from "../../../Server/Services/ProfileSampleService";
import { ProfileService } from "../../../Server/Services/ProfileService";
import { RumSessionService } from "../../../Server/Services/RumSessionService";
import { SecurityEventService } from "../../../Server/Services/SecurityEventService";
import { SpanService } from "../../../Server/Services/SpanService";
import {
  TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
  TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
  getBilledExceptionsFilter,
} from "../../../Server/Services/TelemetryUsageBillingService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "../../../Types/Telemetry/ExceptionSource";
import SessionReplayBudgetMetricTypeUtil from "../../../Utils/SessionReplay/SessionReplayBudgetMetricType";
import { describe, expect, test } from "@jest/globals";

/*
 * getDaysWithRows is how usage billing's catch-up decides which of the days
 * it has yet to stage are worth a usage scan. It must cost the same however
 * many rows a project sends (#13448): each day asked on its own, by a read
 * held to the day's first row, only the days asked about, and projectId,
 * the timestamp and the columns the billed rows are told apart by read -
 * never byteSize. It names days in UTC exactly as staging does, leaves out
 * the rows billing leaves out, and never returns a partial answer that would
 * hide a day still owed. These tests pin the SQL with no ClickHouse in the
 * loop; AnalyticsDaysWithRowsClickhouseIntegration runs it.
 */

const PROJECT_ID: ObjectID = new ObjectID("6512f3a9b7c4d2e108f5a3b9");

// A day as staging hands it over: its UTC midnight.
function utcDay(day: string): Date {
  return new Date(`${day}T00:00:00.000Z`);
}

interface CapturedStatement {
  query: string;
  params: Record<string, unknown>;
}

interface CapturedDayQuery {
  statements: Array<CapturedStatement>;
  result: Array<string>;
}

async function captureDayQuery<TBaseModel extends AnalyticsBaseModel>(
  service: AnalyticsDatabaseService<TBaseModel>,
  options: {
    days?: Array<Date> | undefined;
    timestampColumnName?: string | undefined;
    excludeNames?: Array<string> | undefined;
    excludeEntityTypes?: Array<string> | undefined;
    attributeFilter?:
      | Parameters<
          AnalyticsDatabaseService<TBaseModel>["getDaysWithRows"]
        >[0]["attributeFilter"]
      | undefined;
    // The rows each statement answers with, in turn.
    responseRows?: Array<Array<JSONObject>> | undefined;
  } = {},
): Promise<CapturedDayQuery> {
  const captured: CapturedDayQuery = { statements: [], result: [] };

  service.executeQuery = ((statement: Statement): Promise<unknown> => {
    const rows: Array<JSONObject> =
      options.responseRows?.[captured.statements.length] || [];

    captured.statements.push({
      query: statement.query,
      params: statement.query_params,
    });

    return Promise.resolve({
      json: (): Promise<{ data: Array<JSONObject> }> => {
        return Promise.resolve({ data: rows });
      },
    });
  }) as unknown as typeof service.executeQuery;

  captured.result = await service.getDaysWithRows({
    projectId: PROJECT_ID,
    timestampColumnName: options.timestampColumnName || "time",
    days: options.days || [utcDay("2026-10-17")],
    ...(options.excludeNames ? { excludeNames: options.excludeNames } : {}),
    ...(options.excludeEntityTypes
      ? { excludeEntityTypes: options.excludeEntityTypes }
      : {}),
    ...(options.attributeFilter
      ? { attributeFilter: options.attributeFilter }
      : {}),
  });

  return captured;
}

function beforeSettings(query: string): string {
  const settingsIndex: number = query.indexOf(" SETTINGS ");
  expect(settingsIndex).toBeGreaterThan(-1);

  return query.slice(0, settingsIndex);
}

// The reads of a statement, each between its own parentheses.
function readsOf(query: string): Array<string> {
  return beforeSettings(query)
    .split(/\(\(| UNION ALL \(/)
    .slice(1)
    .map((read: string): string => {
      return read.replace(/\)+$/, "");
    });
}

// The parameter a placeholder in a read names: {p5:DateTime64(9)} -> p5.
function parameterNames(read: string): Array<string> {
  return Array.from(read.matchAll(/\{(p\d+):/g)).map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

describe("getDaysWithRows", () => {
  test("asks each day for its first row of the project, reading only projectId and the timestamp", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService());

    expect(dayQuery.statements).toHaveLength(1);

    const statement: CapturedStatement = dayQuery.statements[0]!;

    expect(beforeSettings(statement.query)).toBe(
      "SELECT {p0:Identifier} FROM ((SELECT toString(toDate({p1:Identifier}, 'UTC')) AS day FROM {p2:Identifier}.{p3:Identifier} WHERE projectId = {p4:String} AND {p5:Identifier} >= {p6:DateTime64(9)} AND {p7:Identifier} <= {p8:DateTime64(9)} LIMIT 1))",
    );
    expect(statement.params["p0"]).toBe("day");
    expect(statement.params["p1"]).toBe("time");
    expect(statement.params["p3"]).toBe("LogItemV3");
    expect(statement.params["p4"]).toBe(PROJECT_ID.toString());
    expect(statement.query).not.toContain("byteSize");
    // Never a grouping of the day's rows: the read stops at its first.
    expect(statement.query).not.toContain("GROUP BY");
  });

  test("reads each day between its UTC midnight and its last moment, as the usage scan reads it", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService(), {
      // Any moment of the day names it.
      days: [new Date("2026-10-17T15:42:07.123Z")],
    });

    const params: Record<string, unknown> = dayQuery.statements[0]!.params;

    expect(params["p6"]).toBe("2026-10-17 00:00:00.000000000");
    expect(params["p8"]).toBe("2026-10-17 23:59:59.999000000");
  });

  test("asks about every day it is given in one statement, a read each, and about no day between them", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new MetricService(),
      {
        days: [utcDay("2026-10-16"), utcDay("2026-10-22")],
      },
    );

    expect(dayQuery.statements).toHaveLength(1);

    const reads: Array<string> = readsOf(dayQuery.statements[0]!.query);
    const params: Record<string, unknown> = dayQuery.statements[0]!.params;

    expect(reads).toHaveLength(2);

    // Each read is held to its first row, with bounds of its own day.
    const bounds: Array<[unknown, unknown]> = reads.map(
      (read: string): [unknown, unknown] => {
        expect(read.endsWith(" LIMIT 1")).toBe(true);

        const names: Array<string> = parameterNames(read);
        const dateParameters: Array<string> = names.filter(
          (name: string): boolean => {
            return read.includes(`{${name}:DateTime64(9)}`);
          },
        );

        expect(dateParameters).toHaveLength(2);

        return [params[dateParameters[0]!], params[dateParameters[1]!]];
      },
    );

    expect(bounds).toEqual([
      ["2026-10-16 00:00:00.000000000", "2026-10-16 23:59:59.999000000"],
      ["2026-10-22 00:00:00.000000000", "2026-10-22 23:59:59.999000000"],
    ]);
  });

  test("asks about a day once, however many of its moments it is given, oldest day first", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService(), {
      days: [
        utcDay("2026-10-21"),
        new Date("2026-10-17T23:59:59.999Z"),
        utcDay("2026-10-17"),
      ],
    });

    const reads: Array<string> = readsOf(dayQuery.statements[0]!.query);
    const params: Record<string, unknown> = dayQuery.statements[0]!.params;

    expect(reads).toHaveLength(2);
    expect(
      reads.map((read: string): unknown => {
        const start: string = parameterNames(read).find(
          (name: string): boolean => {
            return read.includes(`>= {${name}:DateTime64(9)}`);
          },
        )!;

        return params[start];
      }),
    ).toEqual([
      "2026-10-17 00:00:00.000000000",
      "2026-10-21 00:00:00.000000000",
    ]);
  });

  test("asks nothing when it is given no day", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService(), {
      days: [],
    });

    expect(dayQuery.statements).toHaveLength(0);
    expect(dayQuery.result).toEqual([]);
  });

  test("uses the timestamp column it is given", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new RumSessionService(),
      { timestampColumnName: "startTime" },
    );

    const params: Record<string, unknown> = dayQuery.statements[0]!.params;

    expect(params["p1"]).toBe("startTime");
    expect(params["p3"]).toBe("RumSessionV1");
    expect(params["p5"]).toBe("startTime");
    expect(params["p7"]).toBe("startTime");
  });

  test("leaves out excluded names inside each read's WHERE, bound as one parameter", async () => {
    const names: Array<string> = SessionReplayBudgetMetricTypeUtil.getAll();
    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new MetricService(),
      { excludeNames: names },
    );

    expect(beforeSettings(dayQuery.statements[0]!.query)).toContain(
      "AND {p7:Identifier} <= {p8:DateTime64(9)} AND name NOT IN {p9:Array(String)} LIMIT 1)",
    );
    expect(dayQuery.statements[0]!.params["p9"]).toEqual(names);
  });

  test("leaves out the resource types never billed, keeping a row of no type", async () => {
    const types: Array<string> = [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES];
    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new MetricService(),
      { excludeEntityTypes: types },
    );

    /*
     * ifNull: a row of no type is a real Service's and must count, and
     * `primaryEntityType NOT IN (...)` is not true of NULL. Written so, the
     * type's set skip index still passes over granules of left-out types.
     */
    expect(beforeSettings(dayQuery.statements[0]!.query)).toContain(
      "AND {p7:Identifier} <= {p8:DateTime64(9)} AND ifNull(primaryEntityType, '') NOT IN {p9:Array(String)} LIMIT 1)",
    );
    expect(dayQuery.statements[0]!.params["p9"]).toEqual(types);
  });

  test("leaves out names, then types, then reads the product's attribute, in every read", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new ExceptionInstanceService(),
      {
        days: [utcDay("2026-10-17"), utcDay("2026-10-18")],
        excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
        attributeFilter: getBilledExceptionsFilter(ProductType.Logs),
      },
    );

    const reads: Array<string> = readsOf(dayQuery.statements[0]!.query);
    const params: Record<string, unknown> = dayQuery.statements[0]!.params;

    expect(reads).toHaveLength(2);

    for (const read of reads) {
      expect(read).toMatch(
        /AND ifNull\(primaryEntityType, ''\) NOT IN \{p\d+:Array\(String\)\} AND attributes\[\{p\d+:String\}\] = \{p\d+:String\} LIMIT 1$/,
      );

      const names: Array<string> = parameterNames(read);

      expect(params[names[names.length - 2]!]).toBe(EXCEPTION_SOURCE_ATTRIBUTE);
      expect(params[names[names.length - 1]!]).toBe(ExceptionSource.Log);
    }
  });

  test("never trades a timeout for a partial answer", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService());

    expect(dayQuery.statements[0]!.query).toContain(
      " SETTINGS max_execution_time = 120",
    );
    expect(dayQuery.statements[0]!.query).not.toContain(
      "timeout_overflow_mode",
    );
  });

  test("returns the days ClickHouse names, once each, oldest first, skipping empty values", async () => {
    const dayQuery: CapturedDayQuery = await captureDayQuery(new LogService(), {
      days: [utcDay("2026-10-17"), utcDay("2026-10-21")],
      responseRows: [
        [
          { day: "2026-10-21" },
          { day: "" },
          { day: null },
          { day: "2026-10-17" },
          { day: "2026-10-21" },
        ],
      ],
    });

    expect(dayQuery.result).toEqual(["2026-10-17", "2026-10-21"]);
  });

  test("asks about many days in statements of FIRST_ROW_READS_PER_STATEMENT reads, and answers from all of them", async () => {
    const days: Array<Date> = [];

    for (let index: number = 0; index < 120; index++) {
      days.push(new Date(Date.UTC(2026, 0, 1 + index)));
    }

    const dayQuery: CapturedDayQuery = await captureDayQuery(
      new ExceptionInstanceService(),
      {
        days: days,
        excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
        attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
        responseRows: [
          [{ day: "2026-01-01" }],
          [{ day: "2026-02-20" }],
          [{ day: "2026-04-30" }],
        ],
      },
    );

    expect(FIRST_ROW_READS_PER_STATEMENT).toBe(50);
    expect(
      dayQuery.statements.map((statement: CapturedStatement): number => {
        return readsOf(statement.query).length;
      }),
    ).toEqual([50, 50, 20]);

    /*
     * Every parameter is a field of the request's URL, and ClickHouse 26.7
     * takes 1,000 of them (http_max_fields): a statement of the most reads,
     * each with every filter, stays well inside it.
     */
    for (const statement of dayQuery.statements) {
      expect(Object.keys(statement.params).length).toBeLessThan(1000);
    }

    expect(dayQuery.result).toEqual(["2026-01-01", "2026-02-20", "2026-04-30"]);
  });

  test("refuses an unknown timestamp column before querying", async () => {
    const service: LogService = new LogService();
    let executed: boolean = false;

    service.executeQuery = (async (): Promise<never> => {
      executed = true;
      throw new Error("must not run");
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getDaysWithRows({
        projectId: PROJECT_ID,
        timestampColumnName: "notAColumn",
        days: [utcDay("2026-10-17")],
      }),
    ).rejects.toThrow(BadDataException);
    expect(executed).toBe(false);
  });

  test("refuses to exclude names on a table without a required name column", async () => {
    const service: SpanService = new SpanService();
    let executed: boolean = false;

    service.executeQuery = (async (): Promise<never> => {
      executed = true;
      throw new Error("must not run");
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getDaysWithRows({
        projectId: PROJECT_ID,
        timestampColumnName: "startTime",
        days: [utcDay("2026-10-17")],
        excludeNames: ["anything"],
      }),
    ).rejects.toThrow(
      "excludeNames needs a required name column, and SpanItemV3 has none",
    );
    expect(executed).toBe(false);
  });

  test("refuses to leave out resource types on a table that records none", async () => {
    const service: MonitorLogService = new MonitorLogService();
    let executed: boolean = false;

    expect(service.model.getTableColumn("primaryEntityType")).toBeNull();

    service.executeQuery = (async (): Promise<never> => {
      executed = true;
      throw new Error("must not run");
    }) as unknown as typeof service.executeQuery;

    await expect(
      service.getDaysWithRows({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        days: [utcDay("2026-10-17")],
        excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
      }),
    ).rejects.toThrow(
      "excludeEntityTypes needs a primaryEntityType column, and MonitorLogV4 has none",
    );
    expect(executed).toBe(false);
  });

  test("every table staging reads records a row's resource type, so its never-billed types can be left out", () => {
    for (const service of [
      new LogService(),
      new SpanService(),
      new MetricService(),
      new ExceptionInstanceService(),
      new SecurityEventService(),
      new RumSessionService(),
      new ProfileService(),
      new ProfileSampleService(),
    ] as Array<AnalyticsDatabaseService<AnalyticsBaseModel>>) {
      expect(service.model.getTableColumn("primaryEntityType")).not.toBeNull();
    }
  });

  test("only the metric table can leave out names", () => {
    expect(TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES.length).toBeGreaterThan(0);
    expect(new MetricService().model.getTableColumn("name")?.required).toBe(
      true,
    );
  });
});
