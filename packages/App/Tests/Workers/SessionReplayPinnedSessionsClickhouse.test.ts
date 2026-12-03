import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import RumSessionPin from "Common/Models/DatabaseModels/RumSessionPin";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * Rum:MaterializePinnedSessions against a real ClickHouse server (#12559).
 *
 * SessionReplayPinMaterializer.test.ts and SessionReplayPinnedSessions.test.ts
 * check the job's SQL as text and fake ClickHouse's answers, so neither
 * could tell that its statements read their own values. Each copy named
 * the value it writes after the column it fills (`true AS isPinnedCopy`),
 * and ClickHouse reads a SELECT alias before a column of the same name, in
 * WHERE and ORDER BY too. The chunk copy's `isPinnedCopy = false` read
 * `true = false`, so it copied nothing, and a pin kept no recording. The
 * header copy and the revert ordered by a constant, so they took whichever
 * header version ClickHouse read first. The read of the retention a
 * session would have without its pin put an aggregate in its WHERE and
 * failed every time, so no pin was ever reverted. This suite runs each
 * statement the job sends on rows written as ingest and the finalizer
 * write them, with merges stopped so every version stays a row of its own:
 *
 *   1. The chunk copy pins each chunk's newest delivery that has not
 *      expired, of the pinned session alone. A re-run copies nothing
 *      more, and a chunk that arrives after the pin is topped up alone.
 *   2. The header copy pins the newest header, the finalized one.
 *   3. The reads the job decides on: a session's header state, the chunks
 *      it can copy, and the retention it would have without its pin.
 *   4. The revert writes the winning header back with that retention, as
 *      an ordinary row.
 *   5. The job itself, with its pin store faked: pins are materialized,
 *      deferred or removed, a live pin is topped up, and an unpinned
 *      session goes back to ordinary retention.
 *   6. ClickHouse's older analyzer (enable_analyzer = 0) does the same.
 *   7. Through Distributed tables over two shards, the copies work under
 *      each parallel_distributed_insert_select. A plain NOT IN in the
 *      chunk copy is refused there (Code 288) when the copy runs on the
 *      node that received it, as it does by default before ClickHouse 25.7.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * and TEST_CLICKHOUSE_TWO_SHARD_CLUSTER at the cluster of two shards that
 * Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml gives it (which
 * also defines this suite's own cluster of two, session_replay_pin_two_shards).
 * From packages/App:
 *
 *   docker run -d --rm --name session-replay-pin-ch -p 18125:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Workers/SessionReplayPinnedSessionsClickhouse.test.ts
 *
 * The suite creates and drops only its own databases. The App Test
 * workflow provides both variables, and the guard at the bottom fails the
 * run there if they ever go missing.
 * ------------------------------------------------------------------
 */

/* RunCron registers a repeatable BullMQ job at import time. */
jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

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

/*
 * What the job keeps in Redis: the erasure tombstone, a set no session
 * here is in, and the marker the reconcile writes after a revert.
 */
const mockRedisStrings: Map<string, string> = new Map<string, string>();

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return {
          sismember: (): Promise<number> => {
            return Promise.resolve(0);
          },
          exists: (key: string): Promise<number> => {
            return Promise.resolve(mockRedisStrings.has(key) ? 1 : 0);
          },
          set: (key: string, value: string): Promise<"OK"> => {
            mockRedisStrings.set(key, value);
            return Promise.resolve("OK");
          },
        };
      },
      isConnected: (): boolean => {
        return true;
      },
    },
  };
});

import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import RumSessionPinService from "Common/Server/Services/RumSessionPinService";
import AnalyticsDatabaseService, {
  ClickHouseSettings,
  ClickhouseExecuteOptions,
  MigrationExecuteOptions,
} from "Common/Server/Services/AnalyticsDatabaseService";
import {
  buildChunkCopyStatement,
  buildHeaderCopyStatement,
  buildHeaderRetentionRevertStatement,
  buildOrdinaryRetentionStatement,
  buildRetainedChunkCountStatement,
  MaterializeRunSummary,
  materializePinnedSessions,
  readHeaderState,
  reconcilePinnedCopies,
} from "../../FeatureSet/Workers/Jobs/Rum/MaterializePinnedSessions";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

/*
 * Set where Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml is
 * installed, which defines this suite's cluster of two beside the other
 * suites': shard databases of its own, so no suite drops another's.
 */
const twoShardFixture: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];
const TWO_SHARD_CLUSTER: string = "session_replay_pin_two_shards";

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const shardedIntegration: typeof describe.skip =
  endpoint && twoShardFixture ? describe : describe.skip;

const database: string = `rum_pin_test_${process.pid}_${Date.now()}`;

const CHUNKS: string = AnalyticsTableName.RumSessionChunk;
const HEADERS: string = AnalyticsTableName.RumSession;

const projectId: ObjectID = new ObjectID("6600000000000000000000c1");
const otherProjectId: ObjectID = new ObjectID("6600000000000000000000c9");
const application: ObjectID = new ObjectID("6600000000000000000000c2");
const otherApplication: ObjectID = new ObjectID("6600000000000000000000c3");

// The pinned session; a neighbour nobody pinned; one past its retention; one still recording.
const SESSION: string = "c0000000000000000000000000000001";
const NEIGHBOUR: string = "c0000000000000000000000000000002";
const EXPIRED_SESSION: string = "c0000000000000000000000000000003";
const RECORDING_SESSION: string = "c0000000000000000000000000000004";

const DAY: number = 24 * 60 * 60 * 1000;
const now: number = Date.now();
const sessionStart: Date = new Date(now - 2 * 60 * 60 * 1000);

// The date `days` from now, as ClickHouse writes a Date.
function dayFromNow(days: number): string {
  return OneUptimeDate.toClickhouseDateTime(
    new Date(now + days * DAY),
  ).substring(0, 10);
}

// The application's retention when the session began, and after it was raised during it.
const ORDINARY_RETENTION: string = dayFromNow(30);
const RAISED_RETENTION: string = dayFromNow(45);
const EXPIRED: string = dayFromNow(-2);

