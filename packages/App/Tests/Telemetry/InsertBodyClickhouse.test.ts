import fs from "fs";
import path from "path";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "Common/Models/AnalyticsModels/Index";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import {
  getContentEncoding,
  readInsertBodyCompression,
} from "Common/Server/Utils/AnalyticsDatabase/InsertBodyCompression";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import Route from "Common/Types/API/Route";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "Common/Tests/Helpers/SeededRandom";

/*
 * ------------------------------------------------------------------
 * THE ROWS CLICKHOUSE STORES, THROUGH THE INSERT BODY (#6086, #12225).
 *
 * insertJsonRows writes its body in pieces and sends it through exec()
 * (#6086), and writes it as JSONCompactEachRowWithNames: the columns named
 * once, then each row as an array of its values (#12225). Here the same
 * rows go into ClickHouse both through insertJsonRows and as
 * client.insert() writes them, JSONEachRow, into twin tables. What
 * ClickHouse then holds is read back as JSONEachRow and compared byte for
 * byte:
 *
 *   - the rows ingest builds for every OTLP shape - logs, spans, metric
 *     points and exceptions, the expected rows of IngestRowsByteForByte -
 *     as they are, and with keys left out of half of them. Those keys
 *     include a column with a DEFAULT that reads other columns
 *     (isEntrySpan, monitorStepId), Nullable columns, and columns that are
 *     neither, each of which a row then holds as a null;
 *   - rows made up for every analytics table a row is inserted into, from
 *     its columns: every key, and then keys left out at random, in any
 *     order;
 *   - a Nullable column with a DEFAULT, where a null would be stored as
 *     NULL. Rows that leave it out go as JSONEachRow, and keep the DEFAULT;
 *   - keys the table does not have, which ClickHouse skips either way;
 *   - CLICKHOUSE_INSERT_JSON_COMPACT=false, which sends JSONEachRow;
 *   - each way the body can be compressed (#12228): zstd, the default,
 *     which every other insert here uses; gzip at level 1; and none, as
 *     the compose files send it.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18125:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Telemetry/InsertBodyClickhouse.test.ts
 *
 * The App Test workflow provides the server.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `insert_body_test_${process.pid}_${Date.now()}`;

const COMPACT: string = "JSONCompactEachRowWithNames";

const GOLDEN_DIR: string = path.join(
  __dirname,
  "Fixtures",
  "IngestRowsByteForByte",
);

// The rows of every table in the golden files, by table name.
function goldenRows(): Map<string, Array<JSONObject>> {
  const byTable: Map<string, Array<JSONObject>> = new Map();

  for (const file of fs.readdirSync(GOLDEN_DIR)) {
    let table: string | null = null;

    for (const line of fs
      .readFileSync(path.join(GOLDEN_DIR, file), "utf-8")
      .split("\n")) {
      const header: RegExpMatchArray | null = line.match(/^# (\S+) \(/);

      if (header) {
        table = header[1]!;
        continue;
      }

      if (line && table) {
        const rows: Array<JSONObject> = byTable.get(table) || [];
        rows.push(JSON.parse(line) as JSONObject);
        byTable.set(table, rows);
      }
    }
  }

  return byTable;
}

/*
 * A Nullable column with a DEFAULT - which no model has today (see
 * StatementGeneratorNullSameAsLeftOut) - beside a Nullable column, and a
 * column that is not Nullable with a DEFAULT that reads another column.
 */
class NullableDefaultModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: "CompactInsertNullableDefault",
      singularName: "Compact Insert Row",
      pluralName: "Compact Insert Rows",
      tableColumns: [
        new AnalyticsTableColumn({
          key: "projectId",
          title: "Project",
          description: "A project.",
          required: true,
          type: TableColumnType.ObjectID,
        }),
        new AnalyticsTableColumn({
          key: "label",
          title: "Label",
          description: "Nullable, with a DEFAULT.",
          required: false,
          type: TableColumnType.Text,
          defaultExpression: "concat('default for ', projectId)",
        }),
        new AnalyticsTableColumn({
          key: "plain",
          title: "Plain",
          description: "Nullable, no DEFAULT.",
          required: false,
          type: TableColumnType.Text,
        }),
        new AnalyticsTableColumn({
          key: "computed",
          title: "Computed",
          description: "Not Nullable, with a DEFAULT that reads projectId.",
          required: true,
          type: TableColumnType.Text,
          defaultExpression: "concat(projectId, ' computed')",
        }),
      ],
      crudApiPath: new Route("/compact-insert"),
      primaryKeys: ["_id"],
      sortKeys: ["_id"],
      partitionKey: "toYYYYMM(createdAt)",
      tableEngine: AnalyticsTableEngine.MergeTree,
    });
  }
}

interface Connection {
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}

async function connect(databaseName: string): Promise<Connection> {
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
    database: databaseName,
    request_timeout: 60000,
    // As the App's pools send them.
    compression: { request: true, response: true },
  };

  // connect() creates the database.
  const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
  const client: ClickhouseClient = await clickhouse.connect(options);

  return { clickhouse: clickhouse, client: client };
}

async function createTable(
  connection: Connection,
  modelType: { new (): AnalyticsBaseModel },
  tableName: string,
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: connection.clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await connection.client.command({
    query: `CREATE TABLE ${tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS allow_nullable_key = 1`,
    query_params: columns.query_params,
  });
}

// What a table holds, as ClickHouse writes it out: JSONEachRow by _id.
async function stored(
  connection: Connection,
  tableName: string,
): Promise<string> {
  const result: { text: () => Promise<string> } =
    (await connection.client.query({
      query: `SELECT * FROM ${tableName} ORDER BY _id`,
      format: "JSONEachRow",
    })) as unknown as { text: () => Promise<string> };

  return await result.text();
}

function serviceFor(
  connection: Connection,
  modelType: { new (): AnalyticsBaseModel },
): AnalyticsDatabaseService<AnalyticsBaseModel> {
  return new AnalyticsDatabaseService<AnalyticsBaseModel>({
    modelType: modelType,
    database: connection.clickhouse,
    ingestDatabase: connection.clickhouse,
  });
}

type ExecSpy = SpyInstance<
  (
    ...args: Parameters<ClickhouseClient["exec"]>
  ) => ReturnType<ClickhouseClient["exec"]>
>;

// The format of each insert the client was asked to send.
function insertFormats(spy: ExecSpy): Array<string> {
  return spy.mock.calls
    .map((call: Parameters<ClickhouseClient["exec"]>) => {
      return call[0].query;
    })
    .filter((query: string) => {
      return query.startsWith("INSERT INTO ");
    })
    .map((query: string) => {
      return query.replace(/^INSERT INTO \S+ FORMAT /, "");
    });
}

/*
 * The client insertJsonRows sends its body through: the pool's insert body
 * client for the compression this environment asks for (#12228).
 */
function insertBodyClientOf(connection: Connection): ClickhouseClient {
  const client: ClickhouseClient | null =
    connection.clickhouse.getInsertBodyClient(
      connection.client,
      getContentEncoding(readInsertBodyCompression()),
    );

  if (!client) {
    throw new Error("The pool gave no insert body client for its own client");
  }

  return client;
}

/*
 * The rows through insertJsonRows into `table`, and through client.insert()
 * as JSONEachRow into its twin, `${table}_byClient`, both waiting for the
 * flush so a refused row fails here. Returns the formats insertJsonRows
 * sent.
 */
async function insertBothWays(data: {
  connection: Connection;
  service: AnalyticsDatabaseService<AnalyticsBaseModel>;
  table: string;
  rows: Array<JSONObject>;
}): Promise<Array<string>> {
  const spy: ExecSpy = jest.spyOn(insertBodyClientOf(data.connection), "exec");
  let formats: Array<string>;

  try {
    await data.service.insertJsonRows(data.rows, {
      clickhouseSettings: { wait_for_async_insert: 1 },
    });
    formats = insertFormats(spy);
  } finally {
    spy.mockRestore();
  }

  await data.connection.client.insert({
    table: `${data.table}_byClient`,
    values: data.rows,
    format: "JSONEachRow",
    clickhouse_settings: { async_insert: 1, wait_for_async_insert: 1 },
  });

  return formats;
}

