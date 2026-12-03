import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import Span, { SpanKind } from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import LogService, {
  FindSecurityLogCandidatesData,
  SECURITY_LOG_SCAN_ORDER_COLUMNS,
} from "Common/Server/Services/LogService";
import { getClickhouseDatabaseName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  ArrivalPlace,
  readPageEnd,
} from "Common/Server/Utils/SecurityEvent/ArrivalPaging";
import {
  LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES,
  LOG_SCAN_PAGE_SIZE,
  LOG_SCAN_WINDOW_IN_SECONDS,
} from "Common/Server/Utils/SecurityEvent/LogScan/SecurityLogScanner";
import {
  TELEMETRY_SCAN_PAGE_SIZE,
  TELEMETRY_SCAN_PLANS,
} from "Common/Server/Utils/SecurityEvent/TelemetryScan/SecurityTelemetryScanner";
import {
  TRACE_SCAN_ORDER_COLUMNS,
  TelemetryScanWindow,
  buildFlowPairsStatement,
  buildTraceCandidatesStatement,
} from "Common/Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanStatements";
import {
  CREATED_AT_INDEX_NAME,
  INGESTED_AT_INDEX_NAME,
} from "Common/Types/AnalyticsDatabase/ArrivalIndex";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { SecurityTelemetrySourceKind } from "Common/Types/SecurityEvent/SecurityTelemetrySource";
import MaterializeSecurityScanArrivalIndexes from "../../FeatureSet/Workers/DataMigrations/MaterializeSecurityScanArrivalIndexes";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * The security scans' reads of what arrived (#12358), against a real
 * ClickHouse server.
 *
 * "Your logs" and the trace and flow scans of "Your OneUptime data" read,
 * every few minutes, what arrived in a window, whenever it happened: a
 * line written up to an hour before still counts. The tables are sorted by
 * when rows happened, so without an index of when they arrived each read
 * covered every row of the hour before its window; and a busy window read
 * a page at a time from an offset read the window up to each page again.
 *
 *   the cost          a window's read covers the granules of what arrived
 *                     in it - at most twice its rows in steady state, a
 *                     granule more for each row that arrived late - not
 *                     the hour before, and EXPLAIN shows the index doing it
 *   the pages         a window read a page at a time, each after the last
 *                     row of the page before, is every row of it once, in
 *                     order, however many arrived in one second; and reads
 *                     less than pages at an offset did
 *   a scan from       one that kept a count of rows goes on from it once,
 *   before #12358     then by place: still every row once
 *   the upgrade       MaterializeSecurityScanArrivalIndexes builds the index
 *                     for the parts of the days the scans read, and leaves
 *                     older days alone
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL:
 *
 *   docker run -d --rm --name scan-arrivals-ch -p 18358:8123 \
 *     -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18358 \
 *     npx jest Tests/Telemetry/SecurityScanArrivalsClickhouse.test.ts
 *
 * SECURITY_SCAN_ARRIVALS_COST_REPORT=1 prints what each read read. The
 * suite creates and drops only its own uniquely named database. The App
 * Test workflow provides the server, and the guard at the bottom fails the
 * run there if it ever goes missing; its ClickHouse versions job runs the
 * suite against 24.8, 25.3, 25.8 and 26.3 too.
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

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `security_scan_arrivals_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// What a part holds per granule, as the server is configured by default.
const GRANULE: number = 8192;

/*
 * Every busy table's rows arrived over the 75 minutes up to 10:00 UTC
 * yesterday, 4,000 a minute: the hour a window's read reaches back to and
 * a little more, inside one day's partition, wherever midnight is.
 */
const END: Date = new Date(
  Math.floor(Date.now() / DAY) * DAY - DAY + 10 * HOUR,
);
const SPAN_IN_MINUTES: number = 75;
const PER_MINUTE: number = 4000;
const ROWS: number = SPAN_IN_MINUTES * PER_MINUTE;

// The window a scan in step with its data reads: the last whole one before the settle.
const ARRIVED_AFTER: Date = new Date(
  END.getTime() - MINUTE - LOG_SCAN_WINDOW_IN_SECONDS * SECOND,
);
const ARRIVED_UNTIL: Date = new Date(END.getTime() - MINUTE);

// A project whose rows arrive within ten seconds, and one with a tail up to 50 minutes late.
const STEADY_PROJECT: ObjectID = ObjectID.generate();
const LATE_PROJECT: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();

const SSH_LINE: string =
  "sshd[4242]: Failed password for root from 203.0.113.7 port 51234 ssh2";
const ATTACK_URL: string =
  "https://shop.example/search?q=1 union select password from users";

type ConnectableService = {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
};

const logService: ConnectableService =
  LogService as unknown as ConnectableService;

let client: ClickhouseClient;

/*
 * Settings each measured read runs with: ClickHouse 25.8 to 26.7 keep the
 * granules a condition ruled out, and would make a read repeated with the
 * same filter look cheap.
 */
let measuringSettings: string = "";

const report: JSONObject = {};

function withSettings(query: string, settings: string): string {
  if (!settings) {
    return query;
  }

  return query.includes(" SETTINGS ")
    ? `${query}, ${settings}`
    : `${query} SETTINGS ${settings}`;
}

// The model's own table under a plain MergeTree (no Keeper on a disposable server).
async function createTable(data: {
  clickhouse: ClickhouseDatabase;
  modelType: { new (): AnalyticsBaseModel };
  tableName?: string | undefined;
  // An install from before #12358: the columns without these indexes.
  withoutIndexes?: Array<string> | undefined;
}): Promise<void> {
  const model: AnalyticsBaseModel = new data.modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: data.modelType,
      database: data.clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns.map((column: AnalyticsTableColumn) => {
      if (
        column.skipIndex &&
        (data.withoutIndexes || []).includes(column.skipIndex.name)
      ) {
        const copy: AnalyticsTableColumn = Object.create(
          Object.getPrototypeOf(column),
        );
        Object.assign(copy, column);
        copy.skipIndex = undefined;
        return copy;
      }

      return column;
    }),
  );

  await client.command({
    query: `CREATE TABLE ${database}.${data.tableName || model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

/*
 * `rows` log lines that arrived evenly over `spanInMs` from `start`, each
 * at some moment of its second - so a page's last line can fall anywhere
 * in one - and written up to ten seconds before it arrived; but one in
 * `lateOneIn` from two to fifty minutes before. Ids are time-ordered.
 */
async function writeLogs(data: {
  table: string;
  projectId: ObjectID;
  start: Date;
  rows: number;
  spanInMs: number;
  lateOneIn: number;
}): Promise<void> {
  await client.command({
    query: `INSERT INTO ${database}.${data.table} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, attributes, attributeKeys, body, retentionDate, createdAt)
      SELECT
        toString(generateUUIDv7(number)),
        {projectId:String},
        {serviceId:String},
        'Service',
        happened,
        toUnixTimestamp64Nano(happened),
        'Information',
        9,
        map(),
        [],
        {body:String},
        now() + toIntervalDay(30),
        toDateTime(arrived)
      FROM (
        SELECT
          number,
          toDateTime64({start:DateTime64(9)}, 3) + toIntervalMillisecond(intDiv(number * {spanInMs:UInt64}, {rows:UInt64}) + cityHash64(number, 9) % 1000) AS arrived,
          if(
            {lateOneIn:UInt64} > 0 AND cityHash64(number, 7) % greatest({lateOneIn:UInt64}, 1) = 0,
            120000 + cityHash64(number, 1) % 2880000,
            cityHash64(number, 2) % 10000
          ) AS lagMs,
          arrived - toIntervalMillisecond(lagMs) AS happened
        FROM numbers({rows:UInt64})
      )`,
    query_params: {
      projectId: data.projectId.toString(),
      serviceId: SERVICE_ID.toString(),
      body: SSH_LINE,
      start: OneUptimeDate.toClickhouseDateTime64(data.start),
      spanInMs: data.spanInMs,
      rows: data.rows,
      lateOneIn: data.lateOneIn,
    },
  });
}

async function optimize(table: string): Promise<void> {
  await client.command({ query: `OPTIMIZE TABLE ${database}.${table} FINAL` });
}

// What a read sends: a Statement's SQL and bound values, or a read of the suite's own.
type SentRead = Pick<Statement, "query" | "query_params">;

// What a read made ClickHouse read, from its FORMAT JSON statistics.
async function rowsRead(statement: SentRead, query?: string): Promise<number> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: withSettings(query ?? statement.query, measuringSettings),
    query_params: statement.query_params,
    format: "JSON",
  });
  const json: { statistics?: { rows_read?: number } } =
    (await result.json()) as { statistics?: { rows_read?: number } };

  return Number(json.statistics?.rows_read || 0);
}

