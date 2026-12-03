import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import { SessionReplaySortBy } from "Common/Types/Rum/SessionReplayApi";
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
 * The session list finds its page's sessions first, against a real
 * ClickHouse server (issue #12248).
 *
 * The list's statement argMaxes some forty header columns for every
 * session in the window, to return a page of them. It now finds the page's
 * sessions first and groups only theirs:
 *
 *  - an unfiltered newest-first list reads (startTime, sessionId) in key
 *    order, newest first, and stops (findNewestSessions);
 *  - any other list asks its own statement for the session ids only, and
 *    ClickHouse computes just the aggregates its filters and sort name
 *    (readListSessionIds).
 *
 * The page must be the one the whole statement returns. This suite shows it
 * on headers written the way the ingest, the finalizer and the pin
 * materializer write them (a provisional version, a finalized one, a pinned
 * copy; merges stopped, so all stay):
 *
 *   1. Every page, sort and filter is the page the whole statement returns,
 *      page after page through the cursors. That includes sessions whose
 *      versions disagree on their start (the ingest's start memo out of
 *      reach), sessions that share one millisecond, and a session of 300
 *      versions.
 *   2. An unfiltered page reads (startTime, sessionId) in key order and
 *      groups only its own sessions, reading a fraction of the rows.
 *   3. A page the key read cannot vouch for is found by the list's own
 *      statement instead.
 *   4. A sharded install lists the same, through Distributed tables over
 *      two shards, and so does a server on the older analyzer.
 *
 * Granules are 64 rows (index_granularity = 64, adaptive granularity off),
 * so 20,000 background sessions span hundreds of them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server, and
 * TEST_CLICKHOUSE_TWO_SHARD_CLUSTER at the cluster of two shards that
 * Fixtures/ClickhouseTwoShardCluster.xml gives it (which also defines this
 * suite's own cluster, session_replay_page_first_two_shards). From
 * packages/App:
 *
 *   docker run -d --rm --name session-replay-ch -p 18124:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Telemetry/SessionReplayListPageFirstClickhouse.test.ts
 *
 * The App Test workflow provides both; the guard at the bottom fails the run
 * there if either ever goes missing.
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

import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import AnalyticsDatabaseService, {
  ClickHouseSettings,
} from "Common/Server/Services/AnalyticsDatabaseService";
import SessionReplayReadService, {
  SessionReplayListCursor,
  SessionReplayListFilters,
  SessionReplayListItem,
  SessionReplayListResult,
} from "Common/Server/Utils/SessionReplay/SessionReplayReadService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

// Set where Fixtures/ClickhouseTwoShardCluster.xml is installed.
const twoShardFixture: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];
const TWO_SHARD_CLUSTER: string = "session_replay_page_first_two_shards";

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const shardedIntegration: typeof describe.skip =
  endpoint && twoShardFixture ? describe : describe.skip;

const database: string = `rum_list_page_first_test_${process.pid}_${Date.now()}`;

const GRANULE_ROWS: number = 64;
const BACKGROUND_SESSIONS: number = 20000;

const projectId: ObjectID = new ObjectID("6700000000000000000000f1");
const APPLICATION: string = "6700000000000000000000f2";
const OTHER_APPLICATION: string = "6700000000000000000000f3";

const ORIGIN: string = "https://shop.example.com";
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// Whole seconds, so every start below is a whole millisecond as the ingest writes it.
const now: number = Math.floor(Date.now() / 1000) * 1000;
const windowStart: Date = new Date(now - 7 * DAY);
const windowEnd: Date = new Date(now);
const listClock: number = now;

// The hand-written sessions live in the newest two hours; the background is older.
const recent: number = now - 2 * HOUR;

const inRetention: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 60),
).substring(0, 10);
const pinnedRetention: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 700),
).substring(0, 10);
const expired: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), -1),
).substring(0, 10);

// A hand-written session's id: 32 hex, from a prefix and a number.
function sessionIdOf(prefix: string, index: number): string {
  return `${prefix}${String(index).padStart(32 - prefix.length, "0")}`;
}

const TIED: Array<string> = Array.from(
  { length: 30 },
  (_value: unknown, index: number): string => {
    return sessionIdOf("e0", index);
  },
);
const TIE_START: Date = new Date(recent + 30 * MINUTE);

const SESSIONS: {
  movedEarlier: string;
  movedLater: string;
  movedLaterFinalizedEarliest: string;
  movedToTieLow: string;
  movedToTieHigh: string;
  manyVersions: string;
  newestOutsideWindow: string;
  onlyOutsideWindow: string;
  expired: string;
  otherApplication: string;
} = {
  movedEarlier: sessionIdOf("d1", 1),
  movedLater: sessionIdOf("d2", 1),
  movedLaterFinalizedEarliest: sessionIdOf("d3", 1),
  movedToTieLow: sessionIdOf("01", 1),
  movedToTieHigh: sessionIdOf("02", 1),
  manyVersions: sessionIdOf("c0", 1),
  newestOutsideWindow: sessionIdOf("b0", 1),
  onlyOutsideWindow: sessionIdOf("b0", 2),
  expired: sessionIdOf("b0", 3),
  otherApplication: sessionIdOf("b0", 4),
};

