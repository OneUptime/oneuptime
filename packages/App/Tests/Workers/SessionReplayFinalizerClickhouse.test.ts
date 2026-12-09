import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import Span from "Common/Models/AnalyticsModels/Span";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  SQL,
  Statement,
} from "Common/Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { SESSION_REPLAY_ACTIVE_CHUNK_MIN_EVENTS } from "Common/Types/Rum/SessionReplay";
import {
  hasSessionRecordingEnded,
  hasTabRecordingEnded,
} from "Common/Utils/Rum/SessionReplayRecordingEnded";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * Rum:FinalizeSessions against a real ClickHouse server.
 *
 * SessionReplayFinalizer.test.ts pins the generated SQL as a string and
 * models the GROUP BY in TypeScript, so it cannot tell whether ClickHouse
 * accepts the query at all. It could not catch
 * `sum(errorCount) AS errorCount` next to `countIf(errorCount > 0)`: the
 * server resolves the inner identifier to the alias, rejects the whole
 * statement with ILLEGAL_AGGREGATION, and the job's catch turns that into
 * a log line - so no session ever finalized and nothing went red.
 *
 * This suite runs the finalizer's reads and its header write through the
 * production executeQuery / insertJsonRows path against tables built from
 * the real models' column definitions.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server,
 * credentials in the URL:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/SessionReplayFinalizerClickhouse.test.ts
 *
 * The suite creates and drops only its own uniquely named database. The
 * App Test workflow provides the server, and the guard at the bottom fails
 * the run there if it ever goes missing, so this cannot quietly skip in CI.
 * ------------------------------------------------------------------
 */

/* RunCron registers a repeatable BullMQ job at import time. */
jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

/*
 * Only the erasure tombstone and the seal hint touch Redis during a
 * finalization. Neither is what this suite is about: nothing is erased and
 * no hint is set.
 */
jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return {
          get: (): Promise<null> => {
            return Promise.resolve(null);
          },
          sismember: (): Promise<number> => {
            return Promise.resolve(0);
          },
        };
      },
      isConnected: (): boolean => {
        return true;
      },
    },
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

import {
  buildNeverFinalizedStatement,
  buildProvisionalHeaderStatement,
  buildSessionExceptionFingerprintStatement,
  buildSessionTraceIdStatement,
  buildTabAggregateStatement,
  finalizeSession,
  FinalizeSessionOutcome,
  parseTabAggregateRow,
  SWEEP_LOOKBACK_MS,
  SWEEP_MIN_SESSION_AGE_MS,
  TabChunkAggregate,
} from "../../FeatureSet/Workers/Jobs/Rum/FinalizeSessions";
import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `rum_finalizer_test_${process.pid}_${Date.now()}`;

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const rumApplicationId: string = "6600000000000000000000b2";
const sessionId: string = "1f0c9a4b6d2e47f8a1b3c5d7e9f00112";
const fingerprint: string = "fp-checkout-null-deref";
const traceId: string = "4bf92f3577b34da6a3ce929d0e0e4736";

const CHUNK_DURATION_MS: number = 15 * 1000;

/*
 * Old enough for the never-finalized sweep to consider it, recent enough
 * to sit inside the sweep's lookback and every retention window.
 */
const sessionStart: Date = new Date(
  Date.now() - SWEEP_MIN_SESSION_AGE_MS - 60 * 60 * 1000,
);
const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

interface ChunkFixture {
  tabId: string;
  chunkIndex: number;
  version: number;
  startOffsetMs: number;
  eventCount: number;
  errorCount: number;
  hasFullSnapshot?: boolean;
  isFinal?: boolean;
  url?: string;
  // The application's own signals (issue #6443), as the ingest stores them.
  customSignalCount?: number;
  customSignalFrustrationCount?: number;
  customSignalNames?: Array<string>;
}

/*
 * Two tabs, chosen so every aggregate that reads a column inside another
 * aggregate has a value that tells the right reading from a wrong one:
 *
 * - tab-a's chunk 0 is error-free at offset 0, so firstErrorOffsetMs is
 *   only 30000 if minIf filters on the CHUNK's errorCount.
 * - tab-a's chunk 1 carries fewer than SESSION_REPLAY_ACTIVE_CHUNK_MIN_EVENTS
 *   events, so activeMs only excludes it if sumIf reads the CHUNK's
 *   eventCount rather than the tab total.
 * - tab-a's chunk 2 is delivered twice; the stale copy (lower version)
 *   would inflate eventCount by 999 and erase an error if the dedupe broke.
 * - The application's own signals (issue #6443): tab-a's chunks 0 and 2
 *   both hit "Payment failed", which the session must list once, and the
 *   stale copy of chunk 2 names "Stale copy" and adds 50 hits, which must
 *   not survive the dedupe. tab-b's one signal is a marker.
 */
const chunkFixtures: Array<ChunkFixture> = [
  {
    tabId: "tab-a",
    chunkIndex: 0,
    version: 1000,
    startOffsetMs: 0,
    eventCount: 40,
    errorCount: 0,
    hasFullSnapshot: true,
    url: "https://app.example.com/",
    customSignalCount: 2,
    customSignalFrustrationCount: 1,
    customSignalNames: ["Coupon applied", "Payment failed"],
  },
  {
    tabId: "tab-a",
    chunkIndex: 1,
    version: 1000,
    startOffsetMs: 15000,
    eventCount: SESSION_REPLAY_ACTIVE_CHUNK_MIN_EVENTS - 2,
    errorCount: 0,
    url: "https://app.example.com/",
  },
  {
    tabId: "tab-a",
    chunkIndex: 2,
    version: 500,
    startOffsetMs: 30000,
    eventCount: 999,
    errorCount: 0,
    url: "https://app.example.com/checkout",
    customSignalCount: 50,
    customSignalFrustrationCount: 50,
    customSignalNames: ["Stale copy"],
  },
  {
    tabId: "tab-a",
    chunkIndex: 2,
    version: 1000,
    startOffsetMs: 30000,
    eventCount: 25,
    errorCount: 2,
    url: "https://app.example.com/checkout",
    customSignalCount: 1,
    customSignalFrustrationCount: 1,
    customSignalNames: ["Payment failed"],
  },
  {
    tabId: "tab-a",
    chunkIndex: 3,
    version: 1000,
    startOffsetMs: 45000,
    eventCount: 10,
    errorCount: 1,
    isFinal: true,
    url: "https://app.example.com/checkout",
  },
  {
    tabId: "tab-b",
    chunkIndex: 0,
    version: 2000,
    startOffsetMs: 20000,
    eventCount: 12,
    errorCount: 3,
    hasFullSnapshot: true,
    url: "https://app.example.com/account",
    customSignalCount: 1,
    customSignalFrustrationCount: 0,
    customSignalNames: ["Support chat opened"],
  },
];

function chunkRow(fixture: ChunkFixture): JSONObject {
  const endOffsetMs: number = fixture.startOffsetMs + CHUNK_DURATION_MS;

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    sessionId: sessionId,
    tabId: fixture.tabId,
    chunkIndex: fixture.chunkIndex,
    version: String(fixture.version),
    rumApplicationId: rumApplicationId,
    primaryEntityId: rumApplicationId,
    primaryEntityType: "RealUserMonitor",
    sessionStartTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    chunkStartOffsetMs: fixture.startOffsetMs,
    chunkEndOffsetMs: endOffsetMs,
    chunkStartTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + fixture.startOffsetMs),
    ),
    chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + endOffsetMs),
    ),
    eventCount: fixture.eventCount,
    hasFullSnapshot: Boolean(fixture.hasFullSnapshot),
    isFinal: Boolean(fixture.isFinal),
    isPinnedCopy: false,
    recorderKind: "dom",
    payloadEncoding: "identity",
    schemaVersion: 1,
    payload: "[]",
    payloadBytes: "100",
    errorCount: fixture.errorCount,
    rageClickCount: 0,
    deadClickCount: 0,
    errorClickCount: 0,
    refreshRageCount: 0,
    routeCount: 1,
    clickCount: 0,
    customEventCount: 0,
    customSignalCount: fixture.customSignalCount || 0,
    customSignalFrustrationCount: fixture.customSignalFrustrationCount || 0,
    customSignalNames: fixture.customSignalNames || [],
    url: fixture.url || "",
    routes: fixture.url ? [new URL(fixture.url).pathname] : [],
    retentionDate: retentionDate,
  };
}