function withoutSkipIndexes(statement: SentRead): string {
  return withSettings(statement.query, "use_skip_indexes = 0");
}

async function rowsOf(statement: SentRead): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: statement.query,
    query_params: statement.query_params,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<JSONObject>;
}

async function countOf(query: string, params: JSONObject): Promise<number> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query,
    query_params: params,
    format: "JSONEachRow",
  });
  const rows: Array<{ count: string }> = (await result.json()) as Array<{
    count: string;
  }>;

  return Number(rows[0]?.count || 0);
}

// The granules an index kept, of those it was asked about, as EXPLAIN says.
async function granulesKept(
  statement: SentRead,
  indexName: string,
): Promise<{ kept: number; of: number } | null> {
  const result: { text: () => Promise<string> } = await client.query({
    query: `EXPLAIN indexes = 1 ${statement.query}`,
    query_params: statement.query_params,
    format: "TabSeparatedRaw",
  });
  const plan: string = await result.text();
  const match: RegExpExecArray | null = new RegExp(
    `Name: ${indexName}[\\s\\S]*?Granules: (\\d+)/(\\d+)`,
  ).exec(plan);

  return match ? { kept: Number(match[1]), of: Number(match[2]) } : null;
}

// The statement a log read builds, without running it.
async function logReadOf(
  data: Partial<FindSecurityLogCandidatesData> & { projectId: ObjectID },
): Promise<Statement> {
  let captured: Statement | null = null;

  const executeQuery: ReturnType<typeof jest.spyOn> = jest
    .spyOn(LogService, "executeQuery")
    .mockImplementation((async (statement: Statement) => {
      captured = statement;
      return {
        json: async (): Promise<JSONObject> => {
          return { data: [] };
        },
      };
    }) as never);

  try {
    await LogService.findSecurityLogCandidates(logRead(data));
  } finally {
    executeQuery.mockRestore();
  }

  if (!captured) {
    throw new Error("The read built no statement.");
  }

  return captured;
}

