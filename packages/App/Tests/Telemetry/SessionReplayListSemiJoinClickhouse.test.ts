import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import RumSession, {
  RUM_SESSION_ID_INDEX_NAME,
} from "Common/Models/AnalyticsModels/RumSession";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import { SessionReplaySortBy } from "Common/Types/Rum/SessionReplayApi";
import { UserFlowJourneysResponseDto } from "Common/Types/Rum/UserFlow";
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
 * The session list and User Flows narrowed by a semi-join, against a real
 * ClickHouse server (issue #12240).
 *
 * A list filtered to a visitor, a user, a route, one of the application's
 * own signals or "has an error" used to read and aggregate every session in
 * the window, then keep the few whose newest header version matched. It now
 * also keeps the WHERE to the sessions some version of which matches,
 * `sessionId GLOBAL IN (SELECT sessionId ... AND visitorId = {v})`, which
 * the bloom filter indexes prune, and the HAVING still decides. This suite
 * shows, on headers written the way the ingest and the finalizer write them
 * (a provisional version, then a finalized one, merges stopped so both
 * stay):
 *
 *   1. Every list is the list the read without the semi-join returns - the
 *      same sessions, values, order and cursors, page by page, over every
 *      sort - run side by side on the same rows.
 *   2. A provisional header without the key and a finalized one with it is
 *      found; a session whose OLDER version matches and whose newest does
 *      not is not - including one whose versions disagree on startTime, as
 *      they do when the ingest's start memo was out of reach, which a
 *      (startTime, sessionId) semi-join would have got wrong.
 *   3. It reads a fraction of what the read without it reads, and the
 *      subquery's idx_visitor_id drops granules.
 *   4. User Flows narrowed to a person is what it was, too.
 *   5. A sharded install lists the same: through Distributed tables over two
 *      shards, the semi-join's set is built once and handed to both. So
 *      does User Flows over everyone, whose header and chunk reads take the
 *      sessions its key read reached by a GLOBAL IN (#12538).
 *   6. A server that still uses ClickHouse's older analyzer
 *      (enable_analyzer = 0) lists the same, on one shard and on two.
 *
 * Granules are 64 rows (index_granularity = 64, adaptive granularity off),
 * so 20,000 background sessions span hundreds of them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * and TEST_CLICKHOUSE_TWO_SHARD_CLUSTER at the cluster of two shards that
 * Fixtures/ClickhouseTwoShardCluster.xml gives it (which also defines this
 * suite's own cluster of two, session_replay_two_shards). From packages/App:
 *
 *   docker run -d --rm --name session-replay-ch -p 18124:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Telemetry/SessionReplayListSemiJoinClickhouse.test.ts
 *
 * The App Test workflow provides both; the guard at the bottom fails the
 * run there if either ever goes missing.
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
  DbJSONResponse,
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import SessionReplayReadService, {
  SessionReplayListCursor,
  SessionReplayListFilters,
  SessionReplayListItem,
  SessionReplayListResult,
} from "Common/Server/Utils/SessionReplay/SessionReplayReadService";
import SessionReplayUserFlowReadService, {
  clampUserFlowMaxSessions,
  UserFlowJourneysRequest,
  UserFlowJourneysScope,
} from "Common/Server/Utils/SessionReplay/SessionReplayUserFlowReadService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

/*
 * Set where Fixtures/ClickhouseTwoShardCluster.xml is installed, which
 * defines this suite's cluster of two beside the paged find's: its own
 * shard databases, so the two suites never drop each other's.
 */
const twoShardFixture: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];
const TWO_SHARD_CLUSTER: string = "session_replay_two_shards";

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const shardedIntegration: typeof describe.skip =
  endpoint && twoShardFixture ? describe : describe.skip;

const database: string = `rum_list_semi_join_test_${process.pid}_${Date.now()}`;

const GRANULE_ROWS: number = 64;
const BACKGROUND_SESSIONS: number = 20000;

const projectId: ObjectID = new ObjectID("6600000000000000000000f1");
const APPLICATION: string = "6600000000000000000000f2";
const OTHER_APPLICATION: string = "6600000000000000000000f3";

const ORIGIN: string = "https://shop.example.com";
const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;

const now: number = Date.now();
const windowStart: Date = new Date(now - 30 * DAY);
const windowEnd: Date = new Date(now);
// The server clock the list judges "recording ended" by, pinned so two reads agree.
const listClock: number = now;

const inRetention: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 60),
).substring(0, 10);
const expired: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), -1),
).substring(0, 10);

// Visitors and people of the hand-written sessions; the background's never collide.
const V_JANE: string = "a1".repeat(16);
const V_SHARED: string = "a2".repeat(16);
const V_SKEW: string = "a3".repeat(16);
const V_SPLIT: string = "a4".repeat(16);
const V_MANY: string = "a5".repeat(16);
const K_JANE: string = "b1".repeat(32);
const K_FORMER: string = "b2".repeat(32);
const K_OTHER: string = "b3".repeat(32);

// Every hand-written session's id starts so; a background one's (an MD5) never does.
const FIXTURE_PREFIX: string = "f00000000000000000000";

const SESSIONS: {
  lateIdentify: string;
  switchedUser: string;
  skewedStart: string;
  splitMatch: string;
  newestMatchesBoth: string;
  otherApplication: string;
  outsideWindow: string;
  expired: string;
} = {
  lateIdentify: "f0000000000000000000000000000001",
  switchedUser: "f0000000000000000000000000000002",
  skewedStart: "f0000000000000000000000000000003",
  splitMatch: "f0000000000000000000000000000004",
  newestMatchesBoth: "f0000000000000000000000000000005",
  otherApplication: "f0000000000000000000000000000006",
  outsideWindow: "f0000000000000000000000000000007",
  expired: "f0000000000000000000000000000008",
};

// Seven sessions of one browser, a day apart, for paging.
const MANY_SESSIONS: Array<string> = Array.from(
  { length: 7 },
  (_value: unknown, index: number): string => {
    return `f00000000000000000000000000001${String(index).padStart(2, "0")}`;
  },
);
// Their finalized error counts: ties, so the errorCount sort pages through a tiebreak.
const MANY_ERRORS: Array<number> = [0, 3, 1, 3, 0, 2, 5];

