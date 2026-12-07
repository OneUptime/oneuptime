import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import {
  SQL,
  Statement,
} from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  buildLogErrorPatternExpression,
  buildLogErrorPatternPrefilter,
} from "Common/Server/Utils/Telemetry/LogErrorPatternSql";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import LogSeverity from "Common/Types/Log/LogSeverity";
import ObjectID from "Common/Types/ObjectID";
import { getErrorPatternLiteralRuns } from "Common/Utils/Telemetry/LogErrorPattern";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * One error pattern's detail on the Logs Insights page, against a real
 * ClickHouse server (#12267): the read of its occurrences that answers four
 * panels at once (when it happened, what its occurrences carry, where it
 * happens, the traces carrying it), the patterns that fired alongside it
 * and its newest lines - and the words each read asks a body for before it
 * normalizes it.
 *
 * Those words must be in every body the pattern groups, or an occurrence
 * drops out of every panel with nothing to say so. Here they are asked of
 * bodies shaped to break them: stack traces whose line breaks the pattern
 * collapses, whitespace RE2 keeps and JavaScript splits on, text shaped like
 * a placeholder, patterns cut at 300 characters inside a placeholder,
 * Japanese and emoji. Every check runs on the default analyzer and on the
 * older one (enable_analyzer = 0), as servers still configured that way
 * read them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/LogErrorPatternDetailClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import LogService from "Common/Server/Services/LogService";
import AnalyticsDatabaseService, {
  ClickHouseSettings,
} from "Common/Server/Services/AnalyticsDatabaseService";
import LogAggregationService, {
  ErrorPatternDetail,
  ErrorPatternOccurrences,
  ErrorPatternTimelineRequest,
  ErrorPatternTrace,
} from "Common/Server/Services/LogAggregationService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `log_error_pattern_detail_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const BUCKET: number = 15 * MINUTE;
// Eight buckets of fifteen minutes, the last ending at NOW.
const NOW: Date = new Date(Math.floor(Date.now() / BUCKET) * BUCKET);
const WINDOW_START: Date = new Date(NOW.getTime() - 8 * BUCKET);

const PROJECT_ID: ObjectID = new ObjectID(
  "12267000-0000-4000-8000-000000000001",
);
const CHECKOUT: string = "12267000-0000-4000-8000-000000000002";
const WEB_HOST: string = "12267000-0000-4000-8000-000000000003";

// The pattern the page opens: 300 occurrences in buckets 0 to 5.
const DECLINED_ROWS: number = 300;
const DECLINED_PATTERN: string =
  "Payment provider returned <num>: card declined for order <uuid>";
// Ten in each of the eight buckets: 60 of them beside the declined ones.
const TIMEOUT_ROWS_PER_BUCKET: number = 10;
const TIMEOUT_PATTERN: string = "upstream timed out after <num>ms";

// A pattern cut at 300 characters inside `<timestamp>`.
const CUT_INSIDE_A_PLACEHOLDER: RegExp = /<timest$|<tim$|<$/;

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

function hex(seed: number, length: number): string {
  return seed.toString(16).padStart(length, "0").slice(-length);
}

function uuidOf(index: number): string {
  return `${hex(index, 8)}-1111-4222-8333-${hex(index * 7, 12)}`;
}

function atBucket(bucket: number, offsetMs: number): Date {
  return new Date(WINDOW_START.getTime() + bucket * BUCKET + offsetMs);
}

function logRow(data: {
  serviceId: string;
  serviceType: string;
  time: Date;
  severity: LogSeverity;
  body: string;
  traceId?: string | undefined;
  attributes?: Record<string, string> | undefined;
}): JSONObject {
  const attributes: Record<string, string> = data.attributes || {};

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: data.serviceId,
    primaryEntityType: data.serviceType,
    time: OneUptimeDate.toClickhouseDateTime64(data.time),
    timeUnixNano: String(data.time.getTime() * 1000000),
    severityText: data.severity,
    severityNumber: data.severity === LogSeverity.Error ? 17 : 9,
    attributes,
    attributeKeys: Object.keys(attributes).sort(),
    entityKeys: [],
    traceId: data.traceId || "",
    spanId: data.traceId ? hex(7, 16) : "",
    body: data.body,
    retentionDate,
  };
}

/*
 * Bodies shaped to break the words a read asks for, each logged twice so
 * every pattern has occurrences to count.
 */