async function expectStoredAlike(
  connection: Connection,
  table: string,
  rowCount: number,
): Promise<void> {
  const byService: string = await stored(connection, table);
  const byClient: string = await stored(connection, `${table}_byClient`);

  expect(byService.split("\n").filter(Boolean)).toHaveLength(rowCount);
  expect(byService).toBe(byClient);
}

// The same rows, with `keys` left out of every other one.
function leavingOut(
  rows: Array<JSONObject>,
  keys: Array<string>,
): Array<JSONObject> {
  return rows.map((row: JSONObject, index: number) => {
    const copy: JSONObject = { ...row };
    if (index % 2 === 1) {
      for (const key of keys) {
        delete copy[key];
      }
    }
    return copy;
  });
}

interface GoldenTable {
  table: string;
  modelType: { new (): AnalyticsBaseModel };
  /*
   * Keys left out of half the rows: a DEFAULT that reads other columns, a
   * Nullable column, and a column that is neither.
   */
  leftOut: Array<string>;
}

const GOLDEN_TABLES: Array<GoldenTable> = [
  {
    table: "LogItemV3",
    modelType: Log,
    leftOut: ["traceId", "observedTimeUnixNano", "severityText"],
  },
  {
    table: "SpanItemV3",
    modelType: Span,
    leftOut: ["isEntrySpan", "parentSpanId", "sessionId", "llmIssues"],
  },
  {
    table: "MetricItemV3",
    modelType: Metric,
    leftOut: ["startTime", "startTimeUnixNano", "bucketCounts", "scale"],
  },
  {
    table: "ExceptionItemV3",
    modelType: ExceptionInstance,
    leftOut: ["duplicateOf", "stackTrace", "spanStatusCode"],
  },
];