/*
 * The raised retention as the job reads it back and hands it to the
 * revert: retentionDate is a DateTime column, at midnight.
 */
const RAISED_RETENTION_TEXT: string = `${RAISED_RETENTION} 00:00:00`;

/*
 * What the pin asks for, and the versions the statements stamp: newer than
 * every delivery, as the job's clock is.
 */
const PIN_RETENTION: Date = new Date(now + 400 * DAY);
const PIN_RETENTION_DAY: string = dayFromNow(400);
const PIN_VERSION: number = now;
const REVERT_VERSION: number = PIN_VERSION + 100;

interface ChunkDelivery {
  session: string;
  tab: string;
  index: number;
  version: number;
  eventCount: number;
  retentionDate?: string | undefined;
  project?: ObjectID | undefined;
  application?: ObjectID | undefined;
}

// The pinned session's chunk 0, delivered twice: the retry is the newer.
const FIRST_DELIVERY: ChunkDelivery = {
  session: SESSION,
  tab: "tab-1",
  index: 0,
  version: 1000,
  eventCount: 10,
};
const RETRIED_DELIVERY: ChunkDelivery = {
  session: SESSION,
  tab: "tab-1",
  index: 0,
  version: 2000,
  eventCount: 11,
};
const SECOND_CHUNK: ChunkDelivery = {
  session: SESSION,
  tab: "tab-1",
  index: 1,
  version: 1500,
  eventCount: 20,
};
// A second tab, recorded after the application's retention was raised.
const OTHER_TAB_CHUNK: ChunkDelivery = {
  session: SESSION,
  tab: "tab-2",
  index: 0,
  version: 1600,
  eventCount: 30,
  retentionDate: RAISED_RETENTION,
};
// Already past its retention: a pin must not bring it back.
const EXPIRED_CHUNK: ChunkDelivery = {
  session: SESSION,
  tab: "tab-1",
  index: 2,
  version: 1700,
  eventCount: 40,
  retentionDate: EXPIRED,
};
// Arrives after the pin was materialized.
const LATE_CHUNK: ChunkDelivery = {
  session: SESSION,
  tab: "tab-1",
  index: 3,
  version: 4000,
  eventCount: 50,
};

const WORLD_CHUNKS: Array<ChunkDelivery> = [
  FIRST_DELIVERY,
  RETRIED_DELIVERY,
  SECOND_CHUNK,
  OTHER_TAB_CHUNK,
  EXPIRED_CHUNK,
  // The same session id in another application and another project, and the neighbours.
  {
    session: SESSION,
    tab: "tab-1",
    index: 0,
    version: 2500,
    eventCount: 60,
    application: otherApplication,
  },
  {
    session: SESSION,
    tab: "tab-1",
    index: 0,
    version: 2500,
    eventCount: 70,
    project: otherProjectId,
  },
  { session: NEIGHBOUR, tab: "tab-1", index: 0, version: 2500, eventCount: 80 },
  {
    session: EXPIRED_SESSION,
    tab: "tab-1",
    index: 0,
    version: 2500,
    eventCount: 90,
    retentionDate: EXPIRED,
  },
  {
    session: RECORDING_SESSION,
    tab: "tab-1",
    index: 0,
    version: 2500,
    eventCount: 100,
  },
];

// What the copy of the pinned session takes: each live chunk's newest delivery.
const PINNED_DELIVERIES: Array<ChunkDelivery> = [
  RETRIED_DELIVERY,
  SECOND_CHUNK,
  OTHER_TAB_CHUNK,
];

interface HeaderVersion {
  session: string;
  version: number;
  isFinalized: boolean;
  errorCount: number;
  chunkCount: number;
  retentionDate?: string | undefined;
  project?: ObjectID | undefined;
  application?: ObjectID | undefined;
}

// The header each session's ingest writes first.
const PROVISIONAL_HEADERS: Array<HeaderVersion> = [
  SESSION,
  NEIGHBOUR,
  RECORDING_SESSION,
].map((session: string): HeaderVersion => {
  return {
    session: session,
    version: 1000,
    isFinalized: false,
    errorCount: 0,
    chunkCount: 0,
  };
});

// The finalizer's, written later: the newest version of each.
const FINALIZED_HEADERS: Array<HeaderVersion> = [
  {
    session: SESSION,
    version: 3000,
    isFinalized: true,
    errorCount: 3,
    chunkCount: 4,
  },
  {
    session: NEIGHBOUR,
    version: 3000,
    isFinalized: true,
    errorCount: 1,
    chunkCount: 1,
  },
  {
    session: SESSION,
    version: 3000,
    isFinalized: true,
    errorCount: 7,
    chunkCount: 1,
    application: otherApplication,
  },
  {
    session: SESSION,
    version: 3000,
    isFinalized: true,
    errorCount: 8,
    chunkCount: 1,
    project: otherProjectId,
  },
  {
    session: EXPIRED_SESSION,
    version: 3000,
    isFinalized: true,
    errorCount: 0,
    chunkCount: 1,
    retentionDate: EXPIRED,
  },
];

// What a delivery carries, so a copy shows which delivery it was taken from.
function payloadOf(delivery: ChunkDelivery): string {
  return JSON.stringify([
    {
      type: 2,
      data: {
        delivery: `${delivery.tab}/${delivery.index}@${delivery.version}`,
      },
    },
  ]);
}