interface HeaderVersion {
  sessionId: string;
  version: number;
  startTime: Date;
  rumApplicationId?: string;
  isFinalized?: boolean;
  identifiedUserKey?: string;
  identifiedUserLabel?: string;
  visitorId?: string;
  errorCount?: number;
  routes?: Array<string>;
  customSignalNames?: Array<string>;
  retentionDate?: string;
  durationMs?: number;
}

function headerRow(data: HeaderVersion): JSONObject {
  const applicationId: string = data.rumApplicationId || APPLICATION;
  const routes: Array<string> = data.routes ?? [`${ORIGIN}/`];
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
    sealedReason: data.isFinalized ? "idle" : "",
    durationMs: data.isFinalized ? String(data.durationMs ?? 60000) : "0",
    chunkCount: data.isFinalized ? 2 : 0,
    identifiedUserKey: data.identifiedUserKey ?? "",
    identifiedUserLabel: data.identifiedUserLabel ?? "",
    visitorId: data.visitorId ?? "",
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    errorCount: errorCount,
    hasError: errorCount > 0,
    rageClickCount: errorCount > 2 ? 1 : 0,
    entryUrl: routes[0] ?? "",
    exitUrl: routes[routes.length - 1] ?? "",
    routes: routes,
    customSignalNames: data.customSignalNames ?? [],
    customSignalCount: (data.customSignalNames ?? []).length,
    deviceType: "desktop",
    browserName: "Chrome",
    osName: "macOS",
    countryCode: "DK",
    tags: { build: String(data.version) },
    retentionDate: data.retentionDate ?? inRetention,
  };
}

const HEADERS: Array<HeaderVersion> = [
  /*
   * identify() was called after chunk 0: only the finalized header names
   * the person, and only it knows the error, the checkout and the signal.
   */
  {
    sessionId: SESSIONS.lateIdentify,
    version: 1000,
    startTime: new Date(now - 2 * HOUR),
    visitorId: V_JANE,
  },
  {
    sessionId: SESSIONS.lateIdentify,
    version: 2000,
    startTime: new Date(now - 2 * HOUR),
    isFinalized: true,
    visitorId: V_JANE,
    identifiedUserKey: K_JANE,
    identifiedUserLabel: "jane@example.com",
    errorCount: 2,
    routes: [`${ORIGIN}/`, `${ORIGIN}/checkout`],
    customSignalNames: ["Payment failed"],
  },
  /*
   * The page switched user, and the error, the route and the signal of
   * the first header were superseded: everything the old version matches,
   * the newest does not.
   */
  {
    sessionId: SESSIONS.switchedUser,
    version: 1000,
    startTime: new Date(now - 3 * HOUR),
    visitorId: V_SHARED,
    identifiedUserKey: K_FORMER,
    identifiedUserLabel: "former@example.com",
    errorCount: 1,
    routes: [`${ORIGIN}/old`],
    customSignalNames: ["Checkout error"],
  },
  {
    sessionId: SESSIONS.switchedUser,
    version: 2000,
    startTime: new Date(now - 3 * HOUR),
    isFinalized: true,
    visitorId: V_SHARED,
    identifiedUserKey: K_OTHER,
    identifiedUserLabel: "other@example.com",
    routes: [`${ORIGIN}/new`],
  },
  /*
   * The same, with versions that disagree on startTime: written while the
   * ingest's session-start memo was out of reach. The list groups by
   * sessionId, so the newest version decides even across start times.
   */
  {
    sessionId: SESSIONS.skewedStart,
    version: 1000,
    startTime: new Date(now - 4 * HOUR),
    visitorId: V_SKEW,
    identifiedUserKey: K_FORMER,
    errorCount: 4,
    routes: [`${ORIGIN}/old`],
    customSignalNames: ["Checkout error"],
  },
  {
    sessionId: SESSIONS.skewedStart,
    version: 2000,
    startTime: new Date(now - 4 * HOUR + 90 * 1000),
    isFinalized: true,
    visitorId: V_SKEW,
    identifiedUserKey: K_OTHER,
    routes: [`${ORIGIN}/new`],
  },
  // Each version matches one of two filters; none, and not the newest, both.
  {
    sessionId: SESSIONS.splitMatch,
    version: 1000,
    startTime: new Date(now - 5 * HOUR),
    errorCount: 1,
  },
  {
    sessionId: SESSIONS.splitMatch,
    version: 2000,
    startTime: new Date(now - 5 * HOUR),
    isFinalized: true,
    visitorId: V_SPLIT,
  },
  // Only the newest matches both.
  {
    sessionId: SESSIONS.newestMatchesBoth,
    version: 1000,
    startTime: new Date(now - 6 * HOUR),
  },
  {
    sessionId: SESSIONS.newestMatchesBoth,
    version: 2000,
    startTime: new Date(now - 6 * HOUR),
    isFinalized: true,
    visitorId: V_SPLIT,
    errorCount: 3,
  },
  // V_MANY's sessions that no list of this application in this window may show.
  {
    sessionId: SESSIONS.otherApplication,
    rumApplicationId: OTHER_APPLICATION,
    version: 1000,
    startTime: new Date(now - DAY),
    visitorId: V_MANY,
    errorCount: 1,
  },
  {
    sessionId: SESSIONS.outsideWindow,
    version: 1000,
    startTime: new Date(now - 40 * DAY),
    visitorId: V_MANY,
    errorCount: 1,
  },
  {
    sessionId: SESSIONS.expired,
    version: 1000,
    startTime: new Date(now - 3 * DAY - HOUR),
    visitorId: V_MANY,
    errorCount: 1,
    retentionDate: expired,
  },
  // Seven sessions of one browser; the newest is still live (no finalized header).
  ...MANY_SESSIONS.flatMap(
    (sessionId: string, index: number): Array<HeaderVersion> => {
      const startTime: Date = new Date(now - (index + 1) * DAY + index * HOUR);
      const provisional: HeaderVersion = {
        sessionId: sessionId,
        version: 1000,
        startTime: startTime,
        visitorId: V_MANY,
        routes: [`${ORIGIN}/many/${index}`],
      };

      if (index === 0) {
        return [provisional];
      }

      return [
        provisional,
        {
          sessionId: sessionId,
          version: 2000,
          startTime: startTime,
          isFinalized: true,
          visitorId: V_MANY,
          identifiedUserKey: index % 2 === 0 ? K_OTHER : "",
          errorCount: MANY_ERRORS[index] ?? 0,
          durationMs: 60000 + index * 7000,
          routes: [`${ORIGIN}/many/${index}`, `${ORIGIN}/checkout`],
        },
      ];
    },
  ),
];