integration(
  "insertJsonRows stores the rows client.insert() stored, byte for byte",
  () => {
    let connection: Connection;

    const savedCompact: string | undefined =
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];

    beforeAll(async (): Promise<void> => {
      connection = await connect(database);
    });

    afterEach(() => {
      if (savedCompact === undefined) {
        delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
      } else {
        process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = savedCompact;
      }
    });

    afterAll(async (): Promise<void> => {
      if (connection) {
        await connection.client.command({
          query: `DROP DATABASE IF EXISTS ${database}`,
        });
        await connection.clickhouse.disconnect();
      }
    });

    async function twinTables(
      modelType: { new (): AnalyticsBaseModel },
      table: string,
    ): Promise<void> {
      await createTable(connection, modelType, table);
      await createTable(connection, modelType, `${table}_byClient`);
    }

    test.each(
      GOLDEN_TABLES.map((entry: GoldenTable) => {
        return [entry.table, entry] as [string, GoldenTable];
      }),
    )(
      "%s: the rows ingest builds, compact",
      async (_table: string, entry: GoldenTable): Promise<void> => {
        const rows: Array<JSONObject> | undefined = goldenRows().get(
          entry.table,
        );

        expect(rows?.length || 0).toBeGreaterThan(0);

        await twinTables(entry.modelType, entry.table);

        const formats: Array<string> = await insertBothWays({
          connection: connection,
          service: serviceFor(connection, entry.modelType),
          table: entry.table,
          rows: rows!,
        });

        expect(formats).toEqual([COMPACT]);
        await expectStoredAlike(connection, entry.table, rows!.length);
      },
    );

    test.each(
      GOLDEN_TABLES.map((entry: GoldenTable) => {
        return [entry.table, entry] as [string, GoldenTable];
      }),
    )(
      "%s: the same rows with keys left out of half of them, a null in each",
      async (_table: string, entry: GoldenTable): Promise<void> => {
        const model: AnalyticsBaseModel = new entry.modelType();
        const golden: Array<JSONObject> = goldenRows().get(entry.table)!;

        for (const key of entry.leftOut) {
          // Each is a column of the table, and a key the golden rows write.
          expect([key, Boolean(model.getTableColumn(key))]).toEqual([
            key,
            true,
          ]);
          expect([
            key,
            golden.some((row: JSONObject) => {
              return Object.prototype.hasOwnProperty.call(row, key);
            }),
          ]).toEqual([key, true]);
        }

        const rows: Array<JSONObject> = leavingOut(golden, entry.leftOut);
        const table: string = `${entry.table}_leftOut`;

        await twinTables(entry.modelType, table);

        // The service inserts into the model's table: point it at this one.
        const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
          serviceFor(connection, entry.modelType);
        (service.model as unknown as { tableName: string }).tableName = table;

        const formats: Array<string> = await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: rows,
        });

        expect(formats).toEqual([COMPACT]);
        await expectStoredAlike(connection, table, rows.length);
      },
    );

    test("a Nullable column with a DEFAULT: rows that leave it out go as JSONEachRow, and keep the DEFAULT", async () => {
      const table: string = new NullableDefaultModel().tableName;
      await twinTables(NullableDefaultModel, table);

      const service: AnalyticsDatabaseService<AnalyticsBaseModel> = serviceFor(
        connection,
        NullableDefaultModel,
      );

      const rows: Array<JSONObject> = Array.from(
        { length: 6 },
        (_unused: unknown, index: number): JSONObject => {
          return {
            _id: `row-${index}`,
            projectId: `project-${index}`,
            label: `label ${index}`,
            plain: `plain ${index}`,
            computed: `computed ${index}`,
          };
        },
      );

      // Left out of some rows: label - which a null would make NULL.
      const withoutLabel: Array<JSONObject> = leavingOut(rows, ["label"]);
      expect(
        await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: withoutLabel,
        }),
      ).toEqual(["JSONEachRow"]);

      // Left out of some rows: the other two - each a null, the same.
      const withoutOthers: Array<JSONObject> = leavingOut(rows, [
        "plain",
        "computed",
      ]).map((row: JSONObject) => {
        return { ...row, _id: `${row["_id"]}-b` };
      });
      expect(
        await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: withoutOthers,
        }),
      ).toEqual([COMPACT]);

      await expectStoredAlike(connection, table, 12);

      const result: { json: () => Promise<Array<JSONObject>> } =
        (await connection.client.query({
          query: `SELECT _id, label, plain, computed FROM ${table} WHERE _id IN ('row-1', 'row-1-b') ORDER BY _id`,
          format: "JSONEachRow",
        })) as unknown as { json: () => Promise<Array<JSONObject>> };

      expect(await result.json()).toEqual([
        {
          _id: "row-1",
          label: "default for project-1",
          plain: "plain 1",
          computed: "computed 1",
        },
        {
          _id: "row-1-b",
          label: "label 1",
          plain: null,
          computed: "project-1 computed",
        },
      ]);
    });

    test("a key the table does not have is skipped either way: in every row compact, in some as JSONEachRow", async () => {
      const table: string = "LogItemV3_unknownKeys";
      await twinTables(Log, table);

      const service: AnalyticsDatabaseService<AnalyticsBaseModel> = serviceFor(
        connection,
        Log,
      );
      (service.model as unknown as { tableName: string }).tableName = table;

      const rows: Array<JSONObject> = goldenRows().get("LogItemV3")!;

      expect(
        await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: rows.slice(0, 20).map((row: JSONObject) => {
            return { ...row, notAColumn: "skipped" };
          }),
        }),
      ).toEqual([COMPACT]);

      expect(
        await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: rows.slice(20).map((row: JSONObject, index: number) => {
            return index % 2 === 0 ? { ...row, notAColumn: "skipped" } : row;
          }),
        }),
      ).toEqual(["JSONEachRow"]);

      await expectStoredAlike(connection, table, rows.length);
    });

    test("CLICKHOUSE_INSERT_JSON_COMPACT=false sends JSONEachRow", async () => {
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";

      const table: string = "SpanItemV3_switchedOff";
      await twinTables(Span, table);

      const service: AnalyticsDatabaseService<AnalyticsBaseModel> = serviceFor(
        connection,
        Span,
      );
      (service.model as unknown as { tableName: string }).tableName = table;

      const rows: Array<JSONObject> = goldenRows().get("SpanItemV3")!;

      expect(
        await insertBothWays({
          connection: connection,
          service: service,
          table: table,
          rows: rows,
        }),
      ).toEqual(["JSONEachRow"]);
      await expectStoredAlike(connection, table, rows.length);
    });
  },
);