function chunkRow(delivery: ChunkDelivery): JSONObject {
  const applicationId: string = (
    delivery.application || application
  ).toString();
  const start: Date = new Date(sessionStart.getTime() + delivery.index * 15000);
  const payload: string = payloadOf(delivery);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (delivery.project || projectId).toString(),
    sessionId: delivery.session,
    tabId: delivery.tab,
    chunkIndex: delivery.index,
    version: String(delivery.version),
    rumApplicationId: applicationId,
    primaryEntityId: applicationId,
    primaryEntityType: "RealUserMonitor",
    sessionStartTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    chunkStartOffsetMs: delivery.index * 15000,
    chunkEndOffsetMs: (delivery.index + 1) * 15000,
    chunkStartTime: OneUptimeDate.toClickhouseDateTime64(start),
    chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(start.getTime() + 15000),
    ),
    eventCount: delivery.eventCount,
    hasFullSnapshot: delivery.index === 0,
    isFinal: false,
    isPinnedCopy: false,
    recorderKind: "dom",
    payloadEncoding: "identity",
    schemaVersion: 1,
    payload: payload,
    payloadBytes: String(payload.length),
    url: "https://shop.example.com/checkout",
    routes: ["https://shop.example.com/", "https://shop.example.com/checkout"],
    retentionDate: delivery.retentionDate ?? ORDINARY_RETENTION,
  };
}

function headerRow(header: HeaderVersion): JSONObject {
  const applicationId: string = (header.application || application).toString();

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (header.project || projectId).toString(),
    rumApplicationId: applicationId,
    primaryEntityId: applicationId,
    primaryEntityType: "RealUserMonitor",
    startTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    endTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + 60000),
    ),
    sessionId: header.session,
    version: String(header.version),
    isFinalized: header.isFinalized,
    sealedReason: header.isFinalized ? "idle" : "",
    durationMs: header.isFinalized ? "60000" : "0",
    chunkCount: header.chunkCount,
    errorCount: header.errorCount,
    hasError: header.errorCount > 0,
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    deviceType: "desktop",
    browserName: "Chrome",
    osName: "macOS",
    countryCode: "DK",
    isPinnedCopy: false,
    retentionDate: header.retentionDate ?? ORDINARY_RETENTION,
  };
}

// A copied chunk, as pinnedChunks reads it back.
function copyOf(
  delivery: ChunkDelivery,
  version: number,
  keptUntil: string,
): JSONObject {
  return {
    project: projectId.toString(),
    app: application.toString(),
    session: SESSION,
    tabId: delivery.tab,
    chunkIndex: delivery.index,
    eventCount: delivery.eventCount,
    payload: payloadOf(delivery),
    copiedVersion: String(version),
    keptUntil: keptUntil,
  };
}

function copiesOf(
  deliveries: Array<ChunkDelivery>,
  version: number,
  keptUntil: string,
): Array<JSONObject> {
  return deliveries.map((delivery: ChunkDelivery): JSONObject => {
    return copyOf(delivery, version, keptUntil);
  });
}