function provisionalHeaderRow(): JSONObject {
  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    rumApplicationId: rumApplicationId,
    primaryEntityId: rumApplicationId,
    primaryEntityType: "RealUserMonitor",
    startTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(sessionStart),
    endTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + CHUNK_DURATION_MS),
    ),
    sessionId: sessionId,
    version: String(sessionStart.getTime()),
    isFinalized: false,
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    errorCount: 0,
    entryUrl: "https://app.example.com/",
    exitUrl: "https://app.example.com/",
    retentionDate: retentionDate,
  };
}

/*
 * The model's own columns, skip indexes and projections, under a plain
 * (non-replicated) engine: production's Replicated* local tables need a
 * Keeper and a cluster definition a disposable server does not have, and
 * neither changes how a SELECT is analysed.
 */
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
  databaseName: string = database,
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

  const engine: string =
    model.tableEngine === AnalyticsTableEngine.ReplacingMergeTree
      ? "ReplacingMergeTree(version)"
      : "MergeTree";

  await client.command({
    query: `CREATE TABLE ${databaseName}.${model.tableName} (${columns.query}) ENGINE = ${engine} PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

/*
 * Throws on a rejected query, which is the point: the job's own readRows
 * is private and fetchSessionCorrelation deliberately swallows failures.
 */
async function readRows(statement: Statement): Promise<Array<JSONObject>> {
  const resultSet: { json: () => Promise<{ data: Array<JSONObject> }> } =
    (await RumSessionChunkService.executeQuery(statement)) as unknown as {
      json: () => Promise<{ data: Array<JSONObject> }>;
    };

  return (await resultSet.json()).data;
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

integration("Rum:FinalizeSessions against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const originals: Array<ServiceConnection> = [];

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
    };

    clickhouse = new ClickhouseDatabase(options);
    /* connect() creates the database before opening the pool on it. */
    client = await clickhouse.connect(options);

    for (const modelType of [
      RumSessionChunk,
      RumSession,
      Span,
      ExceptionInstance,
    ]) {
      await createTable(
        client,
        clickhouse,
        modelType as unknown as { new (): AnalyticsBaseModel },
      );
    }

    for (const service of services) {
      originals.push({
        database: service.database,
        databaseClient: service.databaseClient,
        ingestDatabase: service.ingestDatabase,
        ingestDatabaseClient: service.ingestDatabaseClient,
      });

      service.database = clickhouse;
      service.databaseClient = client;
      service.ingestDatabase = clickhouse;
      service.ingestDatabaseClient = client;
    }

    await RumSessionChunkService.insertJsonRows(chunkFixtures.map(chunkRow), {
      clickhouseSettings: { wait_for_async_insert: 1 },
    });

    await RumSessionService.insertJsonRows([provisionalHeaderRow()], {
      clickhouseSettings: { wait_for_async_insert: 1 },
    });

    await client.insert({
      table: AnalyticsTableName.ExceptionInstance,
      format: "JSONEachRow",
      values: [
        {
          projectId: projectId.toString(),
          time: OneUptimeDate.toClickhouseDateTime64(
            new Date(sessionStart.getTime() + 31000),
          ),
          sessionId: sessionId,
          fingerprint: fingerprint,
          retentionDate: retentionDate,
        },
      ],
    });

    await client.insert({
      table: AnalyticsTableName.Span,
      format: "JSONEachRow",
      values: [
        {
          projectId: projectId.toString(),
          startTime: OneUptimeDate.toClickhouseDateTime64(
            new Date(sessionStart.getTime() + 32000),
          ),
          traceId: traceId,
          spanId: "00f067aa0ba902b7",
          sessionId: sessionId,
          retentionDate: retentionDate,
        },
      ],
    });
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

  test("the chunk aggregate executes and reads each chunk's own counters", async () => {
    const rows: Array<JSONObject> = await readRows(
      buildTabAggregateStatement({
        databaseName: database,
        projectId: projectId,
        sessionId: sessionId,
      }),
    );

    const tabs: Array<TabChunkAggregate> = rows
      .map(parseTabAggregateRow)
      .sort((a: TabChunkAggregate, b: TabChunkAggregate): number => {
        return a.tabId.localeCompare(b.tabId);
      });

    expect(tabs).toHaveLength(2);

    const [tabA, tabB] = tabs as [TabChunkAggregate, TabChunkAggregate];

    expect(tabA.tabId).toBe("tab-a");
    expect(tabA.rumApplicationId).toBe(rumApplicationId);
    /* The stale redelivery of chunk 2 is deduped away. */
    expect(tabA.chunkCount).toBe(4);
    expect([...tabA.chunkIndexes].sort()).toEqual([0, 1, 2, 3]);
    expect(tabA.fullSnapshotChunkIndexes).toEqual([0]);
    expect(tabA.eventCount).toBe(
      40 + (SESSION_REPLAY_ACTIVE_CHUNK_MIN_EVENTS - 2) + 25 + 10,
    );
    expect(tabA.errorCount).toBe(3);
    /* Chunks 2 and 3 errored, not "every chunk of a tab that errored". */
    expect(tabA.erroredChunkCount).toBe(2);
    /* Chunk 0 is error-free at offset 0, so 30000 means the filter held. */
    expect(tabA.firstErrorOffsetMs).toBe(30000);
    /* Chunk 1 is below the activity threshold and contributes nothing. */
    expect(tabA.activeMs).toBe(3 * CHUNK_DURATION_MS);
    expect(tabA.hasFinalChunk).toBe(true);
    expect(tabA.firstUrl).toBe("https://app.example.com/");
    expect(tabA.lastUrl).toBe("https://app.example.com/checkout");
    expect(tabA.routes).toEqual(["/", "/checkout"]);
    expect(tabA.retentionDate.startsWith(retentionDate)).toBe(true);
    /*
     * The application's own signals: the deduped chunks' hits summed, and
     * their names one sorted set - the stale copy's are gone.
     */
    expect(tabA.customSignalCount).toBe(3);
    expect(tabA.customSignalFrustrationCount).toBe(2);
    expect(tabA.customSignalNames).toEqual([
      "Coupon applied",
      "Payment failed",
    ]);

    expect(tabB.tabId).toBe("tab-b");
    expect(tabB.chunkCount).toBe(1);
    expect(tabB.eventCount).toBe(12);
    expect(tabB.errorCount).toBe(3);
    expect(tabB.erroredChunkCount).toBe(1);
    expect(tabB.firstErrorOffsetMs).toBe(20000);
    expect(tabB.activeMs).toBe(CHUNK_DURATION_MS);
    expect(tabB.hasFinalChunk).toBe(false);
    expect(tabB.customSignalCount).toBe(1);
    expect(tabB.customSignalFrustrationCount).toBe(0);
    expect(tabB.customSignalNames).toEqual(["Support chat opened"]);
  });

  test("the chunk aggregate reads each tab's end facts, and the shared rule agrees", async () => {
    /*
     * The two expressions the recording-ended rule reads sit beside
     * aggregates that read isFinal, chunkStartTime and chunkEndTime, which
     * is exactly where an alias clash becomes ILLEGAL_AGGREGATION - so the
     * server has to accept them, not just the string test.
     */
    const rows: Array<JSONObject> = await readRows(
      buildTabAggregateStatement({
        databaseName: database,
        projectId: projectId,
        sessionId: sessionId,
      }),
    );

    const tabs: Map<string, TabChunkAggregate> = new Map<
      string,
      TabChunkAggregate
    >(
      rows.map((row: JSONObject): [string, TabChunkAggregate] => {
        const tab: TabChunkAggregate = parseTabAggregateRow(row);
        return [tab.tabId, tab];
      }),
    );

    const tabA: TabChunkAggregate = tabs.get("tab-a")!;
    const tabB: TabChunkAggregate = tabs.get("tab-b")!;

    /* tab-a's final chunk 3 spans 45s-60s and is also its latest start. */
    expect(tabA.finalChunkEndUnixMs).toBe(sessionStart.getTime() + 60000);
    expect(tabA.lastChunkStartUnixMs).toBe(sessionStart.getTime() + 45000);
    expect(hasTabRecordingEnded(tabA)).toBe(true);

    /* maxIf over no final chunk is the epoch, which reads as 0. */
    expect(tabB.finalChunkEndUnixMs).toBe(0);
    expect(tabB.lastChunkStartUnixMs).toBe(sessionStart.getTime() + 20000);
    expect(hasTabRecordingEnded(tabB)).toBe(false);

    /*
     * max(chunkIndex) and max(version) sit beside aggregates that read both
     * columns too, and max(version) must cover the deduped rows: tab-a's
     * stale redelivery of chunk 2 is version 500, its newest rows 1000.
     */
    expect(tabA.maxChunkIndex).toBe(3);
    expect(tabA.lastChunkStoredAtUnixMs).toBe(1000);
    expect(tabB.maxChunkIndex).toBe(0);
    expect(tabB.lastChunkStoredAtUnixMs).toBe(2000);

    /* Stored long before "now", so only tab-b being live holds it back. */
    expect(hasSessionRecordingEnded([tabA], Date.now())).toBe(true);
    expect(hasSessionRecordingEnded([tabA, tabB], Date.now())).toBe(false);
  });

  test("the batch correlation reads execute and find the session's telemetry", async () => {
    const window: {
      windowStartUnixMs: number;
      windowEndUnixMs: number;
    } = {
      windowStartUnixMs: sessionStart.getTime() - 60 * 60 * 1000,
      windowEndUnixMs: sessionStart.getTime() + 60 * 60 * 1000,
    };

    const exceptionRows: Array<JSONObject> = await readRows(
      buildSessionExceptionFingerprintStatement({
        databaseName: database,
        projectId: projectId,
        sessionIds: [sessionId],
        ...window,
      }),
    );

    expect(exceptionRows).toEqual([
      { sessionId: sessionId, exceptionFingerprints: [fingerprint] },
    ]);

    const traceRows: Array<JSONObject> = await readRows(
      buildSessionTraceIdStatement({
        databaseName: database,
        projectId: projectId,
        sessionIds: [sessionId],
        ...window,
      }),
    );

    expect(traceRows).toEqual([{ sessionId: sessionId, traceIds: [traceId] }]);
  });

  test("finalizeSession writes a finalized header the sweep no longer picks up", async () => {
    const sweep: () => Promise<Array<JSONObject>> = (): Promise<
      Array<JSONObject>
    > => {
      return readRows(
        buildNeverFinalizedStatement({
          databaseName: database,
          nowUnixMs: Date.now(),
          limit: 10,
        }),
      );
    };

    /* Provisional only: the sweep query runs and sees the session. */
    expect(
      (await sweep()).map((row: JSONObject): unknown => {
        return row["sweptSessionId"];
      }),
    ).toEqual([sessionId]);

    const outcome: FinalizeSessionOutcome = await finalizeSession({
      projectId: projectId,
      sessionId: sessionId,
      databaseName: database,
      correlation: {
        traceIds: [traceId],
        exceptionFingerprints: [fingerprint],
      },
    });

    expect(outcome).toBe("written");

    const headers: Array<JSONObject> = await readRows(
      SQL`
        SELECT isFinalized, eventCount, errorCount, hasError, chunkCount,
          firstErrorOffsetMs, activeMs, durationMs, entryUrl, exitUrl, routes,
          traceIds, exceptionFingerprints, customSignalCount,
          customSignalFrustrationCount, customSignalNames
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE sessionId = ${{ type: TableColumnType.Text, value: sessionId }}
        ORDER BY version DESC
        LIMIT 1`,
    );

    expect(headers).toHaveLength(1);

    const header: JSONObject = headers[0]!;

    expect(header["isFinalized"]).toBe(true);
    expect(Number(header["eventCount"])).toBe(
      40 + (SESSION_REPLAY_ACTIVE_CHUNK_MIN_EVENTS - 2) + 25 + 10 + 12,
    );
    expect(Number(header["errorCount"])).toBe(6);
    expect(header["hasError"]).toBe(true);
    expect(Number(header["chunkCount"])).toBe(5);
    expect(Number(header["firstErrorOffsetMs"])).toBe(20000);
    expect(Number(header["durationMs"])).toBe(60000);
    expect(Number(header["activeMs"])).toBe(60000);
    expect(header["entryUrl"]).toBe("https://app.example.com/");
    expect(header["exitUrl"]).toBe("https://app.example.com/checkout");
    expect(header["routes"]).toEqual(["/", "/account", "/checkout"]);
    expect(header["traceIds"]).toEqual([traceId]);
    expect(header["exceptionFingerprints"]).toEqual([fingerprint]);
    /* Both tabs' own signals, one sorted set of names for the session. */
    expect(Number(header["customSignalCount"])).toBe(4);
    expect(Number(header["customSignalFrustrationCount"])).toBe(2);
    expect(header["customSignalNames"]).toEqual([
      "Coupon applied",
      "Payment failed",
      "Support chat opened",
    ]);

    expect(await sweep()).toEqual([]);
  });

  /*
   * #4207, against the real server: a tab left open with nobody at it. One
   * snapshot chunk, then the empty seal an older recorder sent when its idle
   * rollover noticed - half an hour later. The footage columns sit beside
   * aggregates that read eventCount and chunkEndTime, so the server has to
   * accept them, and the header must say 15 seconds, not 30 minutes.
   */
  test("a seal sent an idle window after the footage does not stretch the session", async () => {
    const idleSessionId: string = "2a1b3c4d5e6f708192a3b4c5d6e7f801";
    const sealOffsetMs: number = CHUNK_DURATION_MS + 30 * 60 * 1000;
    const sealAt: string = OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + sealOffsetMs),
    );

    await RumSessionChunkService.insertJsonRows(
      [
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 2,
            errorCount: 0,
            hasFullSnapshot: true,
            url: "https://app.example.com/login",
          }),
          sessionId: idleSessionId,
        },
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 1,
            version: 1000,
            startOffsetMs: sealOffsetMs,
            eventCount: 0,
            errorCount: 0,
            isFinal: true,
            url: "https://app.example.com/login",
          }),
          sessionId: idleSessionId,
          chunkEndOffsetMs: sealOffsetMs,
          chunkEndTime: sealAt,
          payloadBytes: "2",
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    await RumSessionService.insertJsonRows(
      [{ ...provisionalHeaderRow(), sessionId: idleSessionId }],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const tabs: Array<TabChunkAggregate> = (
      await readRows(
        buildTabAggregateStatement({
          databaseName: database,
          projectId: projectId,
          sessionId: idleSessionId,
        }),
      )
    ).map(parseTabAggregateRow);

    expect(tabs).toHaveLength(1);

    const tab: TabChunkAggregate = tabs[0]!;

    expect(tab.lastChunkEndUnixMs).toBe(
      sessionStart.getTime() + CHUNK_DURATION_MS,
    );

    /* The seal still ends the tab, at its own time. */
    expect(tab.hasFinalChunk).toBe(true);
    expect(tab.finalChunkEndUnixMs).toBe(sessionStart.getTime() + sealOffsetMs);
    expect(hasTabRecordingEnded(tab)).toBe(true);

    const outcome: FinalizeSessionOutcome = await finalizeSession({
      projectId: projectId,
      sessionId: idleSessionId,
      databaseName: database,
      correlation: { traceIds: [], exceptionFingerprints: [] },
    });

    expect(outcome).toBe("written");

    const headers: Array<JSONObject> = await readRows(
      SQL`
        SELECT isFinalized, durationMs, chunkCount, eventCount
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE sessionId = ${{ type: TableColumnType.Text, value: idleSessionId }}
        ORDER BY version DESC
        LIMIT 1`,
    );

    expect(headers).toHaveLength(1);
    expect(headers[0]!["isFinalized"]).toBe(true);
    expect(Number(headers[0]!["durationMs"])).toBe(CHUNK_DURATION_MS);
    expect(Number(headers[0]!["chunkCount"])).toBe(2);
    expect(Number(headers[0]!["eventCount"])).toBe(2);
  });

  /*
   * #4206, against the real server. The session is identified (and tagged)
   * by a page the user signed in on; a NEWER header version comes from a
   * page that named nobody - the login page an app's sign-out redirects to,
   * written by an upload that raced the identified one. The finalized row
   * must still name the person, with their traits and the tags, while
   * every other column (exitUrl here) still comes from the newest version.
   *
   * One insert per version, as the ingest writes them, with merges held
   * off: ReplacingMergeTree collapses same-key rows inside one insert
   * block (optimize_on_insert) and in a background merge, and either
   * would leave only the newest version for the read to see. That is also
   * the honest limit of this read - it can only find a version a merge
   * has not removed yet; the ingest's carry is what keeps the newest
   * version right in the first place.
   */
  test("the finalized row keeps the newest identity and tags even when a newer version names nobody", async () => {
    const signedInSessionId: string = "3b2c4d5e6f708192a3b4c5d6e7f80912";
    const userKey: string = "c".repeat(64);
    const headerBase: JSONObject = {
      ...provisionalHeaderRow(),
      sessionId: signedInSessionId,
    };
    const baseVersion: number = sessionStart.getTime();

    await RumSessionChunkService.insertJsonRows(
      [
        {
          ...chunkRow({
            tabId: "tab-app",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 30,
            errorCount: 0,
            hasFullSnapshot: true,
            url: "https://app.example.com/orders",
          }),
          sessionId: signedInSessionId,
        },
        {
          ...chunkRow({
            tabId: "tab-login",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 20000,
            eventCount: 5,
            errorCount: 0,
            hasFullSnapshot: true,
            isFinal: true,
            url: "https://app.example.com/login",
          }),
          sessionId: signedInSessionId,
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const versions: Array<JSONObject> = [
      /* An older identified version that a newer identity replaced. */
      {
        ...headerBase,
        _id: ObjectID.generateTimeOrdered().toString(),
        version: String(baseVersion),
        identifiedUserKey: "a".repeat(64),
        identifiedUserLabel: "someone-before@example.com",
        identifiedUserTraits: { role: "intern" },
        tags: { build: "1.0.0" },
      },
      /* The newest version that names a person, and has tags. */
      {
        ...headerBase,
        _id: ObjectID.generateTimeOrdered().toString(),
        version: String(baseVersion + 1),
        identifiedUserKey: userKey,
        identifiedUserLabel: "jshoemaker@example.com",
        identifiedUserTraits: { role: "manager" },
        tags: { build: "1.2.3" },
      },
      /* The newest version of all: a page that named nobody. */
      {
        ...headerBase,
        _id: ObjectID.generateTimeOrdered().toString(),
        version: String(baseVersion + 2),
        exitUrl: "https://app.example.com/login",
      },
    ];

    const table: string = `${database}.${AnalyticsTableName.RumSession}`;

    await client.command({ query: `SYSTEM STOP MERGES ${table}` });

    try {
      for (const version of versions) {
        await RumSessionService.insertJsonRows([version], {
          clickhouseSettings: { wait_for_async_insert: 1 },
        });
      }

      /* All three versions are there for the read to choose from. */
      expect(
        await readRows(
          SQL`
            SELECT version
            FROM ${database}.${AnalyticsTableName.RumSession}
            WHERE sessionId = ${{ type: TableColumnType.Text, value: signedInSessionId }}`,
        ),
      ).toHaveLength(3);

      const outcome: FinalizeSessionOutcome = await finalizeSession({
        projectId: projectId,
        sessionId: signedInSessionId,
        databaseName: database,
        correlation: { traceIds: [], exceptionFingerprints: [] },
      });

      expect(outcome).toBe("written");
    } finally {
      await client.command({ query: `SYSTEM START MERGES ${table}` });
    }

    const headers: Array<JSONObject> = await readRows(
      SQL`
        SELECT isFinalized, identifiedUserKey, identifiedUserLabel,
          identifiedUserTraits, tags, exitUrl
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE sessionId = ${{ type: TableColumnType.Text, value: signedInSessionId }}
        ORDER BY version DESC
        LIMIT 1`,
    );

    expect(headers).toHaveLength(1);

    const header: JSONObject = headers[0]!;

    expect(header["isFinalized"]).toBe(true);
    expect(header["identifiedUserKey"]).toBe(userKey);
    expect(header["identifiedUserLabel"]).toBe("jshoemaker@example.com");
    expect(header["identifiedUserTraits"]).toEqual({ role: "manager" });
    expect(header["tags"]).toEqual({ build: "1.2.3" });
    expect(header["exitUrl"]).toBe("https://app.example.com/login");
  });

  /*
   * #12524. Without its Redis memo the ingest clamps each chunk's start on
   * its own, so a session's versions can disagree on startTime, and a row
   * at another start is another sort key: nothing ever replaces it. The
   * finalizer wrote at the newest version's start. When that was later
   * than an older version's, the older row sat below the newest, and once
   * the session list's cursor passed the newest start, its keyset bound
   * (startTime <= cursor) hid the newest row and the older one listed the
   * session again, still recording. Written at the earliest start, the
   * finalized row replaces the row there, and every other version starts
   * at or after the newest.
   */
  test("a session whose versions disagree on their start finalizes at the earliest of them", async () => {
    const movedSessionId: string = "6e5f708192a3b4c5d6e7f8091a2b3c4d";
    const laterStart: Date = new Date(sessionStart.getTime() + 50 * 60 * 1000);
    const baseVersion: number = sessionStart.getTime();

    await RumSessionChunkService.insertJsonRows(
      [
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 30,
            errorCount: 0,
            hasFullSnapshot: true,
            url: "https://app.example.com/orders",
          }),
          sessionId: movedSessionId,
        },
        // Clamped again, later: the memo was out of reach when it arrived.
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 1,
            version: 1000,
            startOffsetMs: 15000,
            eventCount: 10,
            errorCount: 1,
            isFinal: true,
            url: "https://app.example.com/orders",
          }),
          sessionId: movedSessionId,
          sessionStartTime: OneUptimeDate.toClickhouseDateTime64(laterStart),
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const headerBase: JSONObject = {
      ...provisionalHeaderRow(),
      sessionId: movedSessionId,
    };

    // Chunk 0's header, then the final chunk's, from its own later start.
    const provisionalVersions: Array<JSONObject> = [
      {
        ...headerBase,
        _id: ObjectID.generateTimeOrdered().toString(),
        version: String(baseVersion),
      },
      {
        ...headerBase,
        _id: ObjectID.generateTimeOrdered().toString(),
        version: String(baseVersion + 1),
        startTime: OneUptimeDate.toClickhouseDateTime64(laterStart),
        clientReportedStartTime:
          OneUptimeDate.toClickhouseDateTime64(laterStart),
        sealedReason: "final-chunk",
      },
    ];

    const table: string = `${database}.${AnalyticsTableName.RumSession}`;

    await client.command({ query: `SYSTEM STOP MERGES ${table}` });

    try {
      for (const version of provisionalVersions) {
        await RumSessionService.insertJsonRows([version], {
          clickhouseSettings: { wait_for_async_insert: 1 },
        });
      }

      // Twice: a finalization run again, for a late chunk, stays where it is.
      for (let run: number = 0; run < 2; run++) {
        const outcome: FinalizeSessionOutcome = await finalizeSession({
          projectId: projectId,
          sessionId: movedSessionId,
          databaseName: database,
          correlation: { traceIds: [], exceptionFingerprints: [] },
        });

        expect(outcome).toBe("written");
      }

      const versions: Array<JSONObject> = await readRows(
        SQL`
          SELECT toUnixTimestamp64Milli(startTime) AS startedAt, isFinalized
          FROM ${database}.${AnalyticsTableName.RumSession}
          WHERE sessionId = ${{ type: TableColumnType.Text, value: movedSessionId }}
          ORDER BY version DESC`,
      );

      expect(
        versions.map((row: JSONObject): [number, boolean] => {
          return [Number(row["startedAt"]), Boolean(row["isFinalized"])];
        }),
      ).toEqual([
        [sessionStart.getTime(), true],
        [sessionStart.getTime(), true],
        [laterStart.getTime(), false],
        [sessionStart.getTime(), false],
      ]);

      /*
       * What the list reads once its cursor is between the two starts: the
       * finalized version is below it, so the bound cannot hide it.
       */
      const cursor: Date = new Date(sessionStart.getTime() + 25 * 60 * 1000);
      const belowCursor: Array<JSONObject> = await readRows(
        SQL`
          SELECT argMax(isFinalized, version) AS newestIsFinalized
          FROM ${database}.${AnalyticsTableName.RumSession}
          WHERE sessionId = ${{ type: TableColumnType.Text, value: movedSessionId }}
            AND startTime <= ${{ type: TableColumnType.DateTime64, value: cursor }}`,
      );

      expect(belowCursor).toEqual([{ newestIsFinalized: true }]);
    } finally {
      await client.command({ query: `SYSTEM START MERGES ${table}` });
    }
  });

  /*
   * #12249. The header read named the session but no start, on a table
   * sorted (projectId, rumApplicationId, startTime, sessionId) and
   * partitioned by day: every lookup probed every day of the application's
   * retention. It now reads the starts the session's versions can have:
   * from the chunks' earliest start to their last end, widened by the
   * longest a session records on each side.
   */
  describe("the header read is bounded by the starts the chunks vouch for (#12249)", () => {
    /*
     * An application of its own, so the plans below count only its parts,
     * not the parts the other tests' inserts leave in the table.
     */
    const application: string = "660000000000000000012249";
    const DAYS_OF_OTHER_SESSIONS: number = 20;
    const SESSIONS_A_DAY: number = 300;
    const DAY_MS: number = 24 * 60 * 60 * 1000;

    beforeAll(async () => {
      /*
       * Three hundred finalized sessions a day, a minute apart, on each of
       * the twenty days before this one: one part a day, each a granule
       * whose rows differ in start and session id, as a real day's do. A
       * part of one row would let the primary key rule a part out by its
       * session id alone, which no real granule allows.
       *
       * Each day's five hours start at its midnight, UTC: starts are
       * written in UTC, so that is the day the table partitions them by.
       * Counted from the session's own time of day, as they were, they
       * ran into the next day when the session started after 19:00, five
       * and a half hours before the suite's clock: a run from about 00:32
       * to 05:29 UTC wrote the first day's last sessions into the
       * session's own day, a twenty-first part, and the read without the
       * bound below counted 23.
       */
      const others: Array<JSONObject> = [];
      const sessionDayStart: number =
        Math.floor(sessionStart.getTime() / DAY_MS) * DAY_MS;

      for (let day: number = 1; day <= DAYS_OF_OTHER_SESSIONS; day++) {
        for (let index: number = 0; index < SESSIONS_A_DAY; index++) {
          const startedAt: Date = new Date(
            sessionDayStart - day * DAY_MS + index * 60000,
          );

          others.push({
            ...provisionalHeaderRow(),
            _id: ObjectID.generateTimeOrdered().toString(),
            rumApplicationId: application,
            primaryEntityId: application,
            sessionId: `7f${String(day).padStart(2, "0")}${String(index).padStart(28, "0")}`,
            startTime: OneUptimeDate.toClickhouseDateTime64(startedAt),
            clientReportedStartTime:
              OneUptimeDate.toClickhouseDateTime64(startedAt),
            isFinalized: true,
          });
        }
      }

      await RumSessionService.insertJsonRows(others, {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    });

    async function finalizeWithHeaderAt(data: {
      sessionId: string;
      headerStart: Date;
      visitorId: string;
      // When given, a second chunk ends here.
      lastChunkEnd?: Date;
    }): Promise<Array<Statement>> {
      const chunks: Array<JSONObject> = [
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 30,
            errorCount: 0,
            hasFullSnapshot: true,
            isFinal: !data.lastChunkEnd,
            url: "https://app.example.com/orders",
          }),
          rumApplicationId: application,
          primaryEntityId: application,
          sessionId: data.sessionId,
        },
      ];

      if (data.lastChunkEnd) {
        chunks.push({
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 1,
            version: 1001,
            startOffsetMs: CHUNK_DURATION_MS,
            eventCount: 30,
            errorCount: 0,
            isFinal: true,
            url: "https://app.example.com/orders",
          }),
          rumApplicationId: application,
          primaryEntityId: application,
          sessionId: data.sessionId,
          chunkEndTime: OneUptimeDate.toClickhouseDateTime64(data.lastChunkEnd),
        });
      }

      await RumSessionChunkService.insertJsonRows(chunks, {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });

      await RumSessionService.insertJsonRows(
        [
          {
            ...provisionalHeaderRow(),
            _id: ObjectID.generateTimeOrdered().toString(),
            rumApplicationId: application,
            primaryEntityId: application,
            sessionId: data.sessionId,
            startTime: OneUptimeDate.toClickhouseDateTime64(data.headerStart),
            clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(
              data.headerStart,
            ),
            visitorId: data.visitorId,
          },
        ],
        { clickhouseSettings: { wait_for_async_insert: 1 } },
      );

      const executed: Array<Statement> = [];
      const original: typeof RumSessionChunkService.executeQuery =
        RumSessionChunkService.executeQuery.bind(RumSessionChunkService);
      const spy: SpyInstance<typeof RumSessionChunkService.executeQuery> = jest
        .spyOn(RumSessionChunkService, "executeQuery")
        .mockImplementation(((statement: Statement) => {
          executed.push(statement);
          return original(statement);
        }) as typeof RumSessionChunkService.executeQuery);

      try {
        const outcome: FinalizeSessionOutcome = await finalizeSession({
          projectId: projectId,
          sessionId: data.sessionId,
          databaseName: database,
          correlation: { traceIds: [], exceptionFingerprints: [] },
        });

        expect(outcome).toBe("written");
      } finally {
        spy.mockRestore();
      }

      return executed.filter((statement: Statement): boolean => {
        return statement.query.includes("AS startTimeText");
      });
    }

    async function finalizedHeaderOf(
      sessionId: string,
    ): Promise<JSONObject | undefined> {
      const rows: Array<JSONObject> = await readRows(
        SQL`
          SELECT isFinalized, visitorId,
            toUnixTimestamp64Milli(startTime) AS startedAt
          FROM ${database}.${AnalyticsTableName.RumSession}
          WHERE sessionId = ${{ type: TableColumnType.Text, value: sessionId }}
          ORDER BY version DESC
          LIMIT 1`,
      );

      return rows[0]
        ? { ...rows[0], startedAt: Number(rows[0]["startedAt"]) }
        : undefined;
    }

    // The parts and granules of the header table a statement's plan reads.
    async function plannedRead(
      statement: Statement,
    ): Promise<{ parts: [number, number]; granules: [number, number] }> {
      const result: { text: () => Promise<string> } = await client.query({
        query: `EXPLAIN indexes = 1 ${statement.query}`,
        query_params: statement.query_params,
        format: "TabSeparatedRaw",
      });
      const lines: Array<string> = (await result.text())
        .split("\n")
        .map((line: string): string => {
          return line.trim();
        });
      const primaryKey: number = lines.indexOf("PrimaryKey");
      const counts: (label: string) => [number, number] = (
        label: string,
      ): [number, number] => {
        const line: string | undefined = lines
          .slice(primaryKey)
          .find((candidate: string): boolean => {
            return candidate.startsWith(`${label}: `);
          });
        const [selected, total] = (line || "")
          .substring(label.length + 2)
          .split("/")
          .map(Number);

        return [selected!, total!];
      };

      expect(primaryKey).toBeGreaterThan(-1);

      return { parts: counts("Parts"), granules: counts("Granules") };
    }

    // The parts the application's rows are in, whichever a plan reads.
    async function partsOfTheApplication(): Promise<number> {
      const rows: Array<JSONObject> = await readRows(
        SQL`
          SELECT uniqExact(_part) AS parts
          FROM ${database}.${AnalyticsTableName.RumSession}
          WHERE rumApplicationId = ${{ type: TableColumnType.Text, value: application }}`,
      );

      return Number(rows[0]!["parts"]);
    }

    test("a header minutes from its chunks' start is found in one read of the days around it", async () => {
      const boundedSessionId: string = "7a6b8192a3b4c5d6e7f8091a2b3c4d5e";
      const headerStart: Date = new Date(
        sessionStart.getTime() + 7 * 60 * 1000,
      );
      /*
       * No merges until the plans are read. The session's own day holds
       * the earlier tests' versions too, and ClickHouse merges a handful
       * of small parts there within milliseconds. In runs from about 04:40
       * to 05:20 UTC, when the earlier tests' versions at sessionStart + 50
       * minutes start the next day, the finalized row was the part that
       * started such a merge: it and its header were one part before the
       * plans were read.
       */
      const table: string = `${database}.${AnalyticsTableName.RumSession}`;

      await client.command({ query: `SYSTEM STOP MERGES ${table}` });

      try {
        const headerReads: Array<Statement> = await finalizeWithHeaderAt({
          sessionId: boundedSessionId,
          headerStart: headerStart,
          visitorId: "visitor-of-the-bounded-read",
        });

        // One read, bounded, and it found the header the ingest wrote.
        expect(headerReads).toHaveLength(1);
        expect(headerReads[0]!.query).toContain("AND startTime >=");
        expect(await finalizedHeaderOf(boundedSessionId)).toEqual({
          isFinalized: true,
          visitorId: "visitor-of-the-bounded-read",
          startedAt: headerStart.getTime(),
        });

        /*
         * Its plan reads the session's own day: the two parts its header
         * and its finalized row were written in, a granule each. The same
         * read without the bound reads every day the application has: the
         * twenty days' parts and the session's two, as the table holds
         * them.
         */
        expect(await partsOfTheApplication()).toBe(DAYS_OF_OTHER_SESSIONS + 2);

        const bounded: {
          parts: [number, number];
          granules: [number, number];
        } = await plannedRead(headerReads[0]!);
        const unbounded: {
          parts: [number, number];
          granules: [number, number];
        } = await plannedRead(
          buildProvisionalHeaderStatement({
            databaseName: database,
            projectId: projectId,
            rumApplicationId: application,
            sessionId: boundedSessionId,
          }),
        );

        expect(unbounded.parts[0]).toBe(DAYS_OF_OTHER_SESSIONS + 2);
        expect(unbounded.granules[0]).toBe(DAYS_OF_OTHER_SESSIONS + 2);
        expect(bounded.parts[0]).toBe(2);
        expect(bounded.granules[0]).toBe(2);
      } finally {
        await client.command({ query: `SYSTEM START MERGES ${table}` });
      }
    });

    test("a header no chunk vouches for is still found, across the retention", async () => {
      const farSessionId: string = "8b7c92a3b4c5d6e7f8091a2b3c4d5e6f";
      // Further from its chunks than the longest a session records.
      const headerStart: Date = new Date(
        sessionStart.getTime() - 5 * 60 * 60 * 1000,
      );

      const headerReads: Array<Statement> = await finalizeWithHeaderAt({
        sessionId: farSessionId,
        headerStart: headerStart,
        visitorId: "visitor-outside-the-bound",
      });

      // The bounded read finds nothing, so the whole retention is read.
      expect(
        headerReads.map((statement: Statement): boolean => {
          return statement.query.includes("AND startTime >=");
        }),
      ).toEqual([true, false]);
      expect(await finalizedHeaderOf(farSessionId)).toEqual({
        isFinalized: true,
        visitorId: "visitor-outside-the-bound",
        startedAt: headerStart.getTime(),
      });
    });

    test("a chunk that ends hours before the last instant DateTime64(9) holds still finalizes, in one read", async () => {
      const farEndSessionId: string = "9c8da3b4c5d6e7f8091a2b3c4d5e6f70";
      const headerStart: Date = new Date(
        sessionStart.getTime() + 7 * 60 * 1000,
      );
      /*
       * Ingest dates a chunk's end at its start plus the offset the
       * recorder sent, and stores it as long as DateTime64(9) holds it
       * (the offset's own Int32 column wraps without a word). An hour
       * short of 2262-04-11 23:47:16, the bound's margin would carry the
       * read past it, and ClickHouse refuses that query parameter.
       */
      const headerReads: Array<Statement> = await finalizeWithHeaderAt({
        sessionId: farEndSessionId,
        headerStart: headerStart,
        visitorId: "visitor-of-the-far-end",
        lastChunkEnd: new Date(Date.UTC(2262, 3, 11, 22, 47, 16)),
      });

      expect(headerReads).toHaveLength(1);
      expect(headerReads[0]!.query).toContain("AND startTime >=");
      expect(await finalizedHeaderOf(farEndSessionId)).toEqual({
        isFinalized: true,
        visitorId: "visitor-of-the-far-end",
        startedAt: headerStart.getTime(),
      });
    });
  });

  test("a session nobody identified finalizes anonymous, with empty maps", async () => {
    const anonymousSessionId: string = "4c3d5e6f708192a3b4c5d6e7f8091a2b";

    await RumSessionChunkService.insertJsonRows(
      [
        {
          ...chunkRow({
            tabId: "tab-a",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 10,
            errorCount: 0,
            hasFullSnapshot: true,
            isFinal: true,
            url: "https://app.example.com/login",
          }),
          sessionId: anonymousSessionId,
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    await RumSessionService.insertJsonRows(
      [
        { ...provisionalHeaderRow(), sessionId: anonymousSessionId },
        {
          ...provisionalHeaderRow(),
          sessionId: anonymousSessionId,
          version: String(sessionStart.getTime() + 1),
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const outcome: FinalizeSessionOutcome = await finalizeSession({
      projectId: projectId,
      sessionId: anonymousSessionId,
      databaseName: database,
      correlation: { traceIds: [], exceptionFingerprints: [] },
    });

    expect(outcome).toBe("written");

    const headers: Array<JSONObject> = await readRows(
      SQL`
        SELECT isFinalized, identifiedUserKey, identifiedUserLabel,
          identifiedUserTraits, tags
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE sessionId = ${{ type: TableColumnType.Text, value: anonymousSessionId }}
        ORDER BY version DESC
        LIMIT 1`,
    );

    expect(headers).toHaveLength(1);
    expect(headers[0]!["isFinalized"]).toBe(true);
    expect(headers[0]!["identifiedUserKey"]).toBe("");
    expect(headers[0]!["identifiedUserLabel"]).toBe("");
    expect(headers[0]!["identifiedUserTraits"]).toEqual({});
    expect(headers[0]!["tags"]).toEqual({});
  });

  /*
   * #4207 from a React Native app still on an older recorder: used for 15
   * seconds, put in the background, and brought back two hours later - when
   * that recorder sealed the session with a final chunk holding only its
   * rotation marker. Not empty, so hasFootage in the inner query is what
   * has to recognise it, on the raw recorderKind (the outer SELECT aliases
   * it), and the header must say 15 seconds, not two hours.
   */
  test("an older React Native recorder's marker sent when the app came back does not stretch the session", async () => {
    const appSessionId: string = "5d4e6f708192a3b4c5d6e7f8091a2b3c";
    const markerOffsetMs: number = CHUNK_DURATION_MS + 2 * 60 * 60 * 1000;
    const markerAt: string = OneUptimeDate.toClickhouseDateTime64(
      new Date(sessionStart.getTime() + markerOffsetMs),
    );

    await RumSessionChunkService.insertJsonRows(
      [
        {
          ...chunkRow({
            tabId: "app-launch",
            chunkIndex: 0,
            version: 1000,
            startOffsetMs: 0,
            eventCount: 3,
            errorCount: 0,
            hasFullSnapshot: true,
          }),
          sessionId: appSessionId,
          recorderKind: "rn-view-tree",
        },
        {
          ...chunkRow({
            tabId: "app-launch",
            chunkIndex: 1,
            version: 1000,
            startOffsetMs: markerOffsetMs,
            eventCount: 1,
            errorCount: 0,
            isFinal: true,
          }),
          sessionId: appSessionId,
          recorderKind: "rn-view-tree",
          chunkEndOffsetMs: markerOffsetMs,
          chunkEndTime: markerAt,
        },
      ],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    await RumSessionService.insertJsonRows(
      [{ ...provisionalHeaderRow(), sessionId: appSessionId }],
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const tabs: Array<TabChunkAggregate> = (
      await readRows(
        buildTabAggregateStatement({
          databaseName: database,
          projectId: projectId,
          sessionId: appSessionId,
        }),
      )
    ).map(parseTabAggregateRow);

    expect(tabs).toHaveLength(1);

    const tab: TabChunkAggregate = tabs[0]!;

    expect(tab.recorderKind).toBe("rn-view-tree");
    expect(tab.lastChunkEndUnixMs).toBe(
      sessionStart.getTime() + CHUNK_DURATION_MS,
    );

    /* The marker still ends the tab, at its own time. */
    expect(tab.hasFinalChunk).toBe(true);
    expect(tab.finalChunkEndUnixMs).toBe(
      sessionStart.getTime() + markerOffsetMs,
    );
    expect(hasTabRecordingEnded(tab)).toBe(true);

    const outcome: FinalizeSessionOutcome = await finalizeSession({
      projectId: projectId,
      sessionId: appSessionId,
      databaseName: database,
      correlation: { traceIds: [], exceptionFingerprints: [] },
    });

    expect(outcome).toBe("written");

    const headers: Array<JSONObject> = await readRows(
      SQL`
        SELECT isFinalized, durationMs, chunkCount, eventCount
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE sessionId = ${{ type: TableColumnType.Text, value: appSessionId }}
        ORDER BY version DESC
        LIMIT 1`,
    );

    expect(headers).toHaveLength(1);
    expect(headers[0]!["isFinalized"]).toBe(true);
    expect(Number(headers[0]!["durationMs"])).toBe(CHUNK_DURATION_MS);
    expect(Number(headers[0]!["chunkCount"])).toBe(2);
    expect(Number(headers[0]!["eventCount"])).toBe(4);
  });

  /*
   * #12250. The hourly sweep grouped every session of every project in its
   * 35-day window to find the few never finalized. It now groups only the
   * sessions with a provisional row there, named by session, not by start.
   */
  describe("the never-finalized sweep groups only its candidates (#12250)", () => {
    /*
     * The sweep's read before #12250, as the yardstick. Its session id is
     * named as the sweep's is now; the expression is the same.
     */
    function sweepBefore12250(data: {
      databaseName: string;
      nowUnixMs: number;
    }): Statement {
      return SQL`
        SELECT
          toString(projectId) AS projectId,
          toString(rumApplicationId) AS rumApplicationId,
          sessionId AS sweptSessionId,
          toUnixTimestamp64Milli(max(startTime)) AS startTimeUnixMs
        FROM ${data.databaseName}.${AnalyticsTableName.RumSession}
        WHERE startTime >= ${{
          type: TableColumnType.DateTime64,
          value: new Date(data.nowUnixMs - SWEEP_LOOKBACK_MS),
        }}
          AND startTime < ${{
            type: TableColumnType.DateTime64,
            value: new Date(data.nowUnixMs - SWEEP_MIN_SESSION_AGE_MS),
          }}
          AND retentionDate >= now()
        GROUP BY projectId, rumApplicationId, sessionId
        HAVING argMax(toUInt8(isFinalized), version) = 0
        ORDER BY max(startTime) DESC
        LIMIT 500`;
    }

    async function sweptSessionIds(
      statement: Statement,
    ): Promise<Array<string>> {
      return (await readRows(statement)).map((row: JSONObject): string => {
        return String(row["sweptSessionId"]);
      });
    }

    async function insertVersions(
      versions: Array<{
        sessionId: string;
        startedAt: Date;
        version: number;
        isFinalized: boolean;
      }>,
    ): Promise<void> {
      await RumSessionService.insertJsonRows(
        versions.map(
          (version: {
            sessionId: string;
            startedAt: Date;
            version: number;
            isFinalized: boolean;
          }): JSONObject => {
            return {
              ...provisionalHeaderRow(),
              _id: ObjectID.generateTimeOrdered().toString(),
              sessionId: version.sessionId,
              startTime: OneUptimeDate.toClickhouseDateTime64(
                version.startedAt,
              ),
              clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(
                version.startedAt,
              ),
              version: String(version.version),
              isFinalized: version.isFinalized,
            };
          },
        ),
        { clickhouseSettings: { wait_for_async_insert: 1 } },
      );
    }

    test("a session finalized at its earliest start, whose provisional row at a later start was never replaced, is not swept", async () => {
      const movedSessionId: string = "b2c3d4e5f60718293a4b5c6d7e8f9012";
      const neverFinalizedSessionId: string =
        "c3d4e5f60718293a4b5c6d7e8f90123a";

      /*
       * What a merge leaves of #12524's session: the finalized row
       * replaced the provisional row at the earliest start, and the
       * provisional row a later upload wrote at a later start stays,
       * because its sort key differs.
       */
      await insertVersions([
        {
          sessionId: movedSessionId,
          startedAt: new Date(sessionStart.getTime() + 55 * 60 * 1000),
          version: 1500,
          isFinalized: false,
        },
        {
          sessionId: movedSessionId,
          startedAt: new Date(sessionStart.getTime() + 5 * 60 * 1000),
          version: 2000,
          isFinalized: true,
        },
        {
          sessionId: neverFinalizedSessionId,
          startedAt: new Date(sessionStart.getTime() + 5 * 60 * 1000),
          version: 1000,
          isFinalized: false,
        },
      ]);

      const nowUnixMs: number = Date.now();
      const swept: Array<string> = await sweptSessionIds(
        buildNeverFinalizedStatement({
          databaseName: database,
          nowUnixMs: nowUnixMs,
          limit: 500,
        }),
      );

      expect(swept).toContain(neverFinalizedSessionId);
      expect(swept).not.toContain(movedSessionId);

      /*
       * Named by its start, as the issue first proposed, the pre-filter
       * hands the re-check the provisional row alone, and the session is
       * re-finalized every hour.
       */
      const byStart: Statement = SQL`
        SELECT sessionId AS sweptSessionId
        FROM ${database}.${AnalyticsTableName.RumSession}
        WHERE (projectId, rumApplicationId, startTime, sessionId) GLOBAL IN (
          SELECT projectId, rumApplicationId, startTime, sessionId
          FROM ${database}.${AnalyticsTableName.RumSession}
          WHERE isFinalized = false
        )
        GROUP BY projectId, rumApplicationId, sessionId
        HAVING argMax(toUInt8(isFinalized), version) = 0`;

      expect(await sweptSessionIds(byStart)).toContain(movedSessionId);
    });

    test("a finalized row just below the window's floor still keeps its session from being swept", async () => {
      const straddlingSessionId: string = "d4e5f60718293a4b5c6d7e8f90123a4b";
      const nowUnixMs: number = Date.now();
      const floorUnixMs: number = nowUnixMs - SWEEP_LOOKBACK_MS;

      await insertVersions([
        {
          sessionId: straddlingSessionId,
          startedAt: new Date(floorUnixMs + 60 * 60 * 1000),
          version: 1500,
          isFinalized: false,
        },
        {
          sessionId: straddlingSessionId,
          startedAt: new Date(floorUnixMs - 60 * 60 * 1000),
          version: 2000,
          isFinalized: true,
        },
      ]);

      expect(
        await sweptSessionIds(
          buildNeverFinalizedStatement({
            databaseName: database,
            nowUnixMs: nowUnixMs,
            limit: 500,
          }),
        ),
      ).not.toContain(straddlingSessionId);

      // The read before #12250 stopped at the floor, and swept it.
      expect(
        await sweptSessionIds(
          sweepBefore12250({ databaseName: database, nowUnixMs: nowUnixMs }),
        ),
      ).toContain(straddlingSessionId);
    });

    test("among many finalized sessions, it returns the same never-finalized ones as before, holding a fraction of the memory", async () => {
      /*
       * A database of its own, so the sessions the other tests leave are
       * not in the comparison, and these are not in theirs.
       */
      const scaleDatabase: string = `${database}_sweep`;
      const FINALIZED_SESSIONS: number = 200000;
      const NEVER_FINALIZED_SESSIONS: number = 100;
      const nowUnixMs: number = Date.now();

      await client.command({ query: `CREATE DATABASE ${scaleDatabase}` });

      try {
        await createTable(
          client,
          clickhouse,
          RumSession as unknown as { new (): AnalyticsBaseModel },
          scaleDatabase,
        );

        /*
         * Fifty projects of three applications each, their sessions a
         * minute apart over the thirty days before the sweep's cutoff: the
         * finalized ones as a merge leaves them, one row each, and the
         * never-finalized ones spread among them.
         */
        for (const group of [
          { prefix: "aa", count: FINALIZED_SESSIONS, isFinalized: true },
          { prefix: "ff", count: NEVER_FINALIZED_SESSIONS, isFinalized: false },
        ]) {
          await client.command({
            query: `
              INSERT INTO ${scaleDatabase}.${AnalyticsTableName.RumSession}
                (projectId, rumApplicationId, sessionId, startTime, version, isFinalized, retentionDate)
              SELECT
                concat('6600000000000000000000', leftPad(toString(number % 50), 2, '0')),
                concat('66000000000000000000', leftPad(toString(number % 150), 4, '0')),
                concat({prefix:String}, substring(lower(hex(MD5(toString(number)))), 3)),
                {newest:DateTime64(9)} - toIntervalMinute((number * 431) % 43200),
                {version:UInt64},
                {isFinalized:Bool},
                now() + toIntervalDay(60)
              FROM numbers({count:UInt32})`,
            query_params: {
              prefix: group.prefix,
              newest: OneUptimeDate.toClickhouseDateTime64(
                new Date(nowUnixMs - SWEEP_MIN_SESSION_AGE_MS - 60 * 60 * 1000),
              ),
              version: group.isFinalized ? 2000 : 1000,
              isFinalized: group.isFinalized,
              count: group.count,
            },
          });
        }

        // Each read, under a query id of its own to find it in the log by.
        const run: (
          statement: Statement,
          queryId: string,
        ) => Promise<Array<string>> = async (
          statement: Statement,
          queryId: string,
        ): Promise<Array<string>> => {
          const result: { json: () => Promise<Array<JSONObject>> } =
            await client.query({
              query: statement.query,
              query_params: statement.query_params,
              query_id: queryId,
              format: "JSONEachRow",
            });

          return (await result.json())
            .map((row: JSONObject): string => {
              return String(row["sweptSessionId"]);
            })
            .sort();
        };

        const runId: string = ObjectID.generateTimeOrdered().toString();
        const before: Array<string> = await run(
          sweepBefore12250({
            databaseName: scaleDatabase,
            nowUnixMs: nowUnixMs,
          }),
          `sweep-before-${runId}`,
        );
        const after: Array<string> = await run(
          buildNeverFinalizedStatement({
            databaseName: scaleDatabase,
            nowUnixMs: nowUnixMs,
            limit: 500,
          }),
          `sweep-after-${runId}`,
        );

        expect(after).toHaveLength(NEVER_FINALIZED_SESSIONS);
        expect(after).toEqual(before);
        expect(
          after.every((id: string): boolean => {
            return id.startsWith("ff");
          }),
        ).toBe(true);

        await client.command({ query: "SYSTEM FLUSH LOGS" });

        const peaks: Array<JSONObject> = await (
          await client.query({
            query: `
              SELECT query_id AS queryId, memory_usage AS peak
              FROM system.query_log
              WHERE query_id IN ({ids:Array(String)}) AND type = 'QueryFinish'`,
            query_params: {
              ids: [`sweep-before-${runId}`, `sweep-after-${runId}`],
            },
            format: "JSONEachRow",
          })
        ).json();
        const peakOf: (queryId: string) => number = (
          queryId: string,
        ): number => {
          return Number(
            peaks.find((row: JSONObject): boolean => {
              return row["queryId"] === queryId;
            })?.["peak"],
          );
        };

        const peakBefore: number = peakOf(`sweep-before-${runId}`);
        const peakAfter: number = peakOf(`sweep-after-${runId}`);

        /*
         * The read before held a group for each of the 200,000 sessions.
         * The pre-filter's groups are the hundred candidates, and its scan
         * holds four threads' blocks of 8,192 rows.
         */
        expect(peakBefore).toBeGreaterThan(0);
        expect(peakAfter).toBeGreaterThan(0);
        expect(peakAfter * 5).toBeLessThan(peakBefore);
      } finally {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${scaleDatabase}`,
        });
      }
    });
  });
});

/*
 * The suite above is opt-in, and an opt-in regression guard that silently
 * stops opting in guards nothing. The App Test workflow starts a ClickHouse
 * service for it, so a missing URL there is a broken pipeline, not a skip.
 */
describe("Rum:FinalizeSessions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