/*
 * The same rows, whichever way insertJsonRows compresses the body (#12228):
 * zstd, the default (every insert above goes so); gzip at level 1; none,
 * through a client that leaves the body as it is; and none again where
 * request compression is off, as the compose files have it. Each goes
 * through the pool's insert body client for its encoding. A body ClickHouse
 * could not read - compressed one way and named another, or named zstd and
 * sent as it is - fails the insert, and ClickHouse stores what client.insert()
 * stored.
 */
const CODECS: Array<{
  name: string;
  env: Record<string, string>;
  encoding: string | null;
}> = [
  { name: "zstd", env: {}, encoding: "zstd" },
  {
    name: "gzip",
    env: { CLICKHOUSE_INSERT_COMPRESSION: "gzip" },
    encoding: "gzip",
  },
  {
    name: "none",
    env: { CLICKHOUSE_INSERT_COMPRESSION: "none" },
    encoding: null,
  },
  {
    name: "request compression off",
    env: { CLICKHOUSE_COMPRESSION_REQUEST: "false" },
    encoding: null,
  },
];

const COMPRESSION_VARIABLES: Array<string> = [
  "CLICKHOUSE_INSERT_COMPRESSION",
  "CLICKHOUSE_COMPRESSION_REQUEST",
];

integration(
  "insertJsonRows stores the same rows whichever way it compresses the body",
  () => {
    const codecDatabase: string = `${database}_codecs`;
    let connection: Connection;

    const saved: Record<string, string | undefined> = {};

    function useEnvironment(env: Record<string, string>): void {
      for (const key of COMPRESSION_VARIABLES) {
        delete process.env[key];
      }
      Object.assign(process.env, env);
    }

    beforeAll(async (): Promise<void> => {
      for (const key of COMPRESSION_VARIABLES) {
        saved[key] = process.env[key];
      }
      connection = await connect(codecDatabase);
    });

    afterEach(() => {
      for (const key of COMPRESSION_VARIABLES) {
        if (saved[key] === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = saved[key];
        }
      }
    });

    afterAll(async (): Promise<void> => {
      if (connection) {
        await connection.client.command({
          query: `DROP DATABASE IF EXISTS ${codecDatabase}`,
        });
        await connection.clickhouse.disconnect();
      }
    });

    test.each(
      CODECS.map((codec: (typeof CODECS)[number]) => {
        return [codec.name, codec] as [string, (typeof CODECS)[number]];
      }),
    )(
      "%s: the rows ingest builds, as an async insert and as a synchronous one",
      async (name: string, codec: (typeof CODECS)[number]): Promise<void> => {
        useEnvironment(codec.env);

        expect(getContentEncoding(readInsertBodyCompression())).toBe(
          codec.encoding,
        );

        const table: string = `SpanItemV3_${name.replace(/\W+/g, "_")}`;
        await createTable(connection, Span, table);
        await createTable(connection, Span, `${table}_byClient`);

        const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
          serviceFor(connection, Span);
        (service.model as unknown as { tableName: string }).tableName = table;

        /*
         * One of each _id: the rows go in two inserts here, and what each
         * table holds is read back by _id, so rows sharing one (the golden
         * files' scrubbed twins) could come back in either order.
         */
        const seen: Set<string> = new Set();
        const rows: Array<JSONObject> = goldenRows()
          .get("SpanItemV3")!
          .filter((row: JSONObject): boolean => {
            const id: string = String(row["_id"]);
            if (seen.has(id)) {
              return false;
            }
            seen.add(id);
            return true;
          });
        const half: number = Math.floor(rows.length / 2);

        expect(half).toBeGreaterThan(5);

        // Async, as the fan-in writer sends it: through this encoding's client.
        expect(
          await insertBothWays({
            connection: connection,
            service: service,
            table: table,
            rows: rows.slice(0, half),
          }),
        ).toEqual([COMPACT]);

        // Synchronous, as an insert with a dedup token goes.
        const exec: ExecSpy = jest.spyOn(
          insertBodyClientOf(connection),
          "exec",
        );

        try {
          await service.insertJsonRows(rows.slice(half), {
            dedupToken: `codec-${name}`,
          });
          expect(insertFormats(exec)).toEqual([COMPACT]);
        } finally {
          exec.mockRestore();
        }

        await connection.client.insert({
          table: `${table}_byClient`,
          values: rows.slice(half),
          format: "JSONEachRow",
        });

        await expectStoredAlike(connection, table, rows.length);
      },
    );

    test("each encoding has its own client, and none of them is the pool's own, which gzips", () => {
      const own: ClickhouseClient = connection.client;
      const clients: Array<ClickhouseClient | null> = [
        connection.clickhouse.getInsertBodyClient(own, "zstd"),
        connection.clickhouse.getInsertBodyClient(own, "gzip"),
        connection.clickhouse.getInsertBodyClient(own, null),
      ];

      for (const client of clients) {
        expect(client).toBeTruthy();
        expect(client).not.toBe(own);
      }
      expect(new Set(clients).size).toBe(3);
    });
  },
);