// One chunk per session of V_MANY, so the User Flows chunk read has rows to find.
function chunkRow(sessionId: string, startTime: Date): JSONObject {
  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    sessionId: sessionId,
    tabId: "tab-1",
    chunkIndex: 0,
    version: "1000",
    rumApplicationId: APPLICATION,
    primaryEntityId: APPLICATION,
    primaryEntityType: "RealUserMonitor",
    sessionStartTime: OneUptimeDate.toClickhouseDateTime64(startTime),
    chunkStartOffsetMs: 0,
    chunkEndOffsetMs: 15000,
    chunkStartTime: OneUptimeDate.toClickhouseDateTime64(startTime),
    chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(startTime.getTime() + 15000),
    ),
    eventCount: 20,
    hasFullSnapshot: true,
    isFinal: false,
    isPinnedCopy: false,
    recorderKind: "dom",
    payloadEncoding: "identity",
    schemaVersion: 1,
    payload: "[]",
    payloadBytes: "100",
    url: `${ORIGIN}/checkout`,
    routes: [`${ORIGIN}/`, `${ORIGIN}/checkout`],
    retentionDate: inRetention,
  };
}

const CHUNKS: Array<JSONObject> = HEADERS.filter(
  (header: HeaderVersion): boolean => {
    return header.visitorId === V_MANY && header.version === 1000;
  },
).map((header: HeaderVersion): JSONObject => {
  return chunkRow(header.sessionId, header.startTime);
});

/*
 * 20,000 sessions of the same application over the window, each a
 * provisional and a finalized header, written as the ingest and finalizer
 * write them: about 3 sessions per browser, 40% of them identified (a third
 * of those only after chunk 0), routes from a pool of 50 that a few
 * dominate, 5% with an error and 5% with a signal.
 */