function makePin(sessionId: string, idSuffix: string): RumSessionPin {
  const pin: RumSessionPin = new RumSessionPin();

  pin.id = new ObjectID(`66000000000000000000c0${idSuffix}`);
  pin.projectId = projectId;
  pin.rumApplicationId = application;
  pin.sessionId = sessionId;
  pin.expiresAt = PIN_RETENTION;

  return pin;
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

  /*
   * The model's columns, partitions and replace key under the engine it
   * declares. Production's Replicated* storage needs a Keeper a disposable
   * server does not have, and does not change how a statement reads.
   */
  await client.command({
    query: `CREATE TABLE ${table} (${columns.query}) ENGINE = ReplacingMergeTree(version) PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });

  // Every version stays a row of its own, as it does until a merge.
  await client.command({ query: `SYSTEM STOP MERGES ${table}` });
}

async function insertRows(
  client: ClickhouseClient,
  table: string,
  rows: Array<JSONObject>,
): Promise<void> {
  await client.insert({
    table: table,
    values: rows,
    format: "JSONEachRow",
    // Kept as written: a ReplacingMergeTree folds one insert's versions of a key.
    clickhouse_settings: { optimize_on_insert: 0 },
  });
}

async function rowsOf(
  client: ClickhouseClient,
  query: Statement | string,
  settings?: ClickHouseSettings,
): Promise<Array<JSONObject>> {
  const resultSet: { json: () => Promise<unknown> } = await client.query({
    query: typeof query === "string" ? query : query.query,
    query_params: typeof query === "string" ? {} : query.query_params,
    format: "JSONEachRow",
    clickhouse_settings: settings || {},
  });

  return (await resultSet.json()) as Array<JSONObject>;
}

async function run(
  client: ClickhouseClient,
  statement: Statement,
  settings?: ClickHouseSettings,
): Promise<void> {
  await client.command({
    query: statement.query,
    query_params: statement.query_params,
    clickhouse_settings: settings || {},
  });
}

// The pinned chunks a table holds, by what tells one copy from another.
async function pinnedChunks(
  client: ClickhouseClient,
  databaseName: string,
  settings?: ClickHouseSettings,
): Promise<Array<JSONObject>> {
  return rowsOf(
    client,
    `SELECT toString(projectId) AS project, toString(rumApplicationId) AS app, sessionId AS session, tabId, chunkIndex, eventCount, payload, toString(version) AS copiedVersion, toString(toDate(retentionDate)) AS keptUntil
    FROM ${databaseName}.${CHUNKS}
    WHERE isPinnedCopy
    ORDER BY project, app, session, tabId, chunkIndex, version`,
    settings,
  );
}

// Every header version of one of the application's sessions, the newest first.
async function headersOf(
  client: ClickhouseClient,
  databaseName: string,
  sessionId: string,
  settings?: ClickHouseSettings,
): Promise<Array<JSONObject>> {
  const rows: Array<JSONObject> = await rowsOf(
    client,
    `SELECT toString(version) AS headerVersion, isFinalized, errorCount, chunkCount, isPinnedCopy, toString(toDate(retentionDate)) AS keptUntil
    FROM ${databaseName}.${HEADERS}
    WHERE projectId = '${projectId.toString()}' AND rumApplicationId = '${application.toString()}' AND sessionId = '${sessionId}'
    ORDER BY version DESC`,
    settings,
  );

  return rows.map((row: JSONObject): JSONObject => {
    return {
      ...row,
      errorCount: Number(row["errorCount"]),
      chunkCount: Number(row["chunkCount"]),
    };
  });
}

// Pinned headers of anything but the pinned session: there must be none.
async function pinnedHeadersElsewhere(
  client: ClickhouseClient,
  databaseName: string,
): Promise<number> {
  const [row] = await rowsOf(
    client,
    `SELECT count() AS pinned FROM ${databaseName}.${HEADERS}
    WHERE isPinnedCopy AND NOT (projectId = '${projectId.toString()}' AND rumApplicationId = '${application.toString()}' AND sessionId = '${SESSION}')`,
  );

  return Number(row!["pinned"]);
}

/*
 * The settings that make a statement read with ClickHouse's older
 * analyzer, under whichever of its names the server knows; none on a
 * server that has only that analyzer.
 */
async function olderAnalyzer(
  client: ClickhouseClient,
): Promise<ClickHouseSettings> {
  const [setting] = (await rowsOf(
    client,
    "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
  )) as unknown as Array<{ name: string }>;

  return setting ? ({ [setting.name]: 0 } as ClickHouseSettings) : {};
}

type AnyAnalyticsService = AnalyticsDatabaseService<AnalyticsBaseModel>;

type SpiedFn = ReturnType<typeof jest.fn>;

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
  migrationDatabase: ClickhouseDatabase;
  migrationDatabaseClient: ClickhouseClient | null;
}

const services: Array<AnyAnalyticsService> = [
  RumSessionChunkService as unknown as AnyAnalyticsService,
  RumSessionService as unknown as AnyAnalyticsService,
];

const ON_CLUSTER: RegExp = / ON CLUSTER '[^']*'/;

integration("Rum:MaterializePinnedSessions against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let options: ClickHouseClientConfigOptions;
  const originals: Array<ServiceConnection> = [];

  const scope: {
    databaseName: string;
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    sessionId: string;
  } = {
    databaseName: database,
    projectId: projectId,
    rumApplicationId: application,
    sessionId: SESSION,
  };

  // The copies, sent as the job sends them.
  async function copyChunks(versionUnixMs: number): Promise<void> {
    await RumSessionChunkService.execute(
      buildChunkCopyStatement({
        ...scope,
        versionUnixMs: versionUnixMs,
        retentionDate: PIN_RETENTION,
      }),
      MigrationExecuteOptions,
    );
  }

  async function copyHeader(versionUnixMs: number): Promise<void> {
    await RumSessionService.execute(
      buildHeaderCopyStatement({
        ...scope,
        versionUnixMs: versionUnixMs,
        retentionDate: PIN_RETENTION,
      }),
      MigrationExecuteOptions,
    );
  }

  // A read, through the service the job reads with.
  async function read(
    service: AnyAnalyticsService,
    statement: Statement,
  ): Promise<Array<JSONObject>> {
    const resultSet: { json: () => Promise<{ data: Array<JSONObject> }> } =
      (await service.executeQuery(statement)) as unknown as {
        json: () => Promise<{ data: Array<JSONObject> }>;
      };

    return (await resultSet.json()).data;
  }

  async function retainedChunkCount(sessionId: string): Promise<number> {
    const [row] = await read(
      RumSessionChunkService as unknown as AnyAnalyticsService,
      buildRetainedChunkCountStatement({ ...scope, sessionId: sessionId }),
    );

    return Number(row!["chunkCount"]);
  }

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
      request_timeout: 60000,
    };

    clickhouse = new ClickhouseDatabase(options);
    // connect() creates the database before opening the pool on it.
    client = await clickhouse.connect(options);

    await createTable(
      client,
      clickhouse,
      RumSessionChunk,
      `${database}.${CHUNKS}`,
    );
    await createTable(client, clickhouse, RumSession, `${database}.${HEADERS}`);

    // The job reads through the App pool and copies through the migration pool.
    for (const service of services) {
      originals.push({
        database: service.database,
        databaseClient: service.databaseClient,
        ingestDatabase: service.ingestDatabase,
        ingestDatabaseClient: service.ingestDatabaseClient,
        migrationDatabase: service.migrationDatabase,
        migrationDatabaseClient: service.migrationDatabaseClient,
      });

      service.database = clickhouse;
      service.databaseClient = client;
      service.ingestDatabase = clickhouse;
      service.ingestDatabaseClient = client;
      service.migrationDatabase = clickhouse;
      service.migrationDatabaseClient = client;
    }
  });

  beforeEach(async (): Promise<void> => {
    mockRedisStrings.clear();

    for (const table of [CHUNKS, HEADERS]) {
      await client.command({ query: `TRUNCATE TABLE ${database}.${table}` });
    }

    await insertRows(
      client,
      `${database}.${CHUNKS}`,
      WORLD_CHUNKS.map(chunkRow),
    );
    // Two inserts, so the provisional and the finalized headers are parts of their own.
    await insertRows(
      client,
      `${database}.${HEADERS}`,
      PROVISIONAL_HEADERS.map(headerRow),
    );
    await insertRows(
      client,
      `${database}.${HEADERS}`,
      FINALIZED_HEADERS.map(headerRow),
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async (): Promise<void> => {
    originals.forEach((original: ServiceConnection, index: number): void => {
      Object.assign(services[index]!, original);
    });

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("the chunk copy pins each chunk's newest delivery that has not expired, of this session alone", async () => {
    await copyChunks(PIN_VERSION);

    expect(await pinnedChunks(client, database)).toEqual(
      copiesOf(PINNED_DELIVERIES, PIN_VERSION, PIN_RETENTION_DAY),
    );

    // The originals are as they were.
    const [originalRows] = await rowsOf(
      client,
      `SELECT count() AS chunks FROM ${database}.${CHUNKS} WHERE NOT isPinnedCopy`,
    );

    expect(Number(originalRows!["chunks"])).toBe(WORLD_CHUNKS.length);
  });

  test("a re-run copies nothing more, and a chunk that arrives after the pin is topped up alone", async () => {
    await copyChunks(PIN_VERSION);
    await copyChunks(PIN_VERSION + 1);

    expect(await pinnedChunks(client, database)).toEqual(
      copiesOf(PINNED_DELIVERIES, PIN_VERSION, PIN_RETENTION_DAY),
    );

    await insertRows(client, `${database}.${CHUNKS}`, [chunkRow(LATE_CHUNK)]);
    await copyChunks(PIN_VERSION + 2);

    expect(await pinnedChunks(client, database)).toEqual([
      ...copiesOf(
        [RETRIED_DELIVERY, SECOND_CHUNK],
        PIN_VERSION,
        PIN_RETENTION_DAY,
      ),
      copyOf(LATE_CHUNK, PIN_VERSION + 2, PIN_RETENTION_DAY),
      copyOf(OTHER_TAB_CHUNK, PIN_VERSION, PIN_RETENTION_DAY),
    ]);
  });

  test("the header copy pins the newest header, the finalized one, of this session alone", async () => {
    /*
     * The provisional write, retried after the session was finalized: an
     * older version in the newest part. An order by a constant takes
     * whichever row ClickHouse reads first, and 26.7 reads this part
     * first. The copy must take the newest by version.
     */
    const provisional: HeaderVersion = PROVISIONAL_HEADERS[0]!;

    expect(provisional.session).toBe(SESSION);

    await insertRows(client, `${database}.${HEADERS}`, [
      headerRow(provisional),
    ]);
    await copyHeader(PIN_VERSION);

    const provisionalRow: JSONObject = {
      headerVersion: "1000",
      isFinalized: false,
      errorCount: 0,
      chunkCount: 0,
      isPinnedCopy: false,
      keptUntil: ORDINARY_RETENTION,
    };

    expect(await headersOf(client, database, SESSION)).toEqual([
      {
        headerVersion: String(PIN_VERSION),
        isFinalized: true,
        errorCount: 3,
        chunkCount: 4,
        isPinnedCopy: true,
        keptUntil: PIN_RETENTION_DAY,
      },
      {
        headerVersion: "3000",
        isFinalized: true,
        errorCount: 3,
        chunkCount: 4,
        isPinnedCopy: false,
        keptUntil: ORDINARY_RETENTION,
      },
      provisionalRow,
      provisionalRow,
    ]);
    expect(await pinnedHeadersElsewhere(client, database)).toBe(0);
  });

  test("the reads the job decides on see the session's header and the chunks it can copy", async () => {
    expect(await readHeaderState(scope)).toBe("finalized");
    expect(
      await readHeaderState({ ...scope, sessionId: RECORDING_SESSION }),
    ).toBe("provisional");
    expect(
      await readHeaderState({ ...scope, sessionId: EXPIRED_SESSION }),
    ).toBe("missing");

    // Each live delivery of the session's chunks; the expired one is not among them.
    expect(await retainedChunkCount(SESSION)).toBe(4);
    expect(await retainedChunkCount(EXPIRED_SESSION)).toBe(0);
  });

  test("a session past its retention has nothing a copy can take", async () => {
    const expiredScope: typeof scope = { ...scope, sessionId: EXPIRED_SESSION };

    await RumSessionChunkService.execute(
      buildChunkCopyStatement({
        ...expiredScope,
        versionUnixMs: PIN_VERSION,
        retentionDate: PIN_RETENTION,
      }),
      MigrationExecuteOptions,
    );
    await RumSessionService.execute(
      buildHeaderCopyStatement({
        ...expiredScope,
        versionUnixMs: PIN_VERSION,
        retentionDate: PIN_RETENTION,
      }),
      MigrationExecuteOptions,
    );

    expect(await pinnedChunks(client, database)).toEqual([]);
    expect(await pinnedHeadersElsewhere(client, database)).toBe(0);
  });

  test("the retention without the pin is the original chunks' latest, whatever the copies carry", async () => {
    await copyChunks(PIN_VERSION);

    const rows: Array<JSONObject> = await read(
      RumSessionChunkService as unknown as AnyAnalyticsService,
      buildOrdinaryRetentionStatement(scope),
    );

    expect(
      rows.map((row: JSONObject): JSONObject => {
        return {
          chunkCount: Number(row["chunkCount"]),
          ordinaryRetentionDate: row["ordinaryRetentionDate"],
        };
      }),
    ).toEqual([
      { chunkCount: 4, ordinaryRetentionDate: RAISED_RETENTION_TEXT },
    ]);
  });

  test("the revert writes the winning header back with that retention, as an ordinary row", async () => {
    await copyChunks(PIN_VERSION);
    await copyHeader(PIN_VERSION);

    /*
     * A re-finalization after the pin: it reads the pinned retention off
     * the copy and carries it forward on an ordinary row, which only a
     * newer version can lower again.
     */
    await insertRows(client, `${database}.${HEADERS}`, [
      headerRow({
        session: SESSION,
        version: PIN_VERSION + 10,
        isFinalized: true,
        errorCount: 5,
        chunkCount: 4,
        retentionDate: PIN_RETENTION_DAY,
      }),
    ]);

    // The first finalization, retried and landing last: older, in the newest part.
    const finalized: HeaderVersion = FINALIZED_HEADERS[0]!;

    expect(finalized.session).toBe(SESSION);

    await insertRows(client, `${database}.${HEADERS}`, [headerRow(finalized)]);

    await RumSessionService.execute(
      buildHeaderRetentionRevertStatement({
        ...scope,
        versionUnixMs: REVERT_VERSION,
        retentionDateText: RAISED_RETENTION_TEXT,
      }),
      MigrationExecuteOptions,
    );

    const [newest] = await headersOf(client, database, SESSION);

    expect(newest).toEqual({
      headerVersion: String(REVERT_VERSION),
      isFinalized: true,
      errorCount: 5,
      chunkCount: 4,
      isPinnedCopy: false,
      keptUntil: RAISED_RETENTION,
    });
  });

  test("the job materializes a finalized session's pin, defers one still recording, and removes one with nothing left", async () => {
    const pinned: RumSessionPin = makePin(SESSION, "a1");
    const recording: RumSessionPin = makePin(RECORDING_SESSION, "a2");
    const expired: RumSessionPin = makePin(EXPIRED_SESSION, "a3");

    jest
      .spyOn(RumSessionPinService, "getUnmaterializedPins")
      .mockResolvedValue([pinned, recording, expired] as never);
    const marked: SpiedFn = jest
      .spyOn(RumSessionPinService, "markMaterialized")
      .mockResolvedValue(undefined as never) as unknown as SpiedFn;
    const removed: SpiedFn = jest
      .spyOn(RumSessionPinService, "deleteOneById")
      .mockResolvedValue(1 as never) as unknown as SpiedFn;

    const summary: MaterializeRunSummary = await materializePinnedSessions();

    expect(summary).toEqual({
      materialized: 1,
      deferred: 1,
      erasedPinsRemoved: 0,
      lapsedPinsRemoved: 0,
      emptyPinsRemoved: 1,
      failed: 0,
    });
    expect(marked.mock.calls).toEqual([[{ pinId: pinned.id }]]);
    expect(removed).toHaveBeenCalledTimes(1);
    expect(removed.mock.calls[0]![0]).toMatchObject({ id: expired.id });

    // The copies carry the job's clock as their version; the rest is the copy.
    const copies: Array<JSONObject> = await pinnedChunks(client, database);
    const versions: Set<unknown> = new Set(
      copies.map((copy: JSONObject): unknown => {
        return copy["copiedVersion"];
      }),
    );

    expect(versions.size).toBe(1);

    const jobVersion: number = Number([...versions][0]);

    expect(jobVersion).toBeGreaterThanOrEqual(now);
    expect(copies).toEqual(
      copiesOf(PINNED_DELIVERIES, jobVersion, PIN_RETENTION_DAY),
    );

    const [newest] = await headersOf(client, database, SESSION);

    expect(newest).toEqual({
      headerVersion: String(jobVersion),
      isFinalized: true,
      errorCount: 3,
      chunkCount: 4,
      isPinnedCopy: true,
      keptUntil: PIN_RETENTION_DAY,
    });
    expect(await pinnedHeadersElsewhere(client, database)).toBe(0);
  });

  test("the reconcile tops up a live pin, then puts the session back on ordinary retention once it is unpinned", async () => {
    const pin: RumSessionPin = makePin(SESSION, "b1");

    jest
      .spyOn(RumSessionPinService, "getUnmaterializedPins")
      .mockResolvedValue([pin] as never);
    jest
      .spyOn(RumSessionPinService, "markMaterialized")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(RumSessionPinService, "deleteOneById")
      .mockResolvedValue(1 as never);

    expect((await materializePinnedSessions()).materialized).toBe(1);

    pin.materializedAt = new Date();

    // A chunk that arrives after the copy was taken.
    await insertRows(client, `${database}.${CHUNKS}`, [chunkRow(LATE_CHUNK)]);

    let livePins: Array<RumSessionPin> = [pin];

    jest.spyOn(RumSessionPinService, "findBy").mockImplementation(((findBy: {
      query: Record<string, unknown>;
    }): Promise<Array<RumSessionPin>> => {
      // The lapsed sweep asks by expiresAt; the membership check, by session.
      return Promise.resolve(findBy.query["expiresAt"] ? [] : livePins);
    }) as never);

    expect(await reconcilePinnedCopies()).toEqual({
      unpinned: 0,
      lapsed: 0,
      toppedUp: 1,
      skippedErased: 0,
      failed: 0,
    });
    expect(
      (await pinnedChunks(client, database)).map((copy: JSONObject): string => {
        return `${copy["tabId"]}/${copy["chunkIndex"]}:${copy["eventCount"]}`;
      }),
    ).toEqual(["tab-1/0:11", "tab-1/1:20", "tab-1/3:50", "tab-2/0:30"]);

    // The Dashboard deleted the pin.
    livePins = [];

    /*
     * The job's own deletes of the copies: ALTER ... DELETE on the storage
     * tables, ON CLUSTER. Run here without the clause, which needs a
     * Keeper, on the tables this server has, and waited for. A mutation
     * waits for merges, so they run while it does.
     */
    const altered: Array<string> = [];
    const realExecute: (
      statement: Statement | string,
      executeOptions?: ClickhouseExecuteOptions,
    ) => Promise<unknown> = RumSessionChunkService.execute.bind(
      RumSessionChunkService,
    );

    jest.spyOn(RumSessionChunkService, "execute").mockImplementation((async (
      statement: Statement | string,
      executeOptions?: ClickhouseExecuteOptions,
    ): Promise<unknown> => {
      if (
        typeof statement === "string" ||
        !statement.query.trimStart().startsWith("ALTER TABLE")
      ) {
        return realExecute(statement, executeOptions);
      }

      expect(statement.query).toMatch(ON_CLUSTER);

      const params: Record<string, unknown> = { ...statement.query_params };
      let table: string | undefined = undefined;

      for (const [key, value] of Object.entries(params)) {
        if (value === `${CHUNKS}Local` || value === `${HEADERS}Local`) {
          const storageTable: string = value as string;

          altered.push(storageTable);
          table = storageTable.slice(0, -"Local".length);
          params[key] = table;
        }
      }

      expect(table).toBeDefined();

      await client.command({
        query: `SYSTEM START MERGES ${database}.${table}`,
      });

      try {
        await client.command({
          query: statement.query.replace(ON_CLUSTER, ""),
          query_params: params,
          clickhouse_settings: { mutations_sync: "2" },
        });
      } finally {
        await client.command({
          query: `SYSTEM STOP MERGES ${database}.${table}`,
        });
      }

      return {};
    }) as never);

    expect(await reconcilePinnedCopies()).toEqual({
      unpinned: 1,
      lapsed: 0,
      toppedUp: 0,
      skippedErased: 0,
      failed: 0,
    });
    expect(altered.sort()).toEqual(
      [`${CHUNKS}Local`, `${HEADERS}Local`].sort(),
    );

    expect(await pinnedChunks(client, database)).toEqual([]);

    const headers: Array<JSONObject> = await headersOf(
      client,
      database,
      SESSION,
    );

    expect(
      headers.filter((header: JSONObject): boolean => {
        return header["isPinnedCopy"] === true;
      }),
    ).toEqual([]);
    // The finalized header, kept as long as the latest of its original chunks.
    expect(headers[0]).toMatchObject({
      isFinalized: true,
      errorCount: 3,
      chunkCount: 4,
      isPinnedCopy: false,
      keptUntil: RAISED_RETENTION,
    });

    // The session's own chunks are all still there.
    const [originals] = await rowsOf(
      client,
      `SELECT uniqExact(tabId, chunkIndex) AS chunks FROM ${database}.${CHUNKS} WHERE sessionId = '${SESSION}' AND projectId = '${projectId.toString()}' AND rumApplicationId = '${application.toString()}'`,
    );

    expect(Number(originals!["chunks"])).toBe(5);

    // Nothing is left to reconcile.
    expect(await reconcilePinnedCopies()).toEqual({
      unpinned: 0,
      lapsed: 0,
      toppedUp: 0,
      skippedErased: 0,
      failed: 0,
    });
  });

  test("ClickHouse's older analyzer copies, reads and reverts the same", async () => {
    const older: ClickHouseSettings = await olderAnalyzer(client);
    const [name] = Object.keys(older);

    if (name) {
      const [setting] = await rowsOf(
        client,
        `SELECT toUInt8(getSetting('${name}')) AS analyzer`,
        older,
      );

      expect(Number(setting!["analyzer"])).toBe(0);
    }

    const chunkCopy: (versionUnixMs: number) => Statement = (
      versionUnixMs: number,
    ): Statement => {
      return buildChunkCopyStatement({
        ...scope,
        versionUnixMs: versionUnixMs,
        retentionDate: PIN_RETENTION,
      });
    };

    await run(client, chunkCopy(PIN_VERSION), older);
    await run(client, chunkCopy(PIN_VERSION + 1), older);

    expect(await pinnedChunks(client, database, older)).toEqual(
      copiesOf(PINNED_DELIVERIES, PIN_VERSION, PIN_RETENTION_DAY),
    );

    await run(
      client,
      buildHeaderCopyStatement({
        ...scope,
        versionUnixMs: PIN_VERSION,
        retentionDate: PIN_RETENTION,
      }),
      older,
    );

    expect((await headersOf(client, database, SESSION, older))[0]).toEqual({
      headerVersion: String(PIN_VERSION),
      isFinalized: true,
      errorCount: 3,
      chunkCount: 4,
      isPinnedCopy: true,
      keptUntil: PIN_RETENTION_DAY,
    });

    const [ordinary] = await rowsOf(
      client,
      buildOrdinaryRetentionStatement(scope),
      older,
    );

    expect(Number(ordinary!["chunkCount"])).toBe(4);
    expect(ordinary!["ordinaryRetentionDate"]).toBe(RAISED_RETENTION_TEXT);

    await run(
      client,
      buildHeaderRetentionRevertStatement({
        ...scope,
        versionUnixMs: REVERT_VERSION,
        retentionDateText: RAISED_RETENTION_TEXT,
      }),
      older,
    );

    expect((await headersOf(client, database, SESSION, older))[0]).toEqual({
      headerVersion: String(REVERT_VERSION),
      isFinalized: true,
      errorCount: 3,
      chunkCount: 4,
      isPinnedCopy: false,
      keptUntil: RAISED_RETENTION,
    });
  });

  /*
   * A sharded install: the same rows through Distributed tables over two
   * shards, each session's rows on the shard its sharding key names. The
   * copies read and write the Distributed tables, as the job's do.
   */
  shardedIntegration("through two shards", () => {
    let shardDatabases: Array<string> = [];

    // The Distributed tables live in the first shard's database, as on the node that runs the job.
    function shardedScope(): typeof scope {
      return { ...scope, databaseName: shardDatabases[0]! };
    }

    // The world, from this suite's own tables, written to the shards the sharding key names.
    async function writeShards(): Promise<void> {
      for (const [shard, shardDatabase] of shardDatabases.entries()) {
        for (const table of [CHUNKS, HEADERS]) {
          await client.command({
            query: `TRUNCATE TABLE ${shardDatabase}.${table}Local`,
          });
          await client.command({
            query: `INSERT INTO ${shardDatabase}.${table}Local SELECT * FROM ${database}.${table} WHERE cityHash64(projectId, sessionId) % 2 = ${shard} SETTINGS optimize_on_insert = 0`,
          });
        }
      }
    }

    async function pinnedChunksPerShard(): Promise<Array<number>> {
      const counts: Array<number> = [];

      for (const shardDatabase of shardDatabases) {
        const [row] = await rowsOf(
          client,
          `SELECT count() AS pinned FROM ${shardDatabase}.${CHUNKS}Local WHERE isPinnedCopy`,
        );

        counts.push(Number(row!["pinned"]));
      }

      return counts;
    }

    // Which shard holds a session's rows.
    async function shardOf(sessionId: string): Promise<number> {
      const holding: Array<number> = [];

      for (const [shard, shardDatabase] of shardDatabases.entries()) {
        const [row] = await rowsOf(
          client,
          `SELECT count() AS chunks FROM ${shardDatabase}.${CHUNKS}Local WHERE projectId = '${projectId.toString()}' AND sessionId = '${sessionId}'`,
        );

        if (Number(row!["chunks"]) > 0) {
          holding.push(shard);
        }
      }

      expect(holding).toHaveLength(1);

      return holding[0]!;
    }

    beforeAll(async (): Promise<void> => {
      // The cluster comes from a config file the server reads a moment after it lands.
      for (let attempt: number = 0; attempt < 120; attempt++) {
        const shards: Array<JSONObject> = await rowsOf(
          client,
          `SELECT default_database AS name FROM system.clusters WHERE cluster = '${TWO_SHARD_CLUSTER}' ORDER BY shard_num`,
        );

        shardDatabases = shards.map((shard: JSONObject): string => {
          return shard["name"] as string;
        });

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

      for (const shardDatabase of shardDatabases) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
        });
        await client.command({ query: `CREATE DATABASE ${shardDatabase}` });

        await createTable(
          client,
          clickhouse,
          RumSessionChunk,
          `${shardDatabase}.${CHUNKS}Local`,
        );
        await createTable(
          client,
          clickhouse,
          RumSession,
          `${shardDatabase}.${HEADERS}Local`,
        );
      }

      for (const table of [CHUNKS, HEADERS]) {
        await client.command({
          query: `CREATE TABLE ${shardDatabases[0]!}.${table} AS ${shardDatabases[0]!}.${table}Local ENGINE = Distributed('${TWO_SHARD_CLUSTER}', '', '${table}Local', cityHash64(projectId, sessionId))`,
        });
      }
    });

    beforeEach(async (): Promise<void> => {
      await writeShards();
    });

    afterAll(async (): Promise<void> => {
      for (const shardDatabase of shardDatabases) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${shardDatabase}`,
        });
      }
    });

    test("each session's rows are on one shard, and each shard holds some", async () => {
      const holders: Set<number> = new Set<number>();

      for (const sessionId of [
        SESSION,
        NEIGHBOUR,
        EXPIRED_SESSION,
        RECORDING_SESSION,
      ]) {
        holders.add(await shardOf(sessionId));
      }

      expect(holders.size).toBe(2);
    });

    test("the chunk copy pins the same wherever it runs, under either analyzer", async () => {
      const analyzers: Array<[string, ClickHouseSettings]> = [
        ["current analyzer", {}],
        ["older analyzer", await olderAnalyzer(client)],
      ];

      for (const [analyzerName, analyzer] of analyzers) {
        for (const parallel of [0, 1, 2]) {
          await writeShards();

          const label: string = `${analyzerName}, parallel_distributed_insert_select = ${parallel}`;
          const settings: ClickHouseSettings = {
            ...analyzer,
            parallel_distributed_insert_select: String(parallel),
            /*
             * The copies land before they are counted; the job's own
             * inserts land a moment later. Newer servers call it
             * distributed_foreground_insert and still take this name.
             */
            insert_distributed_sync: 1,
          };

          for (const versionUnixMs of [PIN_VERSION, PIN_VERSION + 1]) {
            await run(
              client,
              buildChunkCopyStatement({
                ...shardedScope(),
                versionUnixMs: versionUnixMs,
                retentionDate: PIN_RETENTION,
              }),
              settings,
            );
          }

          expect([
            label,
            await pinnedChunks(client, shardDatabases[0]!),
          ]).toEqual([
            label,
            copiesOf(PINNED_DELIVERIES, PIN_VERSION, PIN_RETENTION_DAY),
          ]);

          // On the pinned session's own shard.
          const expectedPerShard: Array<number> = [0, 0];

          expectedPerShard[await shardOf(SESSION)] = PINNED_DELIVERIES.length;

          expect([label, await pinnedChunksPerShard()]).toEqual([
            label,
            expectedPerShard,
          ]);
        }
      }
    });

    test("the header copy, the retention without the pin and the revert read the same", async () => {
      for (const parallel of [0, 2]) {
        await writeShards();

        const label: string = `parallel_distributed_insert_select = ${parallel}`;
        const settings: ClickHouseSettings = {
          parallel_distributed_insert_select: String(parallel),
          insert_distributed_sync: 1,
        };

        await run(
          client,
          buildChunkCopyStatement({
            ...shardedScope(),
            versionUnixMs: PIN_VERSION,
            retentionDate: PIN_RETENTION,
          }),
          settings,
        );
        await run(
          client,
          buildHeaderCopyStatement({
            ...shardedScope(),
            versionUnixMs: PIN_VERSION,
            retentionDate: PIN_RETENTION,
          }),
          settings,
        );

        expect([
          label,
          (await headersOf(client, shardDatabases[0]!, SESSION))[0],
        ]).toEqual([
          label,
          {
            headerVersion: String(PIN_VERSION),
            isFinalized: true,
            errorCount: 3,
            chunkCount: 4,
            isPinnedCopy: true,
            keptUntil: PIN_RETENTION_DAY,
          },
        ]);
        expect([
          label,
          await pinnedHeadersElsewhere(client, shardDatabases[0]!),
        ]).toEqual([label, 0]);

        const [ordinary] = await rowsOf(
          client,
          buildOrdinaryRetentionStatement(shardedScope()),
        );

        expect([
          label,
          Number(ordinary!["chunkCount"]),
          ordinary!["ordinaryRetentionDate"],
        ]).toEqual([label, 4, RAISED_RETENTION_TEXT]);

        await run(
          client,
          buildHeaderRetentionRevertStatement({
            ...shardedScope(),
            versionUnixMs: REVERT_VERSION,
            retentionDateText: RAISED_RETENTION_TEXT,
          }),
          settings,
        );

        expect([
          label,
          (await headersOf(client, shardDatabases[0]!, SESSION))[0],
        ]).toEqual([
          label,
          {
            headerVersion: String(REVERT_VERSION),
            isFinalized: true,
            errorCount: 3,
            chunkCount: 4,
            isPinnedCopy: false,
            keptUntil: RAISED_RETENTION,
          },
        ]);
      }
    });
  });
});

/*
 * The suite above is opt-in, and an opt-in regression guard that silently
 * stops opting in guards nothing. The App Test workflow starts a ClickHouse
 * service with the cluster of two for it, so a missing variable there is a
 * broken pipeline, not a skip.
 */
describe("Rum:MaterializePinnedSessions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardFixture).toBeTruthy();
    }
  });
});