const MANY_VERSIONS: number = 300;

interface HeaderVersion {
  sessionId: string;
  version: number;
  startTime: Date;
  rumApplicationId?: string;
  isFinalized?: boolean;
  isPinnedCopy?: boolean;
  errorCount?: number;
  retentionDate?: string;
  durationMs?: number;
}

function headerRow(data: HeaderVersion): JSONObject {
  const applicationId: string = data.rumApplicationId || APPLICATION;
  const errorCount: number = data.errorCount ?? 0;

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    rumApplicationId: applicationId,
    primaryEntityId: applicationId,
    primaryEntityType: "RealUserMonitor",
    startTime: OneUptimeDate.toClickhouseDateTime64(data.startTime),
    clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(
      data.startTime,
    ),
    endTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(data.startTime.getTime() + (data.durationMs ?? 60000)),
    ),
    sessionId: data.sessionId,
    version: String(data.version),
    isFinalized: data.isFinalized ?? false,
    isPinnedCopy: data.isPinnedCopy ?? false,
    sealedReason: data.isFinalized ? "idle" : "",
    durationMs: data.isFinalized ? String(data.durationMs ?? 60000) : "0",
    chunkCount: data.isFinalized ? 2 : 0,
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    errorCount: errorCount,
    hasError: errorCount > 0,
    rageClickCount: errorCount > 2 ? 1 : 0,
    entryUrl: `${ORIGIN}/`,
    exitUrl: `${ORIGIN}/`,
    routes: [`${ORIGIN}/`],
    deviceType: "desktop",
    browserName: "Chrome",
    osName: "macOS",
    countryCode: "DK",
    tags: { build: String(data.version) },
    retentionDate: data.retentionDate ?? inRetention,
  };
}

// A provisional header, then the finalized one, at one start.
function finalized(
  sessionId: string,
  startTime: Date,
  errorCount: number = 0,
): Array<HeaderVersion> {
  return [
    { sessionId: sessionId, version: 1000, startTime: startTime },
    {
      sessionId: sessionId,
      version: 2000,
      startTime: startTime,
      isFinalized: true,
      errorCount: errorCount,
      durationMs: 90000 + errorCount * 1000,
    },
  ];
}