function backgroundInsert(table: string): string {
  return `INSERT INTO ${table} (projectId, rumApplicationId, primaryEntityId, primaryEntityType, startTime, clientReportedStartTime, endTime, sessionId, version, isFinalized, sealedReason, durationMs, chunkCount, errorCount, hasError, triggerReason, samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, browserName, osName, deviceType, countryCode, identifiedUserKey, visitorId, tags, retentionDate, _id, createdAt)
    SELECT
      '${projectId.toString()}',
      '${APPLICATION}',
      '${APPLICATION}',
      'RealUserMonitor',
      toDateTime64('${OneUptimeDate.toClickhouseDateTime64(windowStart)}', 9) + toIntervalMillisecond(intDiv(n * ${29 * DAY}, ${BACKGROUND_SESSIONS}) + ${HOUR}) AS rowStart,
      rowStart,
      rowStart + toIntervalSecond(60 + n % 600),
      lower(hex(MD5(concat('background-', toString(n))))),
      if(v = 0, 1000, 2000),
      v = 1,
      if(v = 1, 'idle', ''),
      if(v = 1, toInt128(60000 + (n % 600) * 1000), toInt128(0)),
      if(v = 1, 2, 0),
      toInt32(rowErrors),
      rowErrors > 0,
      'sampled',
      100,
      rowRoutes[1],
      rowRoutes[-1],
      rowRoutes,
      if(v = 1 AND cityHash64(n, 6) % 20 = 0, ['Payment failed'], []),
      ['Chrome', 'Firefox', 'Safari'][1 + cityHash64(n, 7) % 3],
      ['macOS', 'Windows', 'iOS'][1 + cityHash64(n, 8) % 3],
      ['desktop', 'mobile'][1 + cityHash64(n, 9) % 2],
      ['DK', 'US', 'DE'][1 + cityHash64(n, 10) % 3],
      if(cityHash64(n, 2) % 10 < 4 AND (v = 1 OR cityHash64(n, 3) % 3 != 0), lower(hex(SHA256(concat('background-user-', toString(visitorNo % 2000))))), ''),
      lower(hex(MD5(concat('background-visitor-', toString(visitorNo))))),
      map('build', toString(n % 7)),
      toDate('${inRetention}'),
      lower(hex(MD5(concat('row-', toString(number))))),
      now()
    FROM (
      SELECT
        number,
        intDiv(number, 2) AS n,
        number % 2 AS v,
        cityHash64(intDiv(number, 2), 1) % 6000 AS visitorNo,
        if(number % 2 = 1 AND cityHash64(intDiv(number, 2), 5) % 20 = 0, 1 + cityHash64(intDiv(number, 2), 11) % 4, 0) AS rowErrors,
        arrayMap(i -> concat('${ORIGIN}/p/', toString(toUInt32(pow((cityHash64(intDiv(number, 2), 4, i) % 1000) / 1000.0, 3) * 50))), range(toUInt64(1 + cityHash64(intDiv(number, 2), 12) % 4))) AS rowRoutes
      FROM numbers(${2 * BACKGROUND_SESSIONS})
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

// Paging stops here: a broad filter's later pages read like its first.
const MAX_PAGES: number = 4;

interface WalkedList {
  pages: Array<Array<SessionReplayListItem>>;
  cursors: Array<SessionReplayListCursor | null>;
  statements: Array<string>;
}

/*
 * Every page of a list, up to MAX_PAGES, as the Dashboard walks it: each
 * request with the previous page's cursor. `withoutSemiJoin` reads them as
 * they were read before #12240, with no selective filter in the WHERE.
 */
async function walkList(
  variant: ListVariant,
  sortBy: SessionReplaySortBy,
  withoutSemiJoin: boolean,
): Promise<WalkedList> {
  const walked: WalkedList = { pages: [], cursors: [], statements: [] };
  const spies: Array<ReturnType<typeof jest.spyOn>> = [
    jest.spyOn(RumSessionService, "executeQuery"),
  ];

  if (withoutSemiJoin) {
    spies.push(
      jest
        .spyOn(SessionReplayReadService, "getListSemiJoinMatches")
        .mockReturnValue([]),
    );
  }

  try {
    let cursor: SessionReplayListCursor | null = null;

    for (let page: number = 0; page < MAX_PAGES; page++) {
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

      walked.pages.push(result.sessions);
      walked.cursors.push(result.nextCursor);
      cursor = result.nextCursor;

      if (!cursor) {
        break;
      }
    }

    walked.statements = (spies[0]!.mock.calls as Array<Array<unknown>>).map(
      (call: Array<unknown>): string => {
        return (call[0] as Statement).query;
      },
    );
  } finally {
    for (const spy of spies) {
      spy.mockRestore();
    }
  }

  return walked;
}

async function listedIds(
  filters: SessionReplayListFilters,
  limit: number = 50,
): Promise<Array<string>> {
  const walked: WalkedList = await walkList(
    { name: "", filters: filters, limit: limit },
    "startTime",
    false,
  );

  return walked.pages.flat().map((session: SessionReplayListItem): string => {
    return session.sessionId;
  });
}

const SORTS: Array<SessionReplaySortBy> = [
  "startTime",
  "errorCount",
  "durationMs",
  "frustration",
];

// The filters a semi-join narrows, alone and with the HAVING-only ones beside them.
function variantsFor(background: {
  visitorId: string;
  identifiedUserKey: string;
  rareRoute: string;
  commonRoute: string;
}): Array<ListVariant> {
  return [
    {
      name: "visitor with seven sessions",
      filters: { visitorId: V_MANY },
      limit: 3,
    },
    {
      name: "visitor, late identify",
      filters: { visitorId: V_JANE },
      limit: 3,
    },
    {
      name: "visitor, switched user",
      filters: { visitorId: V_SHARED },
      limit: 3,
    },
    { name: "visitor, skewed start", filters: { visitorId: V_SKEW }, limit: 3 },
    { name: "visitor, split match", filters: { visitorId: V_SPLIT }, limit: 3 },
    {
      name: "visitor with an error, split match",
      filters: { visitorId: V_SPLIT, hasError: true },
      limit: 3,
    },
    {
      name: "visitor with an error",
      filters: { visitorId: V_MANY, hasError: true },
      limit: 2,
    },
    {
      name: "visitor, finalized, on a route",
      filters: {
        visitorId: V_MANY,
        isFinalized: true,
        route: `${ORIGIN}/checkout`,
      },
      limit: 2,
    },
    {
      name: "user, late identify",
      filters: { identifiedUserKeys: [K_JANE] },
      limit: 3,
    },
    {
      name: "user of superseded versions",
      filters: { identifiedUserKeys: [K_FORMER] },
      limit: 3,
    },
    {
      name: "user of newest versions",
      filters: { identifiedUserKeys: [K_OTHER] },
      limit: 2,
    },
    {
      name: "user, with the label searched",
      filters: { identifiedUserKeys: [K_OTHER], search: "other@" },
      limit: 2,
    },
    {
      name: "route of a newest version",
      filters: { route: `${ORIGIN}/checkout` },
      limit: 3,
    },
    {
      name: "route of superseded versions",
      filters: { route: `${ORIGIN}/old` },
      limit: 3,
    },
    {
      name: "signal of a newest version",
      filters: { customSignalName: "Payment failed" },
      limit: 25,
    },
    {
      name: "signal of superseded versions",
      filters: { customSignalName: "Checkout error" },
      limit: 3,
    },
    { name: "errors", filters: { hasError: true }, limit: 40 },
    {
      name: "errors on a rare route",
      filters: { hasError: true, route: background.rareRoute },
      limit: 10,
    },
    {
      name: "errors, frustrated, in Chrome",
      filters: {
        hasError: true,
        hasFrustration: true,
        browserNames: ["Chrome"],
      },
      limit: 10,
    },
    {
      name: "no errors",
      filters: { hasError: false, visitorId: V_SPLIT },
      limit: 3,
    },
    {
      name: "background visitor",
      filters: { visitorId: background.visitorId },
      limit: 2,
    },
    {
      name: "background user",
      filters: { identifiedUserKeys: [background.identifiedUserKey] },
      limit: 2,
    },
    { name: "rare route", filters: { route: background.rareRoute }, limit: 50 },
    {
      name: "common route",
      filters: { route: background.commonRoute },
      limit: 50,
    },
    {
      name: "common route, long sessions, tagged",
      filters: {
        route: background.commonRoute,
        minDurationMs: 300000,
        tags: { build: "3" },
      },
      limit: 20,
    },
  ];
}

interface Background {
  visitorId: string;
  identifiedUserKey: string;
  rareRoute: string;
  commonRoute: string;
}

async function pickBackground(client: ClickhouseClient): Promise<Background> {
  const first: (query: string) => Promise<string> = async (
    query: string,
  ): Promise<string> => {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: query,
      format: "JSONEachRow",
    });
    const [row] = (await result.json()) as Array<{ value: string }>;

    return row!.value;
  };
  const table: string = `${database}.RumSessionV1`;
  const background: string = `NOT startsWith(sessionId, '${FIXTURE_PREFIX}')`;

  return {
    // A browser with a few sessions spread over the window.
    visitorId: await first(
      `SELECT visitorId AS value FROM ${table} WHERE ${background} GROUP BY visitorId HAVING uniqExact(sessionId) = 4 ORDER BY visitorId LIMIT 1`,
    ),
    identifiedUserKey: await first(
      `SELECT identifiedUserKey AS value FROM ${table} WHERE ${background} AND identifiedUserKey != '' GROUP BY identifiedUserKey ORDER BY uniqExact(sessionId) DESC, identifiedUserKey LIMIT 1`,
    ),
    rareRoute: await first(
      `SELECT route AS value FROM ${table} ARRAY JOIN routes AS route WHERE ${background} GROUP BY route ORDER BY uniqExact(sessionId), route LIMIT 1`,
    ),
    commonRoute: await first(
      `SELECT route AS value FROM ${table} ARRAY JOIN routes AS route WHERE ${background} GROUP BY route ORDER BY uniqExact(sessionId) DESC, route LIMIT 1`,
    ),
  };
}

integration("the session list narrowed by a semi-join (#12240)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let options: ClickHouseClientConfigOptions;
  let originals: Array<ServiceConnection> = [];
  let background: Background;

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
    await insertJson(client, `${database}.RumSessionChunkV1`, CHUNKS);

    originals = pointServicesAt(clickhouse, client);
    background = await pickBackground(client);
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

  test("the fixture keeps every version, and the background spans hundreds of granules", async () => {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT count() AS rows, uniqExact(sessionId) AS sessions, uniqExact(_part, intDiv(_part_offset, ${GRANULE_ROWS})) AS granules FROM ${database}.RumSessionV1`,
      format: "JSONEachRow",
    });
    const [layout] = (await result.json()) as Array<{
      rows: string | number;
      sessions: string | number;
      granules: string | number;
    }>;

    expect(Number(layout!.rows)).toBe(2 * BACKGROUND_SESSIONS + HEADERS.length);
    expect(Number(layout!.sessions)).toBe(
      BACKGROUND_SESSIONS +
        new Set(
          HEADERS.map((h: HeaderVersion) => {
            return h.sessionId;
          }),
        ).size,
    );
    expect(Number(layout!.granules)).toBeGreaterThan(600);

    // The picks are what their names say.
    expect(background.visitorId).toMatch(/^[0-9a-f]{32}$/);
    expect(background.identifiedUserKey).toMatch(/^[0-9a-f]{64}$/);
    expect(background.rareRoute).not.toBe(background.commonRoute);
  });

  /*
   * The acceptance criterion: what the read without the semi-join returns,
   * the read with it returns - page by page, sort by sort.
   */
  test("every list, page and cursor is the one the read without the semi-join returns", async () => {
    let compared: number = 0;

    for (const variant of variantsFor(background)) {
      for (const sortBy of SORTS) {
        const narrowed: WalkedList = await walkList(variant, sortBy, false);
        const before: WalkedList = await walkList(variant, sortBy, true);

        expect([variant.name, sortBy, narrowed.pages]).toEqual([
          variant.name,
          sortBy,
          before.pages,
        ]);
        expect(narrowed.cursors).toEqual(before.cursors);

        // The two really are the two reads.
        const selective: boolean =
          SessionReplayReadService.getListSemiJoinMatches(variant.filters)
            .length > 0;

        /*
         * Every read that judges the filters over the window carries the
         * semi-join. The read narrowed to the page's sessions does not
         * (#12248): its sessions were already found through it.
         */
        for (const statement of narrowed.statements) {
          const isNarrowedToPage: boolean =
            statement.includes("AND sessionId IN (");

          expect(statement.includes("GLOBAL IN")).toBe(
            selective && !isNarrowedToPage,
          );
        }

        for (const statement of before.statements) {
          expect(statement).not.toContain("GLOBAL IN");
        }

        compared += narrowed.pages.flat().length;
      }
    }

    // Enough rows were compared for the equality to mean something.
    expect(compared).toBeGreaterThan(1000);
  });

  test("a provisional header without the key and a finalized one with it is found by the key", async () => {
    expect(await listedIds({ identifiedUserKeys: [K_JANE] })).toEqual([
      SESSIONS.lateIdentify,
    ]);
    expect(await listedIds({ visitorId: V_JANE, hasError: true })).toEqual([
      SESSIONS.lateIdentify,
    ]);
    expect(
      await listedIds({ route: `${ORIGIN}/checkout`, visitorId: V_JANE }),
    ).toEqual([SESSIONS.lateIdentify]);
    expect(
      await listedIds({
        customSignalName: "Payment failed",
        visitorId: V_JANE,
      }),
    ).toEqual([SESSIONS.lateIdentify]);
  });

  test("a session whose older version matches and whose newest does not is not found", async () => {
    // Whatever the older version said, and whatever start time it carried.
    expect(await listedIds({ identifiedUserKeys: [K_FORMER] })).toEqual([]);
    expect(await listedIds({ route: `${ORIGIN}/old` })).toEqual([]);
    expect(await listedIds({ customSignalName: "Checkout error" })).toEqual([]);
    expect(await listedIds({ visitorId: V_SHARED, hasError: true })).toEqual(
      [],
    );
    expect(await listedIds({ visitorId: V_SKEW, hasError: true })).toEqual([]);

    /*
     * The newest versions' key finds both - the skewed one at its newest
     * start, without the older version's error - beside the browser's
     * sessions whose finalized header names the same person.
     */
    const walked: WalkedList = await walkList(
      { name: "", filters: { identifiedUserKeys: [K_OTHER] }, limit: 50 },
      "startTime",
      false,
    );
    const sessions: Array<SessionReplayListItem> = walked.pages.flat();
    const skewed: SessionReplayListItem | undefined = sessions.find(
      (session: SessionReplayListItem): boolean => {
        return session.sessionId === SESSIONS.skewedStart;
      },
    );

    expect(
      sessions.map((session: SessionReplayListItem): string => {
        return session.sessionId;
      }),
    ).toEqual([
      SESSIONS.switchedUser,
      SESSIONS.skewedStart,
      MANY_SESSIONS[2]!,
      MANY_SESSIONS[4]!,
      MANY_SESSIONS[6]!,
    ]);
    expect(skewed?.startTime.getTime()).toBe(now - 4 * HOUR + 90 * 1000);
    expect(skewed?.errorCount).toBe(0);
    expect(skewed?.routes).toEqual([`${ORIGIN}/new`]);
  });

  test("two filters match a session only when one version - the newest - matches both", async () => {
    expect(await listedIds({ visitorId: V_SPLIT })).toEqual([
      SESSIONS.splitMatch,
      SESSIONS.newestMatchesBoth,
    ]);
    expect(await listedIds({ visitorId: V_SPLIT, hasError: true })).toEqual([
      SESSIONS.newestMatchesBoth,
    ]);
  });

  test("another application's, an older and an expired session of the browser never appear", async () => {
    const listed: Array<string> = await listedIds({ visitorId: V_MANY }, 2);

    expect(listed).toEqual(MANY_SESSIONS);
    expect(listed).not.toContain(SESSIONS.otherApplication);
    expect(listed).not.toContain(SESSIONS.outsideWindow);
    expect(listed).not.toContain(SESSIONS.expired);
  });

  test("the browser's live session is listed beside its finalized ones, sorted and paged by errors", async () => {
    const walked: WalkedList = await walkList(
      { name: "", filters: { visitorId: V_MANY }, limit: 3 },
      "errorCount",
      false,
    );
    const errors: Array<[string, number]> = walked.pages
      .flat()
      .map((session: SessionReplayListItem): [string, number] => {
        return [session.sessionId, session.errorCount];
      });

    expect(walked.pages).toHaveLength(3);
    // Most errors first, ties newest session id first.
    expect(errors).toEqual([
      [MANY_SESSIONS[6]!, 5],
      [MANY_SESSIONS[3]!, 3],
      [MANY_SESSIONS[1]!, 3],
      [MANY_SESSIONS[5]!, 2],
      [MANY_SESSIONS[2]!, 1],
      [MANY_SESSIONS[4]!, 0],
      [MANY_SESSIONS[0]!, 0],
    ]);
    expect(
      walked.pages.flat().find((session: SessionReplayListItem): boolean => {
        return session.sessionId === MANY_SESSIONS[0];
      })?.isFinalized,
    ).toBe(false);
  });

  interface ReadStats {
    marks: number;
    readRows: number;
  }

  // The marks a list's read selected and the rows it read, from the server's own log.
  async function readStatsOf(statement: Statement): Promise<ReadStats> {
    const queryId: string = `list-semi-join-${ObjectID.generate().toString()}`;
    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
      query_id: queryId,
    });
    await result.json();

    for (let attempt: number = 0; attempt < 100; attempt++) {
      await client.command({ query: "SYSTEM FLUSH LOGS" });

      const logged: { json: () => Promise<unknown> } = await client.query({
        query:
          "SELECT sum(ProfileEvents['SelectedMarks']) AS marks, sum(read_rows) AS readRows, count() AS entries FROM system.query_log WHERE type = 'QueryFinish' AND (query_id = {id:String} OR initial_query_id = {id:String})",
        query_params: { id: queryId },
        format: "JSONEachRow",
      });
      const [row] = (await logged.json()) as Array<{
        marks: string | number;
        readRows: string | number;
        entries: string | number;
      }>;

      if (Number(row!.entries) > 0) {
        return { marks: Number(row!.marks), readRows: Number(row!.readRows) };
      }

      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 100);
      });
    }

    throw new Error(`No query_log entry for ${queryId}.`);
  }

  /*
   * The whole list statement listSessions sends for these filters, with or
   * without its semi-join. readListPageFirst answers null, so the whole
   * statement is the read: the one a page found first (#12248) narrows.
   */
  async function listStatement(
    filters: SessionReplayListFilters,
    withoutSemiJoin: boolean,
  ): Promise<Statement> {
    const walked: ReturnType<typeof jest.spyOn> = jest.spyOn(
      RumSessionService,
      "executeQuery",
    );
    jest
      .spyOn(SessionReplayReadService, "readListPageFirst")
      .mockResolvedValue(null);

    if (withoutSemiJoin) {
      jest
        .spyOn(SessionReplayReadService, "getListSemiJoinMatches")
        .mockReturnValue([]);
    }

    await SessionReplayReadService.listSessions({
      projectId: projectId,
      rumApplicationId: new ObjectID(APPLICATION),
      startTime: windowStart,
      endTime: windowEnd,
      filters: filters,
      limit: 50,
      includeIdentifiedUserLabel: false,
      nowUnixMs: listClock,
    });

    const statement: Statement = walked.mock.calls[0]![0] as Statement;
    jest.restoreAllMocks();

    return statement;
  }

  test("a browser's sessions are found in a few granules instead of every one in the window", async () => {
    for (const visitorId of [V_MANY, background.visitorId]) {
      const narrowed: ReadStats = await readStatsOf(
        await listStatement({ visitorId: visitorId }, false),
      );
      const before: ReadStats = await readStatsOf(
        await listStatement({ visitorId: visitorId }, true),
      );

      // The read without the semi-join selects every granule of the window.
      expect(before.marks).toBeGreaterThan(600);
      // The subquery's and the narrowed read's granules together: a small fraction.
      expect(narrowed.marks * 10).toBeLessThan(before.marks);
      expect(narrowed.readRows * 10).toBeLessThan(before.readRows);
    }
  });

  test("EXPLAIN shows idx_visitor_id dropping the subquery's granules, and the bloom filter of sessionId the read's", async () => {
    const statement: Statement = await listStatement(
      { visitorId: background.visitorId },
      false,
    );
    const query: string = statement.query;
    const start: number = query.indexOf("GLOBAL IN (") + "GLOBAL IN (".length;
    const end: number = query.indexOf(") GROUP BY");
    const subquery: string = query.substring(start, end);

    expect(subquery).toContain("SELECT sessionId");

    const granulesOf: (plan: string, index: string) => [number, number] = (
      plan: string,
      index: string,
    ): [number, number] => {
      const at: number = plan.indexOf(`Name: ${index}`);

      expect(at).toBeGreaterThan(0);

      const match: RegExpMatchArray | null = plan
        .substring(at)
        .match(/Granules: (\d+)\/(\d+)/);

      return [Number(match![1]), Number(match![2])];
    };

    const explain: (text: string) => Promise<string> = async (
      text: string,
    ): Promise<string> => {
      const result: { text: () => Promise<string> } = await client.query({
        query: `EXPLAIN indexes = 1 ${text}`,
        query_params: statement.query_params,
        format: "TabSeparatedRaw",
      });

      return result.text();
    };

    const [visitorKept, visitorOf] = granulesOf(
      await explain(subquery),
      "idx_visitor_id",
    );

    expect(visitorOf).toBeGreaterThan(600);
    // Its four sessions' granules and the bloom filter's few false positives.
    expect(visitorKept).toBeLessThan(visitorOf / 20);

    const [sessionKept, sessionOf] = granulesOf(
      await explain(query),
      RUM_SESSION_ID_INDEX_NAME,
    );

    expect(sessionKept).toBeLessThan(sessionOf / 10);
  });

  test("User Flows narrowed to a person is what it was without the semi-join", async () => {
    const scopes: Array<UserFlowJourneysScope> = [
      { kind: "visitor", visitorId: V_MANY },
      { kind: "visitor", visitorId: V_SKEW },
      { kind: "visitor", visitorId: background.visitorId },
      { kind: "user", identifiedUserKeys: [K_OTHER] },
      { kind: "user", identifiedUserKeys: [K_FORMER] },
      { kind: "user", identifiedUserKeys: [K_JANE] },
      { kind: "user", identifiedUserKeys: [background.identifiedUserKey] },
    ];

    for (const scope of scopes) {
      const read: () => Promise<UserFlowJourneysResponseDto> =
        (): Promise<UserFlowJourneysResponseDto> => {
          return SessionReplayUserFlowReadService.readJourneys({
            projectId: projectId,
            rumApplicationId: new ObjectID(APPLICATION),
            startTime: windowStart,
            endTime: windowEnd,
            scope: scope,
            includeIdentifiedUserLabel: true,
          });
        };

      const narrowed: UserFlowJourneysResponseDto = await read();

      jest
        .spyOn(SessionReplayUserFlowReadService, "getScopeSemiJoinMatches")
        .mockReturnValue([]);
      const before: UserFlowJourneysResponseDto = await read();
      jest.restoreAllMocks();

      expect([scope, narrowed]).toEqual([scope, before]);
    }

    // The superseded key finds nobody; the browser's chunks are read through the nested semi-join.
    const former: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys({
        projectId: projectId,
        rumApplicationId: new ObjectID(APPLICATION),
        startTime: windowStart,
        endTime: windowEnd,
        scope: { kind: "user", identifiedUserKeys: [K_FORMER] },
      });
    const many: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys({
        projectId: projectId,
        rumApplicationId: new ObjectID(APPLICATION),
        startTime: windowStart,
        endTime: windowEnd,
        scope: { kind: "visitor", visitorId: V_MANY },
      });

    expect(former.sessions).toEqual([]);
    expect(former.sessionsInWindow).toBe(0);
    expect(many.sessionsInWindow).toBe(MANY_SESSIONS.length);
    expect(many.sessions).toHaveLength(MANY_SESSIONS.length);
    expect(many.pages).toContain(`${ORIGIN}/checkout`);
  });

  /*
   * A connection to `databaseName` that reads with ClickHouse's older
   * analyzer, as a server or profile that sets enable_analyzer = 0 (under
   * either of its names) still does; null on a server without it.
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

    // The connection really reads with the older analyzer.
    const analyzer: { json: () => Promise<unknown> } = await olderClient.query({
      query: "SELECT toUInt8(getSetting({name:String})) AS analyzer",
      query_params: { name: setting.name },
      format: "JSONEachRow",
    });
    const [row] = (await analyzer.json()) as Array<{
      analyzer: string | number;
    }>;

    expect(Number(row!.analyzer)).toBe(0);

    return { database: olderDatabase, client: olderClient };
  }

  test("a server on the older analyzer lists the same, and User Flows reads the same", async () => {
    const older: Connection | null = await connectWithOlderAnalyzer(database);

    // A server without the older analyzer has nothing to list differently.
    if (!older) {
      return;
    }

    try {
      for (const variant of variantsFor(background)) {
        const current: WalkedList = await walkList(variant, "startTime", false);
        const olderList: WalkedList = await readingThrough(
          older,
          (): Promise<WalkedList> => {
            return walkList(variant, "startTime", false);
          },
        );

        expect([variant.name, olderList.pages]).toEqual([
          variant.name,
          current.pages,
        ]);
        expect(olderList.cursors).toEqual(current.cursors);
      }

      // A person is asked for by every key they were recorded under (#13027).
      const scopes: Array<UserFlowJourneysScope> = [
        { kind: "visitor", visitorId: V_MANY },
        { kind: "user", identifiedUserKeys: [K_OTHER] },
        { kind: "user", identifiedUserKeys: [K_FORMER] },
      ];

      for (const scope of scopes) {
        const read: () => Promise<UserFlowJourneysResponseDto> =
          (): Promise<UserFlowJourneysResponseDto> => {
            return SessionReplayUserFlowReadService.readJourneys({
              projectId: projectId,
              rumApplicationId: new ObjectID(APPLICATION),
              startTime: windowStart,
              endTime: windowEnd,
              scope: scope,
            });
          };

        expect(await readingThrough(older, read)).toEqual(await read());
      }
    } finally {
      await older.database.disconnect();
    }
  });

  /*
   * A sharded install: the same rows through Distributed tables over two
   * shards (each session's versions on one shard, as the sharding key puts
   * them). Every list is the one a single shard returns; GLOBAL builds the
   * semi-join's set once and hands it to both, where a plain IN would be
   * refused (Code 288).
   */
  shardedIntegration("through two shards", () => {
    let shardDatabases: Array<string> = [];
    let sharded: ClickhouseDatabase | undefined;
    let shardedClient: ClickhouseClient | undefined;

    async function throughShards<T>(read: () => Promise<T>): Promise<T> {
      return readingThrough(
        { database: sharded!, client: shardedClient! },
        read,
      );
    }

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

    test("each shard holds some of the browser's sessions", async () => {
      for (const shardDatabase of shardDatabases) {
        const result: { json: () => Promise<unknown> } = await client.query({
          query: `SELECT uniqExact(sessionId) AS sessions FROM ${shardDatabase}.RumSessionV1Local WHERE visitorId = {visitor:String}`,
          query_params: { visitor: V_MANY },
          format: "JSONEachRow",
        });
        const [row] = (await result.json()) as Array<{
          sessions: string | number;
        }>;

        expect(Number(row!.sessions)).toBeGreaterThan(0);
      }
    });

    test("every list is the one a single shard returns", async () => {
      for (const variant of variantsFor(background)) {
        for (const sortBy of [
          "startTime",
          "errorCount",
        ] as Array<SessionReplaySortBy>) {
          const single: WalkedList = await walkList(variant, sortBy, false);
          const shardedList: WalkedList = await throughShards(
            (): Promise<WalkedList> => {
              return walkList(variant, sortBy, false);
            },
          );

          expect([variant.name, sortBy, shardedList.pages]).toEqual([
            variant.name,
            sortBy,
            single.pages,
          ]);
          expect(shardedList.cursors).toEqual(single.cursors);
        }
      }
    });

    /*
     * User Flows (#12485): its chunk read is keyed by the window's newest
     * sessions, a subquery over the headers. Through Distributed tables a
     * plain IN over it is refused (Code 288), and the whole request failed.
     * GLOBAL picks the newest sessions once, across both shards. Each shard
     * holds some of the browser's seven sessions, so with a cap of 3 a set
     * picked shard by shard would hold at least four.
     */
    interface FlowRead {
      scope: UserFlowJourneysScope | undefined;
      maxSessions: number | undefined;
    }

    const FLOW_READS: Array<FlowRead> = [
      { scope: undefined, maxSessions: undefined },
      { scope: undefined, maxSessions: 3 },
      { scope: { kind: "visitor", visitorId: V_MANY }, maxSessions: undefined },
      { scope: { kind: "visitor", visitorId: V_MANY }, maxSessions: 3 },
      { scope: { kind: "visitor", visitorId: V_SKEW }, maxSessions: undefined },
      {
        scope: { kind: "user", identifiedUserKeys: [K_JANE] },
        maxSessions: undefined,
      },
      {
        scope: { kind: "user", identifiedUserKeys: [K_FORMER] },
        maxSessions: undefined,
      },
      {
        scope: { kind: "session", sessionId: MANY_SESSIONS[0]! },
        maxSessions: undefined,
      },
    ];

    function flowRequest(read: FlowRead): UserFlowJourneysRequest {
      return {
        projectId: projectId,
        rumApplicationId: new ObjectID(APPLICATION),
        startTime: windowStart,
        endTime: windowEnd,
        scope: read.scope,
        maxSessions: read.maxSessions,
        includeIdentifiedUserLabel: true,
      };
    }

    function readFlows(
      read: FlowRead,
    ): () => Promise<UserFlowJourneysResponseDto> {
      return (): Promise<UserFlowJourneysResponseDto> => {
        return SessionReplayUserFlowReadService.readJourneys(flowRequest(read));
      };
    }

    // The sessions whose chunks the chunk read returns, in order.
    function readChunkSessions(read: FlowRead): () => Promise<Array<string>> {
      return async (): Promise<Array<string>> => {
        const results: Results = await RumSessionChunkService.executeQuery(
          SessionReplayUserFlowReadService.buildChunkStatement(
            flowRequest(read),
            clampUserFlowMaxSessions(read.maxSessions),
          ),
        );
        const json: DbJSONResponse = await results.json<{
          data?: Array<JSONObject>;
        }>();

        return (json.data || [])
          .map((row: JSONObject): string => {
            return String(row["flowSessionId"]);
          })
          .sort();
      };
    }

    test("User Flows reads what a single shard reads", async () => {
      for (const read of FLOW_READS) {
        const single: UserFlowJourneysResponseDto = await readFlows(read)();
        const shardedFlows: UserFlowJourneysResponseDto = await throughShards(
          readFlows(read),
        );

        expect([read, shardedFlows]).toEqual([read, single]);
        expect([read, await throughShards(readChunkSessions(read))]).toEqual([
          read,
          await readChunkSessions(read)(),
        ]);
      }

      /*
       * Not vacuous: the browser's newest three, picked across both shards,
       * with their journeys, and only their chunks read.
       */
      const newestThree: FlowRead = {
        scope: { kind: "visitor", visitorId: V_MANY },
        maxSessions: 3,
      };
      const flows: UserFlowJourneysResponseDto = await throughShards(
        readFlows(newestThree),
      );

      expect(flows.sessions).toHaveLength(3);
      expect(flows.sessionsInWindow).toBe(MANY_SESSIONS.length);
      expect(flows.pages).toContain(`${ORIGIN}/checkout`);
      // The browser's newest three are its first three, a day apart from now.
      expect(await throughShards(readChunkSessions(newestThree))).toEqual(
        MANY_SESSIONS.slice(0, 3),
      );
    });

    /*
     * A read over everyone finds the window's newest sessions in the sort
     * key first, then groups only the sessions that read reached (#12538):
     * the header read takes them by a GLOBAL IN over the Distributed header
     * table, as the chunk read does.
     */
    test("User Flows over everyone groups only the sessions its key read reached, across both shards", async () => {
      const everyone: FlowRead = { scope: undefined, maxSessions: 3 };
      const spies: Array<ReturnType<typeof jest.spyOn>> = [
        jest.spyOn(RumSessionService, "executeQuery"),
        jest.spyOn(RumSessionChunkService, "executeQuery"),
      ];
      let queries: Array<string> = [];
      let flows: UserFlowJourneysResponseDto | null = null;

      try {
        flows = await throughShards(readFlows(everyone));
        queries = spies.flatMap(
          (spy: ReturnType<typeof jest.spyOn>): Array<string> => {
            return (spy.mock.calls as Array<Array<unknown>>).map(
              (call: Array<unknown>): string => {
                return (call[0] as Statement).query;
              },
            );
          },
        );
      } finally {
        for (const spy of spies) {
          spy.mockRestore();
        }
      }

      expect(
        queries.filter((query: string): boolean => {
          return query.includes("AS newestSessionId");
        }).length,
      ).toBeGreaterThan(0);
      expect(
        queries.filter((query: string): boolean => {
          return (
            query.includes("AS flowDeviceType") && query.includes("GLOBAL IN")
          );
        }).length,
      ).toBeGreaterThan(0);
      expect(
        queries.filter((query: string): boolean => {
          return (
            query.includes("AS flowPages") && !query.includes("flowNewestStart")
          );
        }).length,
      ).toBeGreaterThan(0);
      expect(flows?.sessions).toHaveLength(3);
      expect(flows).toEqual(await readFlows(everyone)());
    });

    test("on the older analyzer, too", async () => {
      const older: Connection | null = await connectWithOlderAnalyzer(
        shardDatabases[0]!,
      );

      if (!older) {
        return;
      }

      try {
        for (const variant of variantsFor(background)) {
          const single: WalkedList = await walkList(
            variant,
            "startTime",
            false,
          );
          const olderList: WalkedList = await readingThrough(
            older,
            (): Promise<WalkedList> => {
              return walkList(variant, "startTime", false);
            },
          );

          expect([variant.name, olderList.pages]).toEqual([
            variant.name,
            single.pages,
          ]);
          expect(olderList.cursors).toEqual(single.cursors);
        }

        for (const read of FLOW_READS) {
          expect([read, await readingThrough(older, readFlows(read))]).toEqual([
            read,
            await readFlows(read)(),
          ]);
        }
      } finally {
        await older.database.disconnect();
      }
    });
  });
});

describe("session list semi-join ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI, on one shard and on two", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardFixture).toBeTruthy();
    }
  });
});