/*
 * Rows of every analytics table a row is inserted into: those with an _id
 * (the aggregate targets that views fill have none), made up from the
 * table's columns. A column of each type gets a value of that type, a
 * Nullable one a null now and then, and an aggregate's state none.
 */
const TEXTS: Array<string> = [
  "",
  "plain",
  "naïve café",
  "日本語のログ",
  "🚀 launch",
  'quotes " and \\ backslashes',
  "line\nbreak\ttab",
];

function madeUpValue(
  column: AnalyticsTableColumn,
  random: SeededRandom,
): JSONValue | null | undefined {
  if (
    column.type === TableColumnType.AggregateFunction ||
    column.simpleAggregateFunction
  ) {
    return undefined;
  }

  if (StatementGenerator.isNullableColumn(column) && random() < 0.15) {
    return null;
  }

  const text: () => string = (): string => {
    return TEXTS[random(TEXTS.length)]!;
  };
  const integer: (limit: number) => number = (limit: number): number => {
    return random(limit);
  };

  switch (column.type) {
    case TableColumnType.ObjectID:
    case TableColumnType.Text:
    case TableColumnType.IP:
    case TableColumnType.Port:
    case TableColumnType.JSON:
    case TableColumnType.JSONArray:
      return text();
    case TableColumnType.Boolean:
      return random() < 0.5;
    case TableColumnType.Number:
      return integer(2000000) - 1000000;
    case TableColumnType.BigNumber:
    case TableColumnType.LongNumber:
    case TableColumnType.UInt64:
      // Past 32 bits: a draw holds 32, so two of them.
      return integer(1000000) * 1000000 + integer(1000000);
    case TableColumnType.UInt8:
      return integer(256);
    case TableColumnType.Decimal:
      return Math.round((random() - 0.5) * 1000000) / 1000;
    case TableColumnType.Date:
      return "2026-10-17 10:11:12";
    case TableColumnType.DateTime64:
      return `2026-10-17 10:11:12.${String(integer(1000000000)).padStart(9, "0")}`;
    case TableColumnType.ArrayNumber:
    case TableColumnType.ArrayBigNumber:
      return [integer(1000), integer(1000)];
    case TableColumnType.ArrayDecimal:
      return [Math.round(random() * 1000) / 10];
    case TableColumnType.ArrayText:
      return [text(), text()];
    case TableColumnType.MapStringString:
      return { "service.name": text(), "k.8": text() };
    default:
      throw new Error(`No value made up for a ${column.type} column`);
  }
}