const HEADERS: Array<HeaderVersion> = [
  // Thirty sessions that started in the same millisecond, some with errors.
  ...TIED.flatMap((sessionId: string, index: number): Array<HeaderVersion> => {
    return finalized(sessionId, TIE_START, index % 4);
  }),
  /*
   * The ingest's start memo was out of reach: the older version was clamped
   * to one start and the newest to another. The list puts each session
   * where its newest version starts.
   */
  {
    sessionId: SESSIONS.movedEarlier,
    version: 1000,
    startTime: new Date(recent + 50 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedEarlier,
    version: 2000,
    startTime: new Date(recent + 10 * MINUTE),
    isFinalized: true,
    errorCount: 2,
  },
  /*
   * Its newest version starts later than an older one: what the finalizer
   * wrote before #12524, at the newest provisional version's start, and
   * what a session still recording can have.
   */
  {
    sessionId: SESSIONS.movedLater,
    version: 1000,
    startTime: new Date(recent + 5 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedLater,
    version: 2000,
    startTime: new Date(recent + 55 * MINUTE),
    isFinalized: true,
  },
  /*
   * The same provisional versions, finalized since #12524: at the earliest
   * start any version has, so no version starts before the newest.
   */
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 1000,
    startTime: new Date(recent + 5 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 1500,
    startTime: new Date(recent + 55 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 2000,
    startTime: new Date(recent + 5 * MINUTE),
    isFinalized: true,
    errorCount: 4,
  },
  // Two that move to the tied millisecond, with ids below and above the tied ones.
  {
    sessionId: SESSIONS.movedToTieLow,
    version: 1000,
    startTime: new Date(recent + 60 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedToTieLow,
    version: 2000,
    startTime: TIE_START,
    isFinalized: true,
  },
  {
    sessionId: SESSIONS.movedToTieHigh,
    version: 1000,
    startTime: new Date(recent + 61 * MINUTE),
  },
  {
    sessionId: SESSIONS.movedToTieHigh,
    version: 2000,
    startTime: TIE_START,
    isFinalized: true,
    errorCount: 1,
  },
  // A session rewritten 300 times before any merge, near the top of the list.
  ...Array.from(
    { length: MANY_VERSIONS },
    (_value: unknown, index: number): HeaderVersion => {
      return {
        sessionId: SESSIONS.manyVersions,
        version: 1000 + index,
        startTime: new Date(recent + 45 * MINUTE),
        isFinalized: index === MANY_VERSIONS - 1,
        errorCount: index === MANY_VERSIONS - 1 ? 3 : 0,
      };
    },
  ),
  // Its older version is in the window, its newest is not: the older one is listed.
  {
    sessionId: SESSIONS.newestOutsideWindow,
    version: 1000,
    startTime: new Date(windowStart.getTime() + 30 * MINUTE),
  },
  {
    sessionId: SESSIONS.newestOutsideWindow,
    version: 2000,
    startTime: new Date(windowStart.getTime() - 30 * MINUTE),
    isFinalized: true,
  },
  ...finalized(
    SESSIONS.onlyOutsideWindow,
    new Date(windowStart.getTime() - HOUR),
  ),
  ...finalized(SESSIONS.expired, new Date(recent + 20 * MINUTE)).map(
    (version: HeaderVersion): HeaderVersion => {
      return { ...version, retentionDate: expired };
    },
  ),
  ...finalized(SESSIONS.otherApplication, new Date(recent + 20 * MINUTE)).map(
    (version: HeaderVersion): HeaderVersion => {
      return { ...version, rumApplicationId: OTHER_APPLICATION };
    },
  ),
];

/*
 * 20,000 sessions over the window's older part, each a provisional and a
 * finalized header, and one in ten a pinned copy too (a third version with a
 * far retention, as MaterializePinnedSessions writes it). 5% have an error;
 * every hundredth shares its start with the one before it.
 */
function backgroundInsert(table: string): string {
  return `INSERT INTO ${table} (projectId, rumApplicationId, primaryEntityId, primaryEntityType, startTime, clientReportedStartTime, endTime, sessionId, version, isFinalized, isPinnedCopy, sealedReason, durationMs, chunkCount, errorCount, hasError, rageClickCount, triggerReason, samplePercentageAtCapture, entryUrl, exitUrl, routes, browserName, osName, deviceType, countryCode, tags, retentionDate, _id, createdAt)
    SELECT
      '${projectId.toString()}',
      '${APPLICATION}',
      '${APPLICATION}',
      'RealUserMonitor',
      toDateTime64('${OneUptimeDate.toClickhouseDateTime64(windowStart)}', 9) + toIntervalMillisecond(intDiv(startNo * ${7 * DAY - 3 * HOUR}, ${BACKGROUND_SESSIONS})) AS rowStart,
      rowStart,
      rowStart + toIntervalSecond(60 + n % 600),
      lower(hex(MD5(concat('background-', toString(n))))),
      [1000, 2000, 3000][v + 1],
      v >= 1,
      v = 2,
      if(v >= 1, 'idle', ''),
      if(v >= 1, toInt128(60000 + (n % 600) * 1000), toInt128(0)),
      if(v >= 1, 2, 0),
      toInt32(rowErrors),
      rowErrors > 0,
      toInt32(rowErrors > 2),
      'sampled',
      100,
      '${ORIGIN}/',
      '${ORIGIN}/',
      ['${ORIGIN}/'],
      ['Chrome', 'Firefox', 'Safari'][1 + cityHash64(n, 7) % 3],
      ['macOS', 'Windows', 'iOS'][1 + cityHash64(n, 8) % 3],
      ['desktop', 'mobile'][1 + cityHash64(n, 9) % 2],
      ['DK', 'US', 'DE'][1 + cityHash64(n, 10) % 3],
      map('build', toString(n % 7)),
      if(v = 2, toDate('${pinnedRetention}'), toDate('${inRetention}')),
      lower(hex(MD5(concat('row-', toString(n), '-', toString(v))))),
      now()
    FROM (
      SELECT
        n,
        v,
        if(n % 100 = 1, n - 1, n) AS startNo,
        if(v >= 1 AND cityHash64(n, 5) % 20 = 0, 1 + cityHash64(n, 11) % 4, 0) AS rowErrors
      FROM (
        SELECT number AS n, arrayJoin(if(cityHash64(number, 6) % 10 = 0, [0, 1, 2], [0, 1])) AS v
        FROM numbers(${BACKGROUND_SESSIONS})
      )
    )
    SETTINGS optimize_on_insert = 0`;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
  table: string,
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${table} (${columns.query}) ENGINE = ReplacingMergeTree(version) PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
    query_params: columns.query_params,
  });

  // Every header version stays its own row, as it does until a merge.
  await client.command({ query: `SYSTEM STOP MERGES ${table}` });
}

async function insertJson(
  client: ClickhouseClient,
  table: string,
  rows: Array<JSONObject>,
): Promise<void> {
  await client.insert({
    table: table,
    values: rows,
    format: "JSONEachRow",
    // Kept as written: a ReplacingMergeTree would fold one insert's versions.
    clickhouse_settings: { optimize_on_insert: 0 },
  });
}

type AnyAnalyticsService = AnalyticsDatabaseService<AnalyticsBaseModel>;

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

const services: Array<AnyAnalyticsService> = [
  RumSessionChunkService as unknown as AnyAnalyticsService,
  RumSessionService as unknown as AnyAnalyticsService,
];

function pointServicesAt(
  clickhouse: ClickhouseDatabase,
  client: ClickhouseClient,
): Array<ServiceConnection> {
  return services.map((service: AnyAnalyticsService): ServiceConnection => {
    const original: ServiceConnection = {
      database: service.database,
      databaseClient: service.databaseClient,
      ingestDatabase: service.ingestDatabase,
      ingestDatabaseClient: service.ingestDatabaseClient,
    };

    service.database = clickhouse;
    service.databaseClient = client;
    service.ingestDatabase = clickhouse;
    service.ingestDatabaseClient = client;

    return original;
  });
}

function restoreServices(originals: Array<ServiceConnection>): void {
  originals.forEach((original: ServiceConnection, index: number): void => {
    Object.assign(services[index]!, original);
  });
}

interface Connection {
  database: ClickhouseDatabase;
  client: ClickhouseClient;
}

// Runs `read` with the session services reading through `connection`.
async function readingThrough<T>(
  connection: Connection,
  read: () => Promise<T>,
): Promise<T> {
  const own: Array<ServiceConnection> = pointServicesAt(
    connection.database,
    connection.client,
  );

  try {
    return await read();
  } finally {
    restoreServices(own);
  }
}

interface ListVariant {
  name: string;
  filters: SessionReplayListFilters;
  limit: number;
}

type ReadKind = "key" | "ids" | "narrowed" | "whole";

// The read of a page's session ids (readListSessionIds).
const IDS_READ: RegExp = /^\s*SELECT\s+sessionId AS pageSessionId\b/;

interface WalkedList {
  pages: Array<Array<SessionReplayListItem>>;
  cursors: Array<SessionReplayListCursor | null>;
  // The reads each page made, by kind, and their statements.
  reads: Array<Array<ReadKind>>;
  statements: Array<Array<Statement>>;
}

function kindOf(query: string): ReadKind {
  if (query.includes("AS newestStartTime")) {
    return "key";
  }

  if (IDS_READ.test(query)) {
    return "ids";
  }

  return query.includes("AND sessionId IN (") ? "narrowed" : "whole";
}

/*
 * Pages of a list, as the Dashboard walks them: each request with the
 * previous page's cursor, from `from` when given. `isWhole` reads every page
 * with the whole statement, as the list read before #12248.
 */
async function walkList(
  variant: ListVariant,
  sortBy: SessionReplaySortBy,
  isWhole: boolean,
  maxPages: number,
  from?: SessionReplayListCursor | undefined,
): Promise<WalkedList> {
  const walked: WalkedList = {
    pages: [],
    cursors: [],
    reads: [],
    statements: [],
  };
  const reads: ReturnType<typeof jest.spyOn> = jest.spyOn(
    RumSessionService,
    "executeQuery",
  );
  const pageFirst: ReturnType<typeof jest.spyOn> | null = isWhole
    ? jest
        .spyOn(SessionReplayReadService, "readListPageFirst")
        .mockResolvedValue(null)
    : null;

  try {
    let cursor: SessionReplayListCursor | null = from ?? null;

    for (let page: number = 0; page < maxPages; page++) {
      reads.mockClear();

      const result: SessionReplayListResult =
        await SessionReplayReadService.listSessions({
          projectId: projectId,
          rumApplicationId: new ObjectID(APPLICATION),
          startTime: windowStart,
          endTime: windowEnd,
          filters: variant.filters,
          limit: variant.limit,
          sortBy: sortBy,
          ...(cursor ? { cursor: cursor } : {}),
          includeIdentifiedUserLabel: true,
          nowUnixMs: listClock,
        });

      const statements: Array<Statement> = (
        reads.mock.calls as Array<Array<unknown>>
      ).map((call: Array<unknown>): Statement => {
        return call[0] as Statement;
      });

      walked.pages.push(result.sessions);
      walked.cursors.push(result.nextCursor);
      walked.statements.push(statements);
      walked.reads.push(
        statements.map((statement: Statement): ReadKind => {
          return kindOf(statement.query);
        }),
      );
      cursor = result.nextCursor;

      if (!cursor) {
        break;
      }
    }
  } finally {
    reads.mockRestore();
    pageFirst?.mockRestore();
  }

  return walked;
}

function idsOf(walked: WalkedList): Array<Array<string>> {
  return walked.pages.map(
    (page: Array<SessionReplayListItem>): Array<string> => {
      return page.map((session: SessionReplayListItem): string => {
        return session.sessionId;
      });
    },
  );
}

const SORTS: Array<SessionReplaySortBy> = [
  "startTime",
  "errorCount",
  "durationMs",
  "frustration",
];

const VARIANTS: Array<ListVariant> = [
  { name: "unfiltered, 1 a page", filters: {}, limit: 1 },
  { name: "unfiltered, 7 a page", filters: {}, limit: 7 },
  { name: "unfiltered, 20 a page", filters: {}, limit: 20 },
  { name: "unfiltered, 200 a page", filters: {}, limit: 200 },
  { name: "finalized", filters: { isFinalized: true }, limit: 20 },
  { name: "still recording", filters: { isFinalized: false }, limit: 20 },
  { name: "with an error", filters: { hasError: true }, limit: 20 },
  { name: "mobile", filters: { deviceTypes: ["mobile"] }, limit: 20 },
];

integration("the session list finds its page's sessions first (#12248)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let options: ClickHouseClientConfigOptions;
  let originals: Array<ServiceConnection> = [];

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    options = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 120000,
    };

    const bootstrap: ClickhouseDatabase = new ClickhouseDatabase({
      ...options,
      database: "default",
    });
    const bootstrapClient: ClickhouseClient = await bootstrap.connect({
      ...options,
      database: "default",
    });
    await bootstrapClient.command({ query: `CREATE DATABASE ${database}` });
    await bootstrap.disconnect();

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(
      client,
      clickhouse,
      RumSession,
      `${database}.RumSessionV1`,
    );
    await createTable(
      client,
      clickhouse,
      RumSessionChunk,
      `${database}.RumSessionChunkV1`,
    );

    await client.command({
      query: backgroundInsert(`${database}.RumSessionV1`),
    });
    await insertJson(
      client,
      `${database}.RumSessionV1`,
      HEADERS.map(headerRow),
    );

    originals = pointServicesAt(clickhouse, client);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async (): Promise<void> => {
    restoreServices(originals);

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("the fixture keeps every version, pinned copies included, over hundreds of granules", async () => {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT count() AS rows, uniqExact(sessionId) AS sessions, countIf(isPinnedCopy) AS pinned, uniqExact(_part, intDiv(_part_offset, ${GRANULE_ROWS})) AS granules, (SELECT max(versions) FROM (SELECT count() AS versions FROM ${database}.RumSessionV1 GROUP BY sessionId)) AS mostVersions FROM ${database}.RumSessionV1`,
      format: "JSONEachRow",
    });
    const [layout] = (await result.json()) as Array<{
      rows: string | number;
      sessions: string | number;
      pinned: string | number;
      granules: string | number;
      mostVersions: string | number;
    }>;

    expect(Number(layout!.sessions)).toBe(
      BACKGROUND_SESSIONS +
        new Set(
          HEADERS.map((header: HeaderVersion): string => {
            return header.sessionId;
          }),
        ).size,
    );
    expect(Number(layout!.pinned)).toBeGreaterThan(1500);
    expect(Number(layout!.rows)).toBe(
      2 * BACKGROUND_SESSIONS + Number(layout!.pinned) + HEADERS.length,
    );
    expect(Number(layout!.granules)).toBeGreaterThan(600);
    expect(Number(layout!.mostVersions)).toBe(MANY_VERSIONS);
  });

  /*
   * The acceptance criterion: what the whole statement returns, the list
   * that finds its page first returns - page by page, sort by sort.
   */
  test("every page, sort and filter is the page the whole statement returns", async () => {
    let compared: number = 0;
    const seen: Set<string> = new Set<string>();

    for (const variant of VARIANTS) {
      for (const sortBy of SORTS) {
        const pages: number = variant.limit === 1 ? 60 : 6;
        const fresh: WalkedList = await walkList(variant, sortBy, false, pages);
        const whole: WalkedList = await walkList(variant, sortBy, true, pages);

        expect([variant.name, sortBy, fresh.pages]).toEqual([
          variant.name,
          sortBy,
          whole.pages,
        ]);
        expect(fresh.cursors).toEqual(whole.cursors);

        for (const reads of whole.reads) {
          expect(
            reads.filter((kind: ReadKind): boolean => {
              return kind !== "whole";
            }),
          ).toEqual([]);
        }

        for (const reads of fresh.reads) {
          seen.add(reads.join("+"));
        }

        compared += fresh.pages.flat().length;
      }
    }

    // Enough rows were compared for the equality to mean something.
    expect(compared).toBeGreaterThan(5000);

    // And every way of finding a page was taken.
    expect([...seen].sort()).toEqual(
      expect.arrayContaining([
        "key+narrowed",
        "ids+narrowed",
        "key+narrowed+ids+narrowed",
        "key+key+narrowed",
      ]),
    );
  });

  test("the sessions whose versions disagree on their start are listed where their newest version starts", async () => {
    const fresh: WalkedList = await walkList(
      { name: "", filters: {}, limit: 7 },
      "startTime",
      false,
      20,
    );
    const whole: WalkedList = await walkList(
      { name: "", filters: {}, limit: 7 },
      "startTime",
      true,
      20,
    );

    // Twenty pages, past every hand-written session: the same pages.
    expect(fresh.pages).toEqual(whole.pages);
    expect(fresh.cursors).toEqual(whole.cursors);

    const listed: Array<SessionReplayListItem> = fresh.pages.flat();
    const firstListed: (sessionId: string) => SessionReplayListItem = (
      sessionId: string,
    ): SessionReplayListItem => {
      return listed.find((session: SessionReplayListItem): boolean => {
        return session.sessionId === sessionId;
      })!;
    };

    expect(firstListed(SESSIONS.movedEarlier).startTime.getTime()).toBe(
      recent + 10 * MINUTE,
    );
    expect(firstListed(SESSIONS.movedLater).startTime.getTime()).toBe(
      recent + 55 * MINUTE,
    );
    expect(firstListed(SESSIONS.movedToTieLow).startTime.getTime()).toBe(
      TIE_START.getTime(),
    );
    expect(firstListed(SESSIONS.movedToTieHigh).startTime.getTime()).toBe(
      TIE_START.getTime(),
    );
    expect(
      firstListed(SESSIONS.movedLaterFinalizedEarliest).startTime.getTime(),
    ).toBe(recent + 5 * MINUTE);
    // And with their newest version's header.
    expect(firstListed(SESSIONS.movedLater).isFinalized).toBe(true);
    expect(firstListed(SESSIONS.manyVersions).errorCount).toBe(3);
    expect(firstListed(SESSIONS.movedLaterFinalizedEarliest).isFinalized).toBe(
      true,
    );
    expect(firstListed(SESSIONS.movedLaterFinalizedEarliest).errorCount).toBe(
      4,
    );

    const ids: Array<string> = listed.map(
      (session: SessionReplayListItem): string => {
        return session.sessionId;
      },
    );
    const timesListed: (sessionId: string) => number = (
      sessionId: string,
    ): number => {
      return ids.filter((listedId: string): boolean => {
        return listedId === sessionId;
      }).length;
    };

    /*
     * Listed once each, the expired and the other application's never.
     * Except the session whose newest version starts later than an older
     * one: once the cursor passes its newest start, the keyset WHERE bound
     * hides that version and the older one lists it again. Since #12524
     * the finalizer writes at the earliest start, so only a session still
     * recording, or finalized before, has that shape. The same versions
     * finalized at the earliest start are listed once.
     */
    expect(timesListed(SESSIONS.movedLater)).toBe(2);
    expect(timesListed(SESSIONS.movedLaterFinalizedEarliest)).toBe(1);

    const once: Array<string> = ids.filter((sessionId: string): boolean => {
      return sessionId !== SESSIONS.movedLater;
    });

    expect(new Set(once).size).toBe(once.length);
    expect(ids).toContain(TIED[0]);
    expect(ids).not.toContain(SESSIONS.expired);
    expect(ids).not.toContain(SESSIONS.otherApplication);
    expect(ids).not.toContain(SESSIONS.onlyOutsideWindow);
  });

  interface ReadCost {
    rows: number;
    marks: number;
  }

  async function costOf(queryId: string): Promise<ReadCost> {
    for (let attempt: number = 0; attempt < 100; attempt++) {
      await client.command({ query: "SYSTEM FLUSH LOGS" });

      const logged: { json: () => Promise<unknown> } = await client.query({
        query:
          "SELECT sum(read_rows) AS rows, sum(ProfileEvents['SelectedMarks']) AS marks, count() AS entries FROM system.query_log WHERE type = 'QueryFinish' AND (query_id = {id:String} OR initial_query_id = {id:String})",
        query_params: { id: queryId },
        format: "JSONEachRow",
      });
      const [row] = (await logged.json()) as Array<{
        rows: string | number;
        marks: string | number;
        entries: string | number;
      }>;

      if (Number(row!.entries) > 0) {
        return { rows: Number(row!.rows), marks: Number(row!.marks) };
      }

      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 100);
      });
    }

    throw new Error(`No query_log entry for ${queryId}.`);
  }

  // Every read a list makes, run again with a query id, and what each cost.
  async function readCostsOf(
    isWhole: boolean,
    from: SessionReplayListCursor,
  ): Promise<Array<{ kind: ReadKind; cost: ReadCost }>> {
    const walked: WalkedList = await walkList(
      { name: "", filters: {}, limit: 20 },
      "startTime",
      isWhole,
      1,
      from,
    );
    const statements: Array<Statement> = walked.statements[0]!;

    const costs: Array<{ kind: ReadKind; cost: ReadCost }> = [];

    for (const statement of statements) {
      const queryId: string = `list-page-first-${ObjectID.generate().toString()}`;
      const result: { json: () => Promise<unknown> } = await client.query({
        query: statement.query,
        query_params: statement.query_params,
        format: "JSONEachRow",
        query_id: queryId,
      });
      await result.json();
      costs.push({
        kind: kindOf(statement.query),
        cost: await costOf(queryId),
      });
    }

    return costs;
  }

  test("an unfiltered page reads its sessions in key order and groups only theirs, a fraction of the rows", async () => {
    // A page among the background sessions, through a cursor two days back.
    const from: SessionReplayListCursor = {
      sortBy: "startTime",
      sortValue: now - 2 * DAY,
      sessionId: "f".repeat(32),
    };

    const fresh: Array<{ kind: ReadKind; cost: ReadCost }> = await readCostsOf(
      false,
      from,
    );
    const whole: Array<{ kind: ReadKind; cost: ReadCost }> = await readCostsOf(
      true,
      from,
    );

    expect(
      fresh.map((read: { kind: ReadKind }): ReadKind => {
        return read.kind;
      }),
    ).toEqual(["key", "narrowed"]);
    expect(
      whole.map((read: { kind: ReadKind }): ReadKind => {
        return read.kind;
      }),
    ).toEqual(["whole"]);

    const wholeRows: number = whole[0]!.cost.rows;
    // The whole statement reads every row up to the cursor: five days of them.
    expect(wholeRows).toBeGreaterThan(25000);
    // The key read stops after a few granules of each part.
    expect(fresh[0]!.cost.rows * 20).toBeLessThan(wholeRows);
    // The narrowed read keeps the granules the bloom filter of sessionId cannot rule out.
    expect(fresh[1]!.cost.marks * 2).toBeLessThan(whole[0]!.cost.marks);
  });

  /*
   * One a page: a session whose older version is the newest row
   * (movedToTieHigh, at +61 min) is met first by the key read, but its
   * newest version starts at the tied millisecond, so the page it would
   * make cannot be vouched for. That page is found by the list's own
   * statement; the rest by the key read.
   */
  test("a page the key read cannot vouch for is found by the list's own statement", async () => {
    const fresh: WalkedList = await walkList(
      { name: "", filters: {}, limit: 1 },
      "startTime",
      false,
      60,
    );
    const whole: WalkedList = await walkList(
      { name: "", filters: {}, limit: 1 },
      "startTime",
      true,
      60,
    );

    expect(idsOf(fresh)).toEqual(idsOf(whole));
    expect(fresh.pages).toEqual(whole.pages);

    // Some pages went the other way, and most did not.
    const other: number = fresh.reads.filter(
      (reads: Array<ReadKind>): boolean => {
        return reads.includes("ids");
      },
    ).length;

    expect(fresh.reads[0]).toEqual(["key", "narrowed", "ids", "narrowed"]);
    expect(other).toBeGreaterThan(0);
    expect(other * 4).toBeLessThan(fresh.reads.length);
  });

  /*
   * The window's oldest pages: a session whose newest version started
   * before the window is listed by the older version inside it, and the
   * list ends.
   */
  test("the window's oldest pages are the whole statement's, to the end of the list", async () => {
    const from: SessionReplayListCursor = {
      sortBy: "startTime",
      sortValue: windowStart.getTime() + 2 * HOUR,
      sessionId: "f".repeat(32),
    };

    for (const limit of [1, 50]) {
      const pages: number = limit === 1 ? 400 : 20;
      const fresh: WalkedList = await walkList(
        { name: "", filters: {}, limit: limit },
        "startTime",
        false,
        pages,
        from,
      );
      const whole: WalkedList = await walkList(
        { name: "", filters: {}, limit: limit },
        "startTime",
        true,
        pages,
        from,
      );

      expect(fresh.pages).toEqual(whole.pages);
      expect(fresh.cursors).toEqual(whole.cursors);

      // The walk reached the end of the list.
      expect(fresh.cursors[fresh.cursors.length - 1]).toBeNull();

      const listed: Array<SessionReplayListItem> = fresh.pages.flat();
      const outside: SessionReplayListItem | undefined = listed.find(
        (session: SessionReplayListItem): boolean => {
          return session.sessionId === SESSIONS.newestOutsideWindow;
        },
      );

      expect(outside?.startTime.getTime()).toBe(
        windowStart.getTime() + 30 * MINUTE,
      );
      expect(outside?.isFinalized).toBe(false);
    }
  });

  /*
   * A server or profile that still sets enable_analyzer = 0 (under either of
   * its names) reads the ids the same: the older analyzer also leaves out
   * the aggregates nothing names.
   */
  async function connectWithOlderAnalyzer(
    databaseName: string,
  ): Promise<Connection | null> {
    const found: { json: () => Promise<unknown> } = await client.query({
      query:
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      format: "JSONEachRow",
    });
    const [setting] = (await found.json()) as Array<{ name: string }>;

    if (!setting) {
      return null;
    }

    const olderOptions: ClickHouseClientConfigOptions = {
      ...options,
      database: databaseName,
      clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
    };
    const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
      olderOptions,
    );
    const olderClient: ClickhouseClient =
      await olderDatabase.connect(olderOptions);

    return { database: olderDatabase, client: olderClient };
  }

  test("a server on the older analyzer lists the same", async () => {
    const older: Connection | null = await connectWithOlderAnalyzer(database);

    if (!older) {
      return;
    }

    try {
      for (const variant of VARIANTS) {
        for (const sortBy of [
          "startTime",
          "errorCount",
        ] as Array<SessionReplaySortBy>) {
          const current: WalkedList = await walkList(variant, sortBy, true, 3);
          const olderList: WalkedList = await readingThrough(
            older,
            (): Promise<WalkedList> => {
              return walkList(variant, sortBy, false, 3);
            },
          );

          expect([variant.name, sortBy, idsOf(olderList)]).toEqual([
            variant.name,
            sortBy,
            idsOf(current),
          ]);
          expect(olderList.pages).toEqual(current.pages);
          expect(olderList.cursors).toEqual(current.cursors);
        }
      }
    } finally {
      await older.database.disconnect();
    }
  });

  /*
   * A sharded install: the same rows through Distributed tables over two
   * shards (each session's versions on one shard, as the sharding key puts
   * them). The key read's ORDER BY ... LIMIT runs on each shard and again
   * where the read was sent, and the narrowed read binds its sessions as a
   * list, so no subquery crosses shards.
   */
  shardedIntegration("through two shards", () => {
    let shardDatabases: Array<string> = [];
    let sharded: ClickhouseDatabase | undefined;
    let shardedClient: ClickhouseClient | undefined;

    beforeAll(async (): Promise<void> => {
      // The cluster comes from a config file the server reads a moment after it lands.
      for (let attempt: number = 0; attempt < 120; attempt++) {
        const shards: { json: () => Promise<unknown> } = await client.query({
          query:
            "SELECT default_database AS name FROM system.clusters WHERE cluster = {cluster:String} ORDER BY shard_num",
          query_params: { cluster: TWO_SHARD_CLUSTER },
          format: "JSONEachRow",
        });

        shardDatabases = ((await shards.json()) as Array<{ name: string }>).map(
          (shard: { name: string }): string => {
            return shard.name;
          },
        );

        if (shardDatabases.length > 0) {
          break;
        }

        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 500);
        });
      }

      expect(shardDatabases).toHaveLength(2);
      expect(new Set(shardDatabases).size).toBe(2);
      expect(shardDatabases).not.toContain("");

      for (const [shard, shardDatabase] of shardDatabases.entries()) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
        });
        await client.command({ query: `CREATE DATABASE ${shardDatabase}` });

        for (const [modelType, table] of [
          [RumSession, "RumSessionV1"],
          [RumSessionChunk, "RumSessionChunkV1"],
        ] as Array<[{ new (): AnalyticsBaseModel }, string]>) {
          await createTable(
            client,
            clickhouse,
            modelType,
            `${shardDatabase}.${table}Local`,
          );
          // The rows the sharding key sends to this shard.
          await client.command({
            query: `INSERT INTO ${shardDatabase}.${table}Local SELECT * FROM ${database}.${table} WHERE cityHash64(projectId, sessionId) % 2 = ${shard} SETTINGS optimize_on_insert = 0`,
          });
        }
      }

      // This node's shard database holds the Distributed tables the services read.
      const shardedOptions: ClickHouseClientConfigOptions = {
        ...options,
        database: shardDatabases[0]!,
      };

      sharded = new ClickhouseDatabase(shardedOptions);
      shardedClient = await sharded.connect(shardedOptions);

      for (const table of ["RumSessionV1", "RumSessionChunkV1"]) {
        await client.command({
          query: `CREATE TABLE ${shardDatabases[0]!}.${table} AS ${shardDatabases[0]!}.${table}Local ENGINE = Distributed('${TWO_SHARD_CLUSTER}', '', '${table}Local', cityHash64(projectId, sessionId))`,
        });
      }
    });

    afterAll(async (): Promise<void> => {
      for (const shardDatabase of shardDatabases) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
        });
      }

      if (sharded) {
        await sharded.disconnect();
      }
    });

    test("each shard holds some of the newest sessions", async () => {
      for (const shardDatabase of shardDatabases) {
        const result: { json: () => Promise<unknown> } = await client.query({
          query: `SELECT uniqExact(sessionId) AS sessions FROM ${shardDatabase}.RumSessionV1Local WHERE startTime >= {from:DateTime64(9)}`,
          query_params: {
            from: OneUptimeDate.toClickhouseDateTime64(new Date(recent)),
          },
          format: "JSONEachRow",
        });
        const [row] = (await result.json()) as Array<{
          sessions: string | number;
        }>;

        expect(Number(row!.sessions)).toBeGreaterThan(5);
      }
    });

    test("every list is the one a single shard returns", async () => {
      for (const variant of VARIANTS) {
        for (const sortBy of [
          "startTime",
          "frustration",
        ] as Array<SessionReplaySortBy>) {
          const pages: number = variant.limit === 1 ? 40 : 4;
          const single: WalkedList = await walkList(
            variant,
            sortBy,
            true,
            pages,
          );
          const throughShards: WalkedList = await readingThrough(
            { database: sharded!, client: shardedClient! },
            (): Promise<WalkedList> => {
              return walkList(variant, sortBy, false, pages);
            },
          );

          expect([variant.name, sortBy, idsOf(throughShards)]).toEqual([
            variant.name,
            sortBy,
            idsOf(single),
          ]);
          expect(throughShards.pages).toEqual(single.pages);
          expect(throughShards.cursors).toEqual(single.cursors);
        }
      }
    });
  });
});

describe("session list page-first ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI, on one shard and on two", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardFixture).toBeTruthy();
    }
  });
});