// The log scan's read of the window, as it asks for it.
function logRead(
  data: Partial<FindSecurityLogCandidatesData> & { projectId: ObjectID },
): FindSecurityLogCandidatesData {
  return {
    arrivedAfter: ARRIVED_AFTER,
    arrivedUntil: ARRIVED_UNTIL,
    happenedAfter: new Date(
      ARRIVED_AFTER.getTime() - LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES * MINUTE,
    ),
    limit: LOG_SCAN_PAGE_SIZE,
    ...data,
  };
}

// A statement of "Your OneUptime data", on this suite's own table.
function onSuiteTable(statement: Statement, tableName: string): SentRead {
  const query: string = statement.query
    .split(`${getClickhouseDatabaseName()}.${tableName} `)
    .join(`${database}.${tableName} `);

  if (query === statement.query) {
    throw new Error(`The statement does not read ${tableName}.`);
  }

  return { query, query_params: statement.query_params };
}

function idsOf(rows: Array<JSONObject>, column: string): Array<string> {
  return rows.map((row: JSONObject): string => {
    return String(row[column]);
  });
}

integration("the security scans' reads of what arrived (#12358)", () => {
  let clickhouse: ClickhouseDatabase;
  let original: ConnectableService | null = null;

  const LOGS: string = new Log().tableName;
  const SPANS: string = new Span().tableName;
  const FLOWS: string = new NetworkFlow().tableName;
  const SPANS_PROJECT: ObjectID = ObjectID.generate();
  const FLOWS_PROJECT: ObjectID = ObjectID.generate();
  const DEVICE_ID: ObjectID = ObjectID.generate();
  const START: Date = new Date(END.getTime() - SPAN_IN_MINUTES * MINUTE);

  const traceWindow: TelemetryScanWindow = {
    projectId: SPANS_PROJECT,
    arrivedAfter: ARRIVED_AFTER,
    arrivedUntil: ARRIVED_UNTIL,
    happenedAfter: new Date(
      ARRIVED_AFTER.getTime() -
        TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.Traces].lateInMinutes *
          MINUTE,
    ),
  };

  const flowWindow: TelemetryScanWindow = {
    projectId: FLOWS_PROJECT,
    arrivedAfter: ARRIVED_AFTER,
    arrivedUntil: ARRIVED_UNTIL,
    happenedAfter: new Date(
      ARRIVED_AFTER.getTime() -
        TELEMETRY_SCAN_PLANS[SecurityTelemetrySourceKind.NetworkFlows]
          .lateInMinutes *
          MINUTE,
    ),
  };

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
      request_timeout: 300000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    const knows: { json: () => Promise<unknown> } = await client.query({
      query:
        "SELECT count() AS known FROM system.settings WHERE name = 'use_query_condition_cache'",
      format: "JSONEachRow",
    });
    const known: Array<{ known: string }> = (await knows.json()) as Array<{
      known: string;
    }>;

    measuringSettings =
      Number(known[0]?.known || 0) > 0 ? "use_query_condition_cache = 0" : "";

    await createTable({ clickhouse, modelType: Log });
    await createTable({ clickhouse, modelType: Span });
    await createTable({ clickhouse, modelType: NetworkFlow });

    await writeLogs({
      table: LOGS,
      projectId: STEADY_PROJECT,
      start: START,
      rows: ROWS,
      spanInMs: SPAN_IN_MINUTES * MINUTE,
      lateOneIn: 0,
    });
    await writeLogs({
      table: LOGS,
      projectId: LATE_PROJECT,
      start: START,
      rows: ROWS,
      spanInMs: SPAN_IN_MINUTES * MINUTE,
      lateOneIn: 1000,
    });

    // Server spans whose URL holds an attack, three to a trace, within ten seconds.
    await client.command({
      query: `INSERT INTO ${database}.${SPANS} (projectId, primaryEntityId, primaryEntityType, startTime, endTime, startTimeUnixNano, endTimeUnixNano, durationUnixNano, traceId, spanId, parentSpanId, name, kind, attributes, attributeKeys, isLlmSpan, llmUserMessagePreview, retentionDate, createdAt)
        SELECT
          {projectId:String},
          {serviceId:String},
          'Service',
          happened,
          happened,
          toUnixTimestamp64Nano(happened),
          toUnixTimestamp64Nano(happened),
          1000000,
          lower(concat(hex(cityHash64(intDiv(number, 3), 1)), hex(cityHash64(intDiv(number, 3), 2)))),
          lower(hex(cityHash64(number, 3))),
          '',
          'GET /search',
          {kind:String},
          map('url.full', {url:String}, 'http.response.status_code', '200'),
          ['url.full', 'http.response.status_code'],
          false,
          '',
          now() + toIntervalDay(30),
          toDateTime(arrived)
        FROM (
          SELECT
            number,
            toDateTime64({start:DateTime64(9)}, 3) + toIntervalMillisecond(intDiv(intDiv(number, 3) * 3 * {spanInMs:UInt64}, {rows:UInt64}) + cityHash64(intDiv(number, 3), 9) % 1000) AS arrived,
            arrived - toIntervalMillisecond(cityHash64(number, 4) % 10000) AS happened
          FROM numbers({rows:UInt64})
        )`,
      query_params: {
        projectId: SPANS_PROJECT.toString(),
        serviceId: SERVICE_ID.toString(),
        kind: SpanKind.Server,
        url: ATTACK_URL,
        start: OneUptimeDate.toClickhouseDateTime64(START),
        spanInMs: SPAN_IN_MINUTES * MINUTE,
        rows: ROWS,
      },
    });

    /*
     * Flows from one device, exported within a minute of when they started
     * - one in thirty up to its 30-minute active timeout, a long flow's.
     */
    await client.command({
      query: `INSERT INTO ${database}.${FLOWS} (projectId, networkDeviceId, exporterIp, srcIp, dstIp, srcPort, dstPort, protocol, inputInterfaceIndex, outputInterfaceIndex, octets, packets, flowStartAt, flowEndAt, ingestedAt, flowFormat, samplingRate, flowCount, srcName, dstName)
        SELECT
          {projectId:String},
          {deviceId:String},
          '10.0.0.1',
          concat('10.1.', toString(number % 200), '.', toString(intDiv(number, 200) % 250)),
          concat('10.2.', toString(cityHash64(number, 5) % 200), '.1'),
          40000 + number % 20000,
          if(number % 2 = 0, 443, 22),
          6,
          1,
          2,
          1200,
          3,
          started,
          ingested,
          ingested,
          'netflow-v9',
          1,
          1,
          '',
          ''
        FROM (
          SELECT
            number,
            toDateTime64({start:DateTime64(9)}, 3) + toIntervalMillisecond(intDiv(number * {spanInMs:UInt64}, {rows:UInt64})) AS started,
            started + toIntervalMillisecond(if(cityHash64(number, 6) % 30 = 0, 60000 + cityHash64(number, 7) % 1740000, cityHash64(number, 8) % 60000)) AS ingested
          FROM numbers({rows:UInt64})
        )`,
      query_params: {
        projectId: FLOWS_PROJECT.toString(),
        deviceId: DEVICE_ID.toString(),
        start: OneUptimeDate.toClickhouseDateTime64(START),
        spanInMs: SPAN_IN_MINUTES * MINUTE,
        rows: ROWS,
      },
    });

    for (const table of [LOGS, SPANS, FLOWS]) {
      await optimize(table);
    }

    original = {
      database: logService.database,
      databaseClient: logService.databaseClient,
    };

    logService.database = clickhouse;
    logService.databaseClient = client;
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(logService, original);
    }

    if (process.env["SECURITY_SCAN_ARRIVALS_COST_REPORT"]) {
      process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  // How many of a project's lines arrived in the window, and how many of them were written over a minute before it.
  async function logArrivals(
    projectId: ObjectID,
  ): Promise<{ arrived: number; late: number }> {
    const params: JSONObject = {
      projectId: projectId.toString(),
      after: OneUptimeDate.toClickhouseDateTime(ARRIVED_AFTER),
      until: OneUptimeDate.toClickhouseDateTime(ARRIVED_UNTIL),
      lateBefore: OneUptimeDate.toClickhouseDateTime(
        new Date(ARRIVED_AFTER.getTime() - MINUTE),
      ),
    };
    const where: string = `FROM ${database}.${LOGS} WHERE projectId = {projectId:String} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime}`;

    return {
      arrived: await countOf(`SELECT count() AS count ${where}`, params),
      late: await countOf(
        `SELECT count() AS count ${where} AND time < {lateBefore:DateTime}`,
        params,
      ),
    };
  }

  /*
   * What the index keeps is read from EXPLAIN: the granules a read covers.
   * rows_read counts those, and on ClickHouse 26.x again the parts of them
   * a page's own rows sit in, whose other columns it reads after it has
   * picked them (lazy materialization) - so it is compared with the read
   * without the index, never held to a count of granules.
   */
  describe("what a window's read costs", () => {
    test("the log scan reads the granules of what arrived in the window - at most twice its lines - not the hour before", async () => {
      const statement: Statement = await logReadOf({
        projectId: STEADY_PROJECT,
      });
      const { arrived, late } = await logArrivals(STEADY_PROJECT);
      const granules: { kept: number; of: number } | null = await granulesKept(
        statement,
        CREATED_AT_INDEX_NAME,
      );
      const indexed: number = await rowsRead(statement);
      const withoutIndex: number = await rowsRead(
        statement,
        withoutSkipIndexes(statement),
      );

      report["logsSteady"] = {
        arrived,
        late,
        granules: granules as unknown as JSONObject,
        indexed,
        withoutIndex,
      };

      expect(late).toBe(0);
      expect(arrived).toBeGreaterThanOrEqual(
        0.99 * PER_MINUTE * (LOG_SCAN_WINDOW_IN_SECONDS / 60),
      );
      expect(granules).not.toBeNull();
      expect(granules!.kept * GRANULE).toBeGreaterThanOrEqual(arrived);
      expect(granules!.kept * GRANULE).toBeLessThanOrEqual(2 * arrived);
      // Without the index: every line of the hour before the window too.
      expect(granules!.kept * 6).toBeLessThan(granules!.of);
      expect(withoutIndex).toBeGreaterThan(6 * indexed);
    });

    // A turn in steady state reads the minute since the one before: at 4,000 lines a minute, half a granule.
    test("a turn's one-minute read reads the granule or two its lines sit in, not the hour before", async () => {
      const arrivedAfter: Date = new Date(ARRIVED_UNTIL.getTime() - MINUTE);
      const statement: Statement = await logReadOf({
        projectId: STEADY_PROJECT,
        arrivedAfter,
        arrivedUntil: ARRIVED_UNTIL,
        happenedAfter: new Date(
          arrivedAfter.getTime() - LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES * MINUTE,
        ),
      });
      const arrived: number = await countOf(
        `SELECT count() AS count FROM ${database}.${LOGS} WHERE projectId = {projectId:String} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime}`,
        {
          projectId: STEADY_PROJECT.toString(),
          after: OneUptimeDate.toClickhouseDateTime(arrivedAfter),
          until: OneUptimeDate.toClickhouseDateTime(ARRIVED_UNTIL),
        },
      );
      const granules: { kept: number; of: number } | null = await granulesKept(
        statement,
        CREATED_AT_INDEX_NAME,
      );
      const indexed: number = await rowsRead(statement);
      const withoutIndex: number = await rowsRead(
        statement,
        withoutSkipIndexes(statement),
      );

      report["logsSteadyMinute"] = {
        arrived,
        granules: granules as unknown as JSONObject,
        indexed,
        withoutIndex,
      };

      expect(arrived).toBeGreaterThanOrEqual(0.99 * PER_MINUTE);
      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThanOrEqual(
        Math.ceil(arrived / GRANULE) + 1,
      );
      expect(withoutIndex).toBeGreaterThan(10 * indexed);
    });

    test("a line that arrived late costs at most the granule it sits in", async () => {
      const statement: Statement = await logReadOf({
        projectId: LATE_PROJECT,
      });
      const { arrived, late } = await logArrivals(LATE_PROJECT);
      const granules: { kept: number; of: number } | null = await granulesKept(
        statement,
        CREATED_AT_INDEX_NAME,
      );
      const indexed: number = await rowsRead(statement);
      const withoutIndex: number = await rowsRead(
        statement,
        withoutSkipIndexes(statement),
      );

      report["logsLateTail"] = {
        arrived,
        late,
        granules: granules as unknown as JSONObject,
        indexed,
        withoutIndex,
      };

      expect(late).toBeGreaterThan(0);
      expect(granules).not.toBeNull();
      // The granules of the lines on time, and one at most for each late one.
      expect(granules!.kept).toBeLessThanOrEqual(
        Math.ceil((arrived - late) / GRANULE) + 1 + late,
      );
      expect(indexed).toBeLessThan(withoutIndex);
    });

    test("the trace scan reads the granules of the spans that arrived in the window, not the hour before", async () => {
      const statement: SentRead = onSuiteTable(
        buildTraceCandidatesStatement({
          ...traceWindow,
          limit: TELEMETRY_SCAN_PAGE_SIZE,
        }),
        SPANS,
      );
      const arrived: number = await countOf(
        `SELECT count() AS count FROM ${database}.${SPANS} WHERE projectId = {projectId:String} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime}`,
        {
          projectId: SPANS_PROJECT.toString(),
          after: OneUptimeDate.toClickhouseDateTime(ARRIVED_AFTER),
          until: OneUptimeDate.toClickhouseDateTime(ARRIVED_UNTIL),
        },
      );
      const indexed: number = await rowsRead(statement);
      const withoutIndex: number = await rowsRead(
        statement,
        withoutSkipIndexes(statement),
      );
      const granules: { kept: number; of: number } | null = await granulesKept(
        statement,
        CREATED_AT_INDEX_NAME,
      );

      report["spans"] = {
        arrived,
        indexed,
        withoutIndex,
        granules: granules as unknown as JSONObject,
      };

      expect(granules).not.toBeNull();
      expect(granules!.kept * GRANULE).toBeLessThanOrEqual(2 * arrived);
      expect(granules!.kept * 6).toBeLessThan(granules!.of);
      expect(withoutIndex).toBeGreaterThan(6 * indexed);
    });

    /*
     * A flow's ingestedAt is a DateTime64, so its index is each granule's
     * range: a long flow, exported at its device's active timeout, widens
     * its granule's, and the read keeps the granules of that timeout
     * before the window - not the hour before it, as without the index.
     */
    test("the flow scan reads the granules of the flows ingested in its window and its devices' active timeout, not the hour before", async () => {
      const statement: SentRead = onSuiteTable(
        buildFlowPairsStatement({
          ...flowWindow,
          minPorts: 1,
          minBytes: 1,
          limit: 100,
        }),
        FLOWS,
      );
      const indexed: number = await rowsRead(statement);
      const withoutIndex: number = await rowsRead(
        statement,
        withoutSkipIndexes(statement),
      );
      const granules: { kept: number; of: number } | null = await granulesKept(
        statement,
        INGESTED_AT_INDEX_NAME,
      );

      report["flows"] = {
        indexed,
        withoutIndex,
        granules: granules as unknown as JSONObject,
      };

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
      expect(indexed * 1.5).toBeLessThan(withoutIndex);
    });
  });

  describe("a window read a page at a time", () => {
    // Every page of the log scan's window, each after the last line of the page before.
    async function logPages(data: {
      projectId: ObjectID;
      firstOffset?: number | undefined;
    }): Promise<{
      pages: Array<Array<JSONObject>>;
      places: Array<ArrivalPlace | null>;
    }> {
      const pages: Array<Array<JSONObject>> = [];
      const places: Array<ArrivalPlace | null> = [];
      let after: ArrivalPlace | null = null;
      let offset: number = data.firstOffset || 0;

      for (;;) {
        places.push(after);

        const rows: Array<JSONObject> =
          await LogService.findSecurityLogCandidates(
            logRead({ projectId: data.projectId, after, offset }),
          );

        pages.push(rows);
        offset = 0;

        if (rows.length < LOG_SCAN_PAGE_SIZE) {
          return { pages, places };
        }

        after = readPageEnd(rows, SECURITY_LOG_SCAN_ORDER_COLUMNS, "log line");
      }
    }

    test("the log scan's pages are every line of the window once, in order, though dozens arrived in each second", async () => {
      const whole: Array<JSONObject> =
        await LogService.findSecurityLogCandidates(
          logRead({ projectId: STEADY_PROJECT, limit: 1000000 }),
        );
      const { pages } = await logPages({ projectId: STEADY_PROJECT });
      const paged: Array<JSONObject> = pages.flat();

      expect(whole.length).toBeGreaterThan(10 * LOG_SCAN_PAGE_SIZE);
      expect(pages.length).toBe(
        Math.floor(whole.length / LOG_SCAN_PAGE_SIZE) + 1,
      );
      expect(idsOf(paged, "_id")).toEqual(idsOf(whole, "_id"));
      expect(new Set(idsOf(paged, "_id")).size).toBe(whole.length);

      // Pages end part way through a second: the ids tell its lines apart.
      const splitSeconds: number = pages
        .slice(0, -1)
        .filter((page: Array<JSONObject>, index: number): boolean => {
          const next: Array<JSONObject> = pages[index + 1]!;

          return (
            next.length > 0 &&
            page[page.length - 1]!["createdAt"] === next[0]!["createdAt"]
          );
        }).length;

      expect(splitSeconds).toBeGreaterThan(pages.length / 2);
    });

    test("each page reads less than a page at an offset did: never the window before it again", async () => {
      const { pages, places } = await logPages({ projectId: STEADY_PROJECT });
      let byPlace: number = 0;
      let byOffset: number = 0;
      // As the scan read before #12358: at an offset, and without the index.
      let before: number = 0;
      const perPage: Array<{ byPlace: number; byOffset: number }> = [];

      for (let index: number = 0; index < pages.length; index++) {
        const fromPlace: number = await rowsRead(
          await logReadOf({
            projectId: STEADY_PROJECT,
            after: places[index] || null,
          }),
        );
        const atOffset: Statement = await logReadOf({
          projectId: STEADY_PROJECT,
          offset: index * LOG_SCAN_PAGE_SIZE,
        });
        const fromOffset: number = await rowsRead(atOffset);

        perPage.push({ byPlace: fromPlace, byOffset: fromOffset });
        byPlace += fromPlace;
        byOffset += fromOffset;
        before += await rowsRead(atOffset, withoutSkipIndexes(atOffset));

        expect([index, fromPlace <= fromOffset]).toEqual([index, true]);
      }

      // The window's last page covers the granules of its own seconds; at an offset, the whole window's.
      const last: number = pages.length - 1;
      const lastByPlace: { kept: number; of: number } | null =
        await granulesKept(
          await logReadOf({
            projectId: STEADY_PROJECT,
            after: places[last] || null,
          }),
          CREATED_AT_INDEX_NAME,
        );
      const lastByOffset: { kept: number; of: number } | null =
        await granulesKept(
          await logReadOf({
            projectId: STEADY_PROJECT,
            offset: last * LOG_SCAN_PAGE_SIZE,
          }),
          CREATED_AT_INDEX_NAME,
        );

      report["logPages"] = {
        pages: pages.length,
        byPlace,
        byOffset,
        before,
        lastPage: perPage[last] as unknown as JSONObject,
        lastPageGranulesByPlace: lastByPlace as unknown as JSONObject,
        lastPageGranulesByOffset: lastByOffset as unknown as JSONObject,
      };

      expect(byPlace * 1.2).toBeLessThan(byOffset);
      expect(byPlace * 5).toBeLessThan(before);
      expect(lastByPlace!.kept).toBeLessThanOrEqual(2);
      expect(lastByOffset!.kept).toBeGreaterThanOrEqual(3);
    });

    test("a window a scan from before #12358 stopped in, by a count of lines, is gone on from once by it, then by place: every line after them once", async () => {
      const whole: Array<JSONObject> =
        await LogService.findSecurityLogCandidates(
          logRead({ projectId: STEADY_PROJECT, limit: 1000000 }),
        );
      const counted: number = 5 * LOG_SCAN_PAGE_SIZE + 500;
      const { pages, places } = await logPages({
        projectId: STEADY_PROJECT,
        firstOffset: counted,
      });

      expect(places[0]).toBeNull();
      expect(places[1]).not.toBeNull();
      expect(idsOf(pages.flat(), "_id")).toEqual(
        idsOf(whole.slice(counted), "_id"),
      );
    });

    test("the trace scan's pages are every span of the window once, in order, though a page ends part way through a trace", async () => {
      const read: (
        after: ArrivalPlace | null,
        limit: number,
      ) => Promise<Array<JSONObject>> = async (
        after: ArrivalPlace | null,
        limit: number,
      ): Promise<Array<JSONObject>> => {
        return await rowsOf(
          onSuiteTable(
            buildTraceCandidatesStatement({ ...traceWindow, limit, after }),
            SPANS,
          ),
        );
      };

      const whole: Array<JSONObject> = await read(null, 1000000);
      const paged: Array<JSONObject> = [];
      let after: ArrivalPlace | null = null;
      let splitTraces: number = 0;

      for (;;) {
        const rows: Array<JSONObject> = await read(
          after,
          TELEMETRY_SCAN_PAGE_SIZE,
        );

        if (
          paged.length > 0 &&
          rows.length > 0 &&
          paged[paged.length - 1]!["traceId"] === rows[0]!["traceId"]
        ) {
          splitTraces++;
        }

        paged.push(...rows);

        if (rows.length < TELEMETRY_SCAN_PAGE_SIZE) {
          break;
        }

        after = readPageEnd(rows, TRACE_SCAN_ORDER_COLUMNS, "span");
      }

      const key: (row: JSONObject) => string = (row: JSONObject): string => {
        return `${String(row["traceId"])}/${String(row["spanId"])}`;
      };

      expect(whole.length).toBeGreaterThan(10 * TELEMETRY_SCAN_PAGE_SIZE);
      expect(paged.map(key)).toEqual(whole.map(key));
      expect(new Set(paged.map(key)).size).toBe(whole.length);
      expect(splitTraces).toBeGreaterThan(0);
    });
  });

  /*
   * What an upgrade finds: a table whose parts were written before the
   * index, with days from four before today to tomorrow, each with lines
   * that arrived within ten seconds. MaterializeSecurityScanArrivalIndexes
   * adds the definition and builds it for the days the scans read; here
   * its statements are run on this suite's table, without ON CLUSTER, and
   * waited for.
   */
  describe("building the index on an install from before it", () => {
    const BEFORE_UPGRADE: string = `${new Log().tableName}_before_upgrade`;
    const UPGRADED_PROJECT: ObjectID = ObjectID.generate();
    const today: number = Math.floor(Date.now() / DAY) * DAY;
    const days: Array<number> = [-4, -3, -2, -1, 0, 1];
    // Two hours of lines a day, from 10:00 UTC, 2,000 a minute.
    const LINES_A_DAY: number = 240000;

    // A recent day's window and an old one's, each an hour into the day's lines.
    function windowOn(day: number): { after: Date; until: Date } {
      const after: Date = new Date(today + day * DAY + 11 * HOUR);

      return {
        after,
        until: new Date(after.getTime() + LOG_SCAN_WINDOW_IN_SECONDS * SECOND),
      };
    }

    async function readOn(day: number): Promise<number> {
      const window: { after: Date; until: Date } = windowOn(day);
      const statement: Statement = await logReadOf({
        projectId: UPGRADED_PROJECT,
        arrivedAfter: window.after,
        arrivedUntil: window.until,
        happenedAfter: new Date(
          window.after.getTime() - LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES * MINUTE,
        ),
      });

      return await rowsRead(
        statement,
        statement.query
          .split(`.${new Log().tableName} `)
          .join(`.${BEFORE_UPGRADE} `),
      );
    }

    function dayId(day: number): string {
      return new Date(today + day * DAY)
        .toISOString()
        .slice(0, 10)
        .replace(/-/g, "");
    }

    /*
     * What a read of one day's partition, by when its lines arrived, reads:
     * the granules of its window where the index is built, every granule
     * of the day where it is not.
     */
    async function readOfDay(day: number): Promise<number> {
      const window: { after: Date; until: Date } = windowOn(day);

      return await rowsRead({
        query: `SELECT count() AS count FROM ${database}.${BEFORE_UPGRADE} WHERE _partition_id = {day:String} AND createdAt > {after:DateTime} AND createdAt <= {until:DateTime}`,
        query_params: {
          day: dayId(day),
          after: OneUptimeDate.toClickhouseDateTime(window.after),
          until: OneUptimeDate.toClickhouseDateTime(window.until),
        },
      });
    }

    beforeAll(async (): Promise<void> => {
      await createTable({
        clickhouse,
        modelType: Log,
        tableName: BEFORE_UPGRADE,
        withoutIndexes: [CREATED_AT_INDEX_NAME],
      });

      for (const day of days) {
        await writeLogs({
          table: BEFORE_UPGRADE,
          projectId: UPGRADED_PROJECT,
          start: new Date(today + day * DAY + 10 * HOUR),
          rows: LINES_A_DAY,
          spanInMs: 2 * HOUR,
          lateOneIn: 0,
        });
      }

      await optimize(BEFORE_UPGRADE);
    });

    test("builds it for the parts of the days the scans read, and leaves older days alone", async () => {
      const builtDays: Array<string> =
        MaterializeSecurityScanArrivalIndexes.getBuiltPartitionIds(new Date());
      const column: AnalyticsTableColumn | undefined =
        MaterializeSecurityScanArrivalIndexes.getIndexedColumn(
          new Log(),
          CREATED_AT_INDEX_NAME,
        );

      const recentBefore: number = await readOn(-1);
      const oldBefore: number = await readOn(-4);

      // Before: no day has the index, and a read of a day's arrivals reads all of it.
      for (const day of days) {
        expect([dayId(day), (await readOfDay(day)) >= LINES_A_DAY]).toEqual([
          dayId(day),
          true,
        ]);
      }

      await client.command({
        query: MaterializeSecurityScanArrivalIndexes.getAddIndexStatement({
          table: `${database}.${BEFORE_UPGRADE}`,
          onCluster: "",
          column: column!,
        }),
      });

      for (const partitionId of builtDays) {
        await client.command({
          query: MaterializeSecurityScanArrivalIndexes.getMaterializeStatement({
            table: `${database}.${BEFORE_UPGRADE}`,
            onCluster: "",
            indexName: CREATED_AT_INDEX_NAME,
            partitionId,
          }),
          clickhouse_settings: { mutations_sync: "2" },
        });
      }

      const recentAfter: number = await readOn(-1);
      const oldAfter: number = await readOn(-4);
      const byDay: JSONObject = {};

      // After: the days built read their window's granules; the others, all of their day still.
      for (const day of days) {
        const read: number = await readOfDay(day);

        byDay[dayId(day)] = read;

        expect([dayId(day), read <= 3 * GRANULE]).toEqual([
          dayId(day),
          builtDays.includes(dayId(day)),
        ]);
      }

      report["upgrade"] = {
        builtDays: builtDays.join(","),
        byDay,
        recentBefore,
        recentAfter,
        oldBefore,
        oldAfter,
      };

      expect(builtDays).toEqual([dayId(-2), dayId(-1), dayId(0), dayId(1)]);

      // Yesterday, a day a scan reads, is built: its window reads its own granules.
      expect(recentAfter * 6).toBeLessThan(recentBefore);
      // Four days ago is not: a window of it still reads every line of its day.
      expect(oldAfter).toBeGreaterThanOrEqual(LINES_A_DAY);
      expect(oldBefore).toBeGreaterThanOrEqual(oldAfter);
    });
  });
});

describe("the security scans' reads of what arrived: ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