function madeUpRows(
  model: AnalyticsBaseModel,
  random: SeededRandom,
  count: number,
  leaveSomeOut: boolean,
): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < count; index++) {
    const columns: Array<AnalyticsTableColumn> = leaveSomeOut
      ? shuffled(model.tableColumns, random)
      : model.tableColumns;

    const row: JSONObject = {};

    for (const column of columns) {
      if (column.key === "_id") {
        row["_id"] =
          `${leaveSomeOut ? "b" : "a"}-${String(index).padStart(4, "0")}`;
        continue;
      }

      if (leaveSomeOut && random() < 0.25) {
        continue;
      }

      const value: JSONValue | null | undefined = madeUpValue(column, random);

      if (value !== undefined) {
        row[column.key] = value as JSONValue;
      }
    }

    rows.push(row);
  }

  return rows;
}

const INSERTED_MODELS: Array<{ new (): AnalyticsBaseModel }> =
  AnalyticsModels.filter((modelType: { new (): AnalyticsBaseModel }) => {
    return Boolean(new modelType().getTableColumn("_id"));
  });

integration(
  "every analytics table stores the same rows from insertJsonRows as from client.insert()",
  () => {
    const everyDatabase: string = `${database}_every`;
    let connection: Connection;

    beforeAll(async (): Promise<void> => {
      connection = await connect(everyDatabase);
    });

    afterAll(async (): Promise<void> => {
      if (connection) {
        await connection.client.command({
          query: `DROP DATABASE IF EXISTS ${everyDatabase}`,
        });
        await connection.clickhouse.disconnect();
      }
    });

    test("the tables a row is inserted into", () => {
      expect(INSERTED_MODELS.length).toBeGreaterThan(15);
      expect(
        INSERTED_MODELS.map((modelType: { new (): AnalyticsBaseModel }) => {
          return new modelType().tableName;
        }),
      ).toEqual(
        expect.arrayContaining([
          "LogItemV3",
          "SpanItemV3",
          "MetricItemV3",
          "ExceptionItemV3",
          "NetworkFlowV1",
          "CloudCostV1",
        ]),
      );
    });

    test.each(
      INSERTED_MODELS.map((modelType: { new (): AnalyticsBaseModel }) => {
        return [new modelType().tableName, modelType] as [
          string,
          { new (): AnalyticsBaseModel },
        ];
      }),
    )(
      "%s",
      async (
        table: string,
        modelType: { new (): AnalyticsBaseModel },
      ): Promise<void> => {
        const model: AnalyticsBaseModel = new modelType();
        const random: SeededRandom = seededRandom(12225);

        await createTable(connection, modelType, table);
        await createTable(connection, modelType, `${table}_byClient`);

        const service: AnalyticsDatabaseService<AnalyticsBaseModel> =
          serviceFor(connection, modelType);

        // Every key, in the model's order: the rows of one builder.
        expect(
          await insertBothWays({
            connection: connection,
            service: service,
            table: table,
            rows: madeUpRows(model, random, 30, false),
          }),
        ).toEqual([COMPACT]);

        // Keys left out at random, in any order.
        expect(
          await insertBothWays({
            connection: connection,
            service: service,
            table: table,
            rows: madeUpRows(model, random, 30, true),
          }),
        ).toEqual([COMPACT]);

        await expectStoredAlike(connection, table, 60);
      },
    );
  },
);

describe("InsertBodyClickhouse needs its server in CI", () => {
  test("TEST_CLICKHOUSE_URL is set wherever CI runs this suite", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