function trickyBodies(): Array<string> {
  const bodies: Array<string> = [
    "NullPointerException: user is null\n\tat com.example.Service.process(Service.java:42)\n\tat com.example.Main.main(Main.java:7)",
    "NullPointerException: user is null\r\n    at com.example.Service.process(Service.java:43)",
    // RE2's \s is [\t\n\f\r ]: these stay in the pattern as they are.
    "payment\u00a0declined for order 42",
    "ledger\u000bsync failed\u2028retrying in 5s",
    "render failed: expected <num> got 5 in <b>bold</b> at x<ip>y",
    "接続に失敗しました: 10.0.0.12:5432 (試行 3)",
    "😀 checkout broke for cart 99 😀",
    "quota 100% used: _all_ \\ tenants 'acme' \"beta\"",
    "GET https://api.example.com/v1/orders?id=5 failed for ops.team@example.com at 2026-08-20T10:00:00.123Z",
    "trace 4bf92f3577b34da6a3ce929d0e0e4736 rejected: deadbeefdeadbeef00",
  ];

  // Cut at 300 characters, in or around `<timestamp>` and `<num>`.
  for (let length: number = 280; length <= 300; length++) {
    bodies.push(`${"z".repeat(length)}2026-08-20T10:00:00.123Z then more`);
    bodies.push(`${"q".repeat(length)} 12345 tail`);
  }

  // Long enough to cut inside a run of the body.
  bodies.push(`${"word ".repeat(70)}end`);

  return bodies;
}

function fixtureLogs(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < DECLINED_ROWS; index++) {
    const bucket: number = index % 6;
    /*
     * A third have no trace; the rest share one with the line beside them,
     * in one resource: dozens of traces of two, of which the page keeps ten.
     */
    const traced: boolean = index % 3 !== 0;
    const onHost: boolean = index % 5 === 0;

    rows.push(
      logRow({
        serviceId: onHost ? WEB_HOST : CHECKOUT,
        serviceType: onHost ? "Host" : "Service",
        time: atBucket(bucket, MINUTE + index * 1000),
        severity: LogSeverity.Error,
        body: `Payment provider returned 402: card declined for order ${uuidOf(index)}`,
        traceId: traced
          ? `${onHost ? "aa" : "bb"}${hex(Math.floor(index / 3), 30)}`
          : undefined,
        attributes: {
          region: index % 4 === 0 ? "us" : "eu",
          "host.name": `web-${index % 3}`,
          // One of each: the page keeps the latest seen of them.
          "request.id": uuidOf(index + 100000),
        },
      }),
    );
  }

  // The same message at Information: not an error, never counted.
  for (let index: number = 0; index < 50; index++) {
    rows.push(
      logRow({
        serviceId: CHECKOUT,
        serviceType: "Service",
        time: atBucket(index % 6, 2 * MINUTE + index * 1000),
        severity: LogSeverity.Information,
        body: `Payment provider returned 402: card declined for order ${uuidOf(index)}`,
      }),
    );
  }

  for (let bucket: number = 0; bucket < 8; bucket++) {
    for (let index: number = 0; index < TIMEOUT_ROWS_PER_BUCKET; index++) {
      rows.push(
        logRow({
          serviceId: CHECKOUT,
          serviceType: "Service",
          time: atBucket(bucket, 3 * MINUTE + index * 1000),
          severity: LogSeverity.Error,
          body: `upstream timed out after ${100 + index}ms`,
        }),
      );
    }
  }

  trickyBodies().forEach((body: string, index: number): void => {
    for (const copy of [0, 1]) {
      rows.push(
        logRow({
          serviceId: CHECKOUT,
          serviceType: "Service",
          time: atBucket(7, 4 * MINUTE + index * 1000 + copy * 500),
          severity: LogSeverity.Error,
          body,
        }),
      );
    }
  });

  return rows;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
): Promise<void> {
  const model: AnalyticsBaseModel = new Log();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: Log as unknown as { new (): AnalyticsBaseModel },
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface Connection {
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

const logService: AnalyticsDatabaseService<AnalyticsBaseModel> =
  LogService as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>;

function useConnection(connection: Connection): void {
  logService.database = connection.database;
  logService.databaseClient = connection.client;
  logService.ingestDatabase = connection.database;
  logService.ingestDatabaseClient = connection.client;
}

async function rowsOf(statement: Statement): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } =
    await logService.executeQuery(statement);
  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

function request(pattern: string): ErrorPatternTimelineRequest {
  return {
    projectId: PROJECT_ID,
    startTime: WINDOW_START,
    endTime: NOW,
    pattern,
    bucketSizeInMinutes: 15,
  };
}

/*
 * The pattern's error rows in the window, as the panels' own reads found
 * them: equality on the expression alone, no words asked for first.
 */
function patternRows(select: string, pattern: string, tail: string): Statement {
  const statement: Statement = new Statement();

  statement.append(select);
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: PROJECT_ID,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: WINDOW_START,
    }} AND time <= ${{
      type: TableColumnType.Date,
      value: NOW,
    }} AND severityText IN ('Error', 'Fatal') AND `,
  );
  statement.append(buildLogErrorPatternExpression());
  statement.append(
    SQL` = ${{
      type: TableColumnType.Text,
      value: pattern,
    }}`,
  );
  statement.append(tail);

  return statement;
}

integration("An error pattern's detail, against ClickHouse", () => {
  let current: Connection;
  let older: Connection | null = null;
  let original: Record<string, unknown> = {};

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 60000,
      compression: { request: true, response: true },
    };

    const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
    // Connecting creates the database.
    const client: ClickhouseClient = await clickhouse.connect(options);

    current = { database: clickhouse, client };

    await createTable(client, clickhouse);

    await client.insert({
      table: `${database}.${new Log().tableName}`,
      values: fixtureLogs(),
      format: "JSONEachRow",
    });

    // The older analyzer, under whichever of its names this server knows.
    const found: { json: () => Promise<unknown> } = await client.query({
      query:
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      format: "JSONEachRow",
    });
    const [setting] = (await found.json()) as Array<{ name: string }>;

    if (setting) {
      const olderOptions: ClickHouseClientConfigOptions = {
        ...options,
        clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
      };
      const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        olderOptions,
      );

      older = {
        database: olderDatabase,
        client: await olderDatabase.connect(olderOptions),
      };
    }

    original = {
      database: logService.database,
      databaseClient: logService.databaseClient,
      ingestDatabase: logService.ingestDatabase,
      ingestDatabaseClient: logService.ingestDatabaseClient,
    };

    useConnection(current);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    useConnection(current);
  });

  afterAll(async (): Promise<void> => {
    Object.assign(logService, original);

    if (current) {
      await current.client.command({
        query: `DROP DATABASE IF EXISTS ${database}`,
      });
      await current.database.disconnect();
    }

    if (older) {
      await older.database.disconnect();
    }
  });

  // Each check, on the default analyzer and on the older one.
  async function onBothAnalyzers(check: () => Promise<void>): Promise<void> {
    useConnection(current);
    await check();

    if (older) {
      useConnection(older);
      await check();
      useConnection(current);
    }
  }

  // Every error pattern in the window, with how many lines it groups.
  async function everyPattern(): Promise<
    Array<{ pattern: string; count: number }>
  > {
    const statement: Statement = new Statement();

    statement.append("SELECT ");
    statement.append(buildLogErrorPatternExpression());
    statement.append(
      SQL` AS pattern, count() AS cnt FROM LogItemV3 WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: PROJECT_ID,
      }} AND severityText = 'Error' GROUP BY pattern ORDER BY pattern`,
    );

    return (await rowsOf(statement)).map(
      (row: JSONObject): { pattern: string; count: number } => {
        return { pattern: String(row["pattern"]), count: Number(row["cnt"]) };
      },
    );
  }

  test("the words a read asks for are in every body, as ClickHouse normalizes it", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const statement: Statement = new Statement();

      statement.append("SELECT ifNull(body, '') AS rawBody, ");
      statement.append(buildLogErrorPatternExpression());
      statement.append(
        SQL` AS pattern FROM LogItemV3 WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: PROJECT_ID,
        }}`,
      );

      const rows: Array<JSONObject> = await rowsOf(statement);
      const missing: Array<string> = [];

      expect(rows.length).toBeGreaterThan(DECLINED_ROWS);

      for (const row of rows) {
        const body: string = String(row["rawBody"]);

        for (const run of getErrorPatternLiteralRuns(String(row["pattern"]))) {
          if (!body.includes(run)) {
            missing.push(`${JSON.stringify(run)} in ${JSON.stringify(body)}`);
          }
        }
      }

      expect(missing).toEqual([]);
    });
  });

  test("every pattern, asked for its words first, still finds each of its lines", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const patterns: Array<{ pattern: string; count: number }> =
        await everyPattern();

      // The tricky bodies' patterns, some of them cut, are all here.
      expect(patterns.length).toBeGreaterThan(40);
      expect(
        patterns.some((row: { pattern: string }): boolean => {
          return CUT_INSIDE_A_PLACEHOLDER.test(row.pattern);
        }),
      ).toBe(true);

      for (const { pattern, count } of patterns) {
        const prefilter: Statement | null =
          buildLogErrorPatternPrefilter(pattern);
        const statement: Statement = new Statement();

        statement.append(
          SQL`SELECT count() AS cnt FROM LogItemV3 WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: PROJECT_ID,
          }} AND severityText = 'Error'`,
        );

        if (prefilter) {
          statement.append(" AND ");
          statement.append(prefilter);
        }

        statement.append(" AND ");
        statement.append(buildLogErrorPatternExpression());
        statement.append(
          SQL` = ${{
            type: TableColumnType.Text,
            value: pattern,
          }}`,
        );

        const [row] = await rowsOf(statement);

        expect({ pattern, count: Number(row?.["cnt"]) }).toEqual({
          pattern,
          count,
        });
      }
    });
  });

  test("one read answers the four panels the four reads did", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const occurrences: ErrorPatternOccurrences =
        await LogAggregationService.getErrorPatternOccurrences(
          request(DECLINED_PATTERN),
        );

      const timeline: Array<JSONObject> = await rowsOf(
        patternRows(
          "SELECT toString(toStartOfInterval(time, INTERVAL 900 SECOND)) AS bucketStart, count() AS cnt FROM LogItemV3",
          DECLINED_PATTERN,
          " GROUP BY bucketStart ORDER BY bucketStart",
        ),
      );
      const resources: Array<JSONObject> = await rowsOf(
        patternRows(
          "SELECT toString(primaryEntityId) AS resourceId, any(ifNull(primaryEntityType, '')) AS resourceType, count() AS cnt, toString(max(time)) AS lastSeen FROM LogItemV3",
          DECLINED_PATTERN,
          " GROUP BY resourceId ORDER BY cnt DESC, max(time) DESC, resourceId ASC LIMIT 10",
        ),
      );
      const traces: Array<JSONObject> = await rowsOf(
        patternRows(
          "SELECT ifNull(traceId, '') AS patternTraceId, count() AS cnt, toString(max(time)) AS lastSeen, any(toString(primaryEntityId)) AS resourceId FROM LogItemV3",
          DECLINED_PATTERN,
          " AND ifNull(traceId, '') != '' GROUP BY patternTraceId ORDER BY cnt DESC, max(time) DESC, patternTraceId ASC LIMIT 10",
        ),
      );
      const attributes: Array<JSONObject> = await rowsOf(
        patternRows(
          "SELECT attributeKey, attributeValue, count() AS cnt FROM (SELECT time, attributes FROM LogItemV3",
          DECLINED_PATTERN,
          ") ARRAY JOIN mapKeys(attributes) AS attributeKey, mapValues(attributes) AS attributeValue GROUP BY attributeKey, attributeValue ORDER BY cnt DESC, max(time) DESC, attributeKey ASC, attributeValue ASC LIMIT 10",
        ),
      );

      // Six buckets of fifty: the Information lines are not counted.
      expect(occurrences.timeline).toHaveLength(6);
      expect(
        occurrences.timeline.reduce(
          (sum: number, point: { count: number }): number => {
            return sum + point.count;
          },
          0,
        ),
      ).toBe(DECLINED_ROWS);
      expect(occurrences.timeline).toEqual(
        timeline.map((row: JSONObject) => {
          return {
            time: String(row["bucketStart"]),
            count: Number(row["cnt"]),
          };
        }),
      );

      expect(occurrences.resources).toEqual(
        resources.map((row: JSONObject) => {
          return {
            resourceId: String(row["resourceId"]),
            resourceType: String(row["resourceType"]),
            count: Number(row["cnt"]),
            lastSeenAt: String(row["lastSeen"]),
          };
        }),
      );
      expect(
        occurrences.resources.map((resource: { resourceType: string }) => {
          return resource.resourceType;
        }),
      ).toEqual(["Service", "Host"]);

      expect(occurrences.traces).toEqual(
        traces.map((row: JSONObject) => {
          return {
            traceId: String(row["patternTraceId"]),
            count: Number(row["cnt"]),
            lastSeenAt: String(row["lastSeen"]),
            resourceId: String(row["resourceId"]),
          };
        }),
      );

      expect(occurrences.attributes).toEqual(
        attributes.map((row: JSONObject) => {
          return {
            key: String(row["attributeKey"]),
            value: String(row["attributeValue"]),
            count: Number(row["cnt"]),
          };
        }),
      );
      // The most common first, each tie the latest seen first.
      expect(
        occurrences.attributes.map(
          (attribute: { key: string; value: string }): string => {
            return `${attribute.key}=${attribute.value}`;
          },
        ),
      ).toEqual([
        "region=eu",
        "host.name=web-2",
        "host.name=web-1",
        "host.name=web-0",
        "region=us",
        ...attributes.slice(5).map((row: JSONObject): string => {
          return `request.id=${String(row["attributeValue"])}`;
        }),
      ]);
    });
  });

  test("of the traces carrying it as often, the latest seen are kept", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const traces: Array<ErrorPatternTrace> = (
        await LogAggregationService.getErrorPatternOccurrences(
          request(DECLINED_PATTERN),
        )
      ).traces;

      expect(traces).toHaveLength(10);

      for (let index: number = 1; index < traces.length; index++) {
        const before: ErrorPatternTrace = traces[index - 1]!;
        const after: ErrorPatternTrace = traces[index]!;

        expect(before.count).toBeGreaterThanOrEqual(after.count);

        if (before.count === after.count) {
          expect(before.lastSeenAt >= after.lastSeenAt).toBe(true);
        }
      }
    });
  });

  test("the detail: every section, the co-occurring patterns in its buckets only, its newest lines", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const detail: ErrorPatternDetail =
        await LogAggregationService.getErrorPatternDetail(
          request(DECLINED_PATTERN),
        );

      expect(detail.failedReads).toEqual([]);
      expect(detail.timeline).toHaveLength(6);
      expect(detail.resources).toHaveLength(2);
      expect(detail.traces).toHaveLength(10);
      expect(detail.attributes.length).toBeGreaterThan(0);

      // The timeouts of buckets 0 to 5, not those of 6 and 7.
      expect(detail.coOccurringPatterns).toEqual([
        expect.objectContaining({
          pattern: TIMEOUT_PATTERN,
          count: 6 * TIMEOUT_ROWS_PER_BUCKET,
        }),
      ]);

      expect(detail.samples).toHaveLength(10);
      for (const sample of detail.samples) {
        expect(sample.body).toMatch(
          /^Payment provider returned 402: card declined/,
        );
        expect(sample.severityText).toBe("Error");
      }
      const times: Array<string> = detail.samples.map(
        (sample: { time: string }): string => {
          return sample.time;
        },
      );
      expect(times).toEqual([...times].sort().reverse());
    });
  });

  test("a cut pattern's detail finds its lines", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      const cut: Array<{ pattern: string; count: number }> = (
        await everyPattern()
      ).filter((row: { pattern: string }): boolean => {
        return Array.from(row.pattern).length === 300;
      });

      expect(cut.length).toBeGreaterThan(10);

      for (const { pattern, count } of cut) {
        const occurrences: ErrorPatternOccurrences =
          await LogAggregationService.getErrorPatternOccurrences(
            request(pattern),
          );

        expect({
          pattern,
          count: occurrences.timeline.reduce(
            (sum: number, point: { count: number }): number => {
              return sum + point.count;
            },
            0,
          ),
        }).toEqual({ pattern, count });
      }
    });
  });

  test("a pattern no line holds answers empty panels", async () => {
    await onBothAnalyzers(async (): Promise<void> => {
      expect(
        await LogAggregationService.getErrorPatternDetail(
          request("nothing like this happened <num> times"),
        ),
      ).toEqual({
        timeline: [],
        attributes: [],
        resources: [],
        traces: [],
        coOccurringPatterns: [],
        samples: [],
        failedReads: [],
      });
    });
  });
});

describe("Log error pattern detail ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
