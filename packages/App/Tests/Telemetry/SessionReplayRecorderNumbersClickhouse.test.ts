import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
// The spy type of the jest imported above.
import type { SpyInstance } from "jest-mock";
import zlib from "zlib";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import RumSessionChunk from "Common/Models/AnalyticsModels/RumSessionChunk";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import RumSessionChunkService from "Common/Server/Services/RumSessionChunkService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import fanInWriter, {
  FanInInsertTarget,
  FanInSubmitResult,
  FanInWriterOptions,
  readFanInWriterOptionsFromEnv,
  TelemetryFanInWriter,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  SESSION_REPLAY_SCHEMA_VERSION,
  SESSION_REPLAY_WIRE_VERSION,
  SessionReplayChunkEnvelope,
} from "Common/Types/Rum/SessionReplay";
import SessionReplayCaptureTrigger from "Common/Types/Rum/SessionReplayCaptureTrigger";
import SessionReplayConsentMode from "Common/Types/Rum/SessionReplayConsentMode";
import { readSessionReplayFrustrationSignalsConfig } from "Common/Types/Rum/SessionReplayFrustrationSignals";
import SessionReplayMaskingMode from "Common/Types/Rum/SessionReplayMaskingMode";
import SessionReplayTriggerReason from "Common/Types/Rum/SessionReplayTriggerReason";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(),
  };
});

// An instance that offers replay, as SessionReplayIngestService.test.ts runs.
jest.mock("../../FeatureSet/Telemetry/Config", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Telemetry/Config",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    SESSION_REPLAY_INGEST_ENABLED: true,
    SESSION_REPLAY_ENABLED_BY_DEFAULT: true,
  };
});

/*
 * A connected Redis, in memory: the session-start and header-carry memos
 * are read back by the code under test.
 */
const redisStrings: Map<string, string> = new Map<string, string>();

jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return {
          zadd: jest.fn(),
          expire: jest.fn(),
          sadd: jest.fn(),
          decrby: jest.fn(),
          get: (key: string): Promise<string | null> => {
            return Promise.resolve(redisStrings.get(key) ?? null);
          },
          set: (
            key: string,
            value: string,
            _expiryToken?: string,
            _seconds?: number,
            nxToken?: string,
          ): Promise<"OK" | null> => {
            if (nxToken === "NX" && redisStrings.has(key)) {
              return Promise.resolve(null);
            }

            redisStrings.set(key, value);
            return Promise.resolve("OK");
          },
          pipeline: (): unknown => {
            const ops: Array<() => [Error | null, unknown]> = [];
            const pipe: Record<string, unknown> = {
              set: (key: string, value: string): unknown => {
                ops.push((): [Error | null, unknown] => {
                  redisStrings.set(key, value);
                  return [null, "OK"];
                });
                return pipe;
              },
              exec: (): Promise<Array<[Error | null, unknown]>> => {
                return Promise.resolve(
                  ops.map((op: () => [Error | null, unknown]) => {
                    return op();
                  }),
                );
              },
            };
            return pipe;
          },
        };
      },
      isConnected: (): boolean => {
        return true;
      },
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplaySignalMetrics", () => {
  return {
    __esModule: true,
    default: { countChunk: jest.fn() },
  };
});

jest.mock("Common/Server/Services/RumApplicationService", () => {
  return {
    __esModule: true,
    default: {
      markSessionReplayChunkReceived: jest.fn(),
    },
  };
});

jest.mock(
  "Common/Server/Utils/SessionReplay/SessionReplayHealthCounters",
  () => {
    return {
      __esModule: true,
      default: {
        recordRefusal: jest.fn(),
        recordDrop: jest.fn(),
        readRefusalsLast24h: jest.fn(),
        readDropsLast24h: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Utils/SessionReplay/SessionReplayGateCache", () => {
  const getPolicy: ReturnType<typeof jest.fn> = jest.fn();

  return {
    __esModule: true,
    default: {
      getPolicy: getPolicy,
      resolvePolicy: jest.fn(async (data: unknown): Promise<unknown> => {
        const policy: unknown = await getPolicy(data);

        return {
          policy: policy,
          refusal: policy ? null : "application-not-enabled",
        };
      }),
      isOriginAllowed: jest.fn().mockReturnValue(true),
      markProjectDisabled: jest.fn(),
      clearCache: jest.fn(),
    },
    SessionReplayPolicyRefusal: {
      ProjectNotAllowed: "project-not-allowed",
      ApplicationNotEnabled: "application-not-enabled",
      ApplicationUnknown: "application-unknown",
      ProjectKilled: "project-killed",
      IdentifierMissing: "app-identifier-missing",
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/SessionReplayScrubService",
  () => {
    type ActualScrubService = {
      default: {
        scrubTags: (data: unknown) => Record<string, string>;
      };
    };
    const actual: ActualScrubService = jest.requireActual(
      "../../FeatureSet/Telemetry/Services/SessionReplayScrubService",
    ) as ActualScrubService;

    return {
      __esModule: true,
      default: {
        loadRules: jest.fn(),
        scrubEvents: jest.fn(),
        scrubTags: jest.fn((data: unknown) => {
          return actual.default.scrubTags(data);
        }),
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayChunkStore", () => {
  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/SessionReplayRateLimiter", () => {
  return {
    __esModule: true,
    default: {
      consumeChunk: jest.fn(),
      getBytesUsedToday: jest.fn(),
    },
    SessionReplayLimitOutcome: {
      Allowed: "allowed",
      RateLimited: "rate-limited",
      BudgetExhausted: "budget-exhausted",
      CounterUnavailable: "counter-unavailable",
    },
    SessionReplayLimit: {
      ChunkRate: "chunk-rate",
      DailyBytes: "daily-bytes",
      MonthlyBytes: "monthly-bytes",
    },
  };
});

jest.mock(
  "Common/Server/Utils/SessionReplay/SessionReplayErasureTombstone",
  () => {
    class FakeErasureTombstoneUnavailableError extends Error {}

    return {
      __esModule: true,
      isSessionErased: jest.fn(),
      getErasedSessionsKey: (projectId: string): string => {
        return `replay:erased:${projectId}`;
      },
      ErasureTombstoneUnavailableError: FakeErasureTombstoneUnavailableError,
    };
  },
);

import { isSessionErased } from "Common/Server/Utils/SessionReplay/SessionReplayErasureTombstone";
import SessionReplayGateCache, {
  SessionReplayGatePolicy,
} from "Common/Server/Utils/SessionReplay/SessionReplayGateCache";
import SessionReplayHealthCounters from "Common/Server/Utils/SessionReplay/SessionReplayHealthCounters";
import RumApplicationService from "Common/Server/Services/RumApplicationService";
import SessionReplayScrubService from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import SessionReplayIngestService from "../../FeatureSet/Telemetry/Services/SessionReplayIngestService";
import { SessionReplayIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";

/*
 * ------------------------------------------------------------------
 * A RECORDER'S NUMBERS, STORED BY A REAL CLICKHOUSE (#12594).
 *
 * The ingest stored whatever chunk offset and count a recorder sent. A
 * device clock that jumped placed a chunk centuries out, and a count past
 * what an Int32 holds was written as it came. Each made a row ClickHouse
 * refused, or stored as another number, and a refused row failed its
 * request's whole insert: the frames beside it were lost with it, retry
 * after retry. Here, through the ingest worker, the fan-in writer and
 * AnalyticsDatabaseService, into the RumSessionChunkV1 and RumSessionV1
 * columns:
 *
 *   - a chunk placed past where any session reaches is left out and
 *     counted, and the frames of its request are stored, the job done;
 *   - counts past an Int32, and a device clock or send stamp past what
 *     their columns hold, are stored held at the end of their column;
 *   - and the yardstick: the rows the ingest built from the same numbers
 *     before - ClickHouse refuses them (DECIMAL_OVERFLOW, an exponent in an
 *     integer, an unparseable time) or wraps the count, and a job holding
 *     one fails whole, though another job's rows in its insert are stored
 *     (the writer has inserted each job's rows on its own since #12220).
 *
 * Opt in against a disposable local server, credentials in the URL:
 *
 *   docker run -d --rm -p 18594:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18594 \
 *     npx jest Tests/Telemetry/SessionReplayRecorderNumbersClickhouse.test.ts
 *
 * The suite creates and drops only its own uniquely named database. The
 * App Test workflow provides the server, and the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `session_replay_numbers_${process.pid}_${Date.now()}`;

type MockedFn = ReturnType<typeof jest.fn>;

const getPolicyMock: MockedFn =
  SessionReplayGateCache.getPolicy as unknown as MockedFn;
const recordDropMock: MockedFn =
  SessionReplayHealthCounters.recordDrop as unknown as MockedFn;
const markChunkReceivedMock: MockedFn =
  RumApplicationService.markSessionReplayChunkReceived as unknown as MockedFn;
const loadRulesMock: MockedFn =
  SessionReplayScrubService.loadRules as unknown as MockedFn;
const scrubEventsMock: MockedFn =
  SessionReplayScrubService.scrubEvents as unknown as MockedFn;

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012594",
);
const RUM_APPLICATION_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012595",
);
// Another customer's project, whose chunks share the writer's inserts.
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012596",
);
const APP_IDENTIFIER: string = "checkout-web";

// 2027-01-15 08:00:00 UTC, and the chunks arrive a minute later.
const SESSION_START_UNIX_MS: number = 1_800_000_000_000;
const SERVER_RECEIVE_UNIX_MS: number = SESSION_START_UNIX_MS + 60_000;

const INT32_MAX: number = 2_147_483_647;

// A session's id: 32 hex, from a prefix.
function sessionIdOf(prefix: string): string {
  return prefix.padEnd(32, "0");
}

function buildPolicy(): SessionReplayGatePolicy {
  return {
    projectId: PROJECT_ID,
    rumApplicationId: RUM_APPLICATION_ID,
    isProjectAllowed: true,
    isAppEnabled: true,
    allowedOrigins: ["https://shop.example.com"],
    maskingMode: SessionReplayMaskingMode.MaskAllText,
    consentMode: SessionReplayConsentMode.NotRequired,
    captureTrigger: SessionReplayCaptureTrigger.OnErrorOrFrustration,
    samplePercentage: 100,
    maskSelectors: [],
    blockSelectors: [],
    recordCanvas: false,
    captureUserIdentity: false,
    captureGeo: true,
    retentionInDays: 7,
    monthlyBudgetInGB: null,
    ignoreErrorPatterns: [],
    tracePropagationOrigins: [],
    sameOriginTracePropagation: true,
    lcpBudgetMs: 0,
    longTaskBudgetMs: 0,
    slowRequestBudgetMs: 0,
    frustrationSignals: readSessionReplayFrustrationSignalsConfig(null),
    isProductAnalyticsEnabled: false,
    productAnalyticsUserPropertyKeys: [],
    pageRules: { recordOnly: [], neverRecord: [] },
    readableEventPropertyKeys: [],
    configEpoch: 1234,
  };
}

/*
 * A frame of a well-behaved recorder: sent as the chunk closed, so the
 * device waited for nothing.
 */
function buildEnvelope(
  overrides: Partial<SessionReplayChunkEnvelope>,
): SessionReplayChunkEnvelope {
  const chunkEndOffsetMs: number = overrides.chunkEndOffsetMs ?? 15_000;

  return {
    v: SESSION_REPLAY_WIRE_VERSION,
    appIdentifier: APP_IDENTIFIER,
    sessionId: sessionIdOf("0"),
    tabId: "b".repeat(16),
    chunkIndex: 0,
    sessionStartUnixMs: SESSION_START_UNIX_MS,
    clientSendUnixMs: SESSION_START_UNIX_MS + chunkEndOffsetMs,
    chunkStartOffsetMs: 0,
    chunkEndOffsetMs: chunkEndOffsetMs,
    eventCount: 42,
    hasFullSnapshot: true,
    isFinal: false,
    recorderKind: "dom",
    schemaVersion: SESSION_REPLAY_SCHEMA_VERSION,
    rrwebVersion: "2.1.0",
    recorderVersion: "1.0.0",
    maskingMode: SessionReplayMaskingMode.MaskAllText,
    consentState: "Granted",
    triggerReason: SessionReplayTriggerReason.Error,
    payloadEncoding: "gzip",
    payloadBytes: 0,
    url: "https://shop.example.com/checkout",
    signals: {
      errorCount: 2,
      rageClickCount: 1,
      deadClickCount: 0,
      errorClickCount: 1,
      refreshRageCount: 0,
      routeCount: 3,
    },
    fidelityNotices: [],
    droppedEvents: 0,
    flushFailures: 0,
    meta: {
      entryUrl: "https://shop.example.com/",
      browserName: "Chrome",
      browserVersion: "141",
      osName: "macOS",
      deviceType: "desktop",
      viewportWidth: 1440,
      viewportHeight: 900,
    },
    ...overrides,
  };
}

// A real wire body, so the route's parser and the worker's are exercised.
function buildBody(
  envelopes: Array<Partial<SessionReplayChunkEnvelope>>,
): Buffer {
  const parts: Array<Uint8Array> = [];

  for (const overrides of envelopes) {
    const payload: Buffer = zlib.gzipSync(
      new Uint8Array(
        Buffer.from(JSON.stringify([{ type: 2, timestamp: 1, data: {} }])),
      ),
    );

    const envelope: SessionReplayChunkEnvelope = buildEnvelope({
      ...overrides,
      payloadBytes: payload.length,
    });

    parts.push(new Uint8Array(Buffer.from(`${JSON.stringify(envelope)}\n`)));
    parts.push(new Uint8Array(payload));
  }

  return Buffer.concat(parts);
}

function jobOf(
  body: Buffer,
  projectId: ObjectID = PROJECT_ID,
): SessionReplayIngestJobData {
  return {
    projectId: projectId.toString(),
    appIdentifier: APP_IDENTIFIER,
    inlineBodyBase64: body.toString("base64"),
    serverReceiveUnixMs: SERVER_RECEIVE_UNIX_MS,
    samplePercentageAtCapture: 100,
    countryCode: "GB",
  };
}

// A ClickHouse refusal's code, or "stored".
async function outcomeOf(insert: Promise<unknown>): Promise<string> {
  try {
    await insert;
  } catch (error) {
    const cause: unknown =
      (error as { causeError?: unknown }).causeError ?? error;

    return String((cause as { code?: unknown }).code);
  }

  return "stored";
}

type AnyAnalyticsService = AnalyticsDatabaseService<AnalyticsBaseModel>;

interface ServiceConnection {
  service: AnyAnalyticsService;
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

integration(
  "a recorder's numbers, through the ingest, into a real ClickHouse (#12594)",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    const originals: Array<ServiceConnection> = [];
    let savedWriterOptions: Partial<FanInWriterOptions> | null = null;

    async function rowsOf(
      query: string,
      sessionId: string,
      projectId: ObjectID,
    ): Promise<Array<JSONObject>> {
      const result: { json: () => Promise<unknown> } = await client.query({
        query: query,
        query_params: {
          projectId: projectId.toString(),
          sessionId: sessionId,
        },
        format: "JSONEachRow",
      });

      return (await result.json()) as Array<JSONObject>;
    }

    async function chunksOf(
      sessionId: string,
      projectId: ObjectID = PROJECT_ID,
    ): Promise<Array<JSONObject>> {
      return rowsOf(
        `SELECT chunkIndex, chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, sessionStartTime, retentionDate, eventCount, errorCount, routeCount, clickCount FROM ${database}.RumSessionChunkV1 WHERE projectId = {projectId:String} AND sessionId = {sessionId:String} ORDER BY chunkIndex`,
        sessionId,
        projectId,
      );
    }

    async function headersOf(
      sessionId: string,
      projectId: ObjectID = PROJECT_ID,
    ): Promise<Array<JSONObject>> {
      return rowsOf(
        `SELECT startTime, endTime, clientReportedStartTime, clockSkewMs, viewportWidth, viewportHeight, errorCount, rageClickCount FROM ${database}.RumSessionV1 WHERE projectId = {projectId:String} AND sessionId = {sessionId:String}`,
        sessionId,
        projectId,
      );
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      const config: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 120000,
      };

      clickhouse = new ClickhouseDatabase(config);
      // connect() creates the database before opening the pool on it.
      client = await clickhouse.connect(config);

      // The product's own columns and codecs, under a plain MergeTree.
      for (const modelType of [RumSessionChunk, RumSession] as Array<{
        new (): AnalyticsBaseModel;
      }>) {
        const model: AnalyticsBaseModel = new modelType();
        const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
          modelType,
          database: clickhouse,
        }).toColumnsCreateStatement(model.tableColumns);

        await client.command({
          query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
          query_params: columns.query_params,
        });
      }

      // The ingest's own services, writing to this database.
      for (const service of [
        RumSessionChunkService,
        RumSessionService,
      ] as Array<AnyAnalyticsService>) {
        originals.push({
          service: service,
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

      /*
       * The worker's shared writer, inserting each job's rows as soon as
       * they wait, and acking once ClickHouse has them.
       */
      const fromEnv: FanInWriterOptions = readFanInWriterOptionsFromEnv();

      savedWriterOptions = {
        flushAtSubmissions: fromEnv.flushAtSubmissions,
        maxWaitMs: fromEnv.maxWaitMs,
        retryMaxAttempts: fromEnv.retryMaxAttempts,
        insertClickhouseSettings: fromEnv.insertClickhouseSettings,
      };

      fanInWriter.configure({
        flushAtSubmissions: 1,
        maxWaitMs: 50,
        retryMaxAttempts: 1,
        insertClickhouseSettings: {
          ...fromEnv.insertClickhouseSettings,
          wait_for_async_insert: 1,
        },
      });
    });

    beforeEach(() => {
      jest.clearAllMocks();
      redisStrings.clear();
      recordDropMock.mockResolvedValue(undefined as never);
      markChunkReceivedMock.mockResolvedValue(undefined as never);
      getPolicyMock.mockResolvedValue(buildPolicy() as never);
      loadRulesMock.mockResolvedValue([] as never);
      scrubEventsMock.mockResolvedValue({
        isComplete: true,
        nodesVisited: 3,
        stringsScrubbed: 0,
        skippedOversizedStrings: 0,
        skippedStructuralStrings: 0,
        truncatedAtDepth: false,
      } as never);
      (isSessionErased as jest.Mock).mockResolvedValue(false as never);
    });

    afterAll(async (): Promise<void> => {
      await fanInWriter.flushAll();

      if (savedWriterOptions) {
        fanInWriter.configure(savedWriterOptions);
      }

      for (const original of originals) {
        original.service.database = original.database;
        original.service.databaseClient = original.databaseClient;
        original.service.ingestDatabase = original.ingestDatabase;
        original.service.ingestDatabaseClient = original.ingestDatabaseClient;
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    test("a chunk placed past where any session reaches is left out and counted; the frames of its request, and another project's in the same insert, are stored", async () => {
      const sessionId: string = sessionIdOf("c1");
      const otherSessionId: string = sessionIdOf("c1b");
      const insertSpy: SpyInstance<
        typeof RumSessionChunkService.insertJsonRows
      > = jest.spyOn(RumSessionChunkService, "insertJsonRows");

      /*
       * Both jobs' rows in one insert per table: the writer inserts once
       * all four of their submissions (chunks and header, each) wait.
       */
      fanInWriter.configure({ flushAtSubmissions: 4, maxWaitMs: 60_000 });

      // Each chunk insert's rows, kept before the spy is restored (which clears them).
      let inserts: Array<Array<JSONObject>> = [];

      try {
        await expect(
          Promise.all([
            SessionReplayIngestService.processFromQueue(
              jobOf(
                buildBody([
                  { sessionId, chunkIndex: 0 },
                  // A clock that jumped 235 years while the page was open.
                  {
                    sessionId,
                    chunkIndex: 1,
                    chunkStartOffsetMs: 15_000,
                    chunkEndOffsetMs: 7_430_000_000_000,
                    clientSendUnixMs: SESSION_START_UNIX_MS + 30_000,
                  },
                  {
                    sessionId,
                    chunkIndex: 2,
                    chunkStartOffsetMs: 30_000,
                    chunkEndOffsetMs: 45_000,
                  },
                ]),
              ),
            ),
            SessionReplayIngestService.processFromQueue(
              jobOf(
                buildBody([{ sessionId: otherSessionId, chunkIndex: 0 }]),
                OTHER_PROJECT_ID,
              ),
            ),
          ]),
        ).resolves.toEqual([undefined, undefined]);
      } finally {
        fanInWriter.configure({ flushAtSubmissions: 1, maxWaitMs: 50 });
        inserts = insertSpy.mock.calls.map(
          (call: Array<unknown>): Array<JSONObject> => {
            return call[0] as Array<JSONObject>;
          },
        );
        insertSpy.mockRestore();
      }

      // One insert held both projects' chunks.
      expect(
        inserts.map((rows: Array<JSONObject>): Array<string> => {
          return rows.map((row: JSONObject): string => {
            return `${String(row["projectId"])}#${String(row["chunkIndex"])}`;
          });
        }),
      ).toEqual([
        expect.arrayContaining([
          `${PROJECT_ID.toString()}#0`,
          `${PROJECT_ID.toString()}#2`,
          `${OTHER_PROJECT_ID.toString()}#0`,
        ]),
      ]);

      expect(await chunksOf(otherSessionId, OTHER_PROJECT_ID)).toEqual([
        expect.objectContaining({
          chunkIndex: 0,
          chunkEndTime: "2027-01-15 08:00:15.000000000",
        }),
      ]);

      expect(await chunksOf(sessionId)).toEqual([
        {
          chunkIndex: 0,
          chunkStartOffsetMs: 0,
          chunkEndOffsetMs: 15000,
          chunkStartTime: "2027-01-15 08:00:00.000000000",
          chunkEndTime: "2027-01-15 08:00:15.000000000",
          sessionStartTime: "2027-01-15 08:00:00.000000000",
          retentionDate: "2027-01-22 08:00:00",
          eventCount: 42,
          errorCount: 2,
          routeCount: 3,
          clickCount: 0,
        },
        {
          chunkIndex: 2,
          chunkStartOffsetMs: 30000,
          chunkEndOffsetMs: 45000,
          chunkStartTime: "2027-01-15 08:00:30.000000000",
          chunkEndTime: "2027-01-15 08:00:45.000000000",
          sessionStartTime: "2027-01-15 08:00:00.000000000",
          retentionDate: "2027-01-22 08:00:00",
          eventCount: 42,
          errorCount: 2,
          routeCount: 3,
          clickCount: 0,
        },
      ]);

      // The header the first chunk wrote ends where that chunk did.
      expect(await headersOf(sessionId)).toEqual([
        expect.objectContaining({
          startTime: "2027-01-15 08:00:00.000000000",
          endTime: "2027-01-15 08:00:15.000000000",
        }),
      ]);

      expect(recordDropMock).toHaveBeenCalledTimes(1);
      expect(recordDropMock).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        appIdentifier: APP_IDENTIFIER,
        reason: "chunk-offset-out-of-bounds",
      });
    });

    test("counts past an Int32 are stored held at the most the column holds, never wrapped", async () => {
      const sessionId: string = sessionIdOf("c2");

      await expect(
        SessionReplayIngestService.processFromQueue(
          jobOf(
            buildBody([
              {
                sessionId,
                chunkIndex: 0,
                eventCount: 1e21,
                signals: {
                  errorCount: 2 ** 31,
                  rageClickCount: 1,
                  deadClickCount: 0,
                  errorClickCount: 0,
                  refreshRageCount: 0,
                  routeCount: 1e300,
                  clickCount: Number.MAX_SAFE_INTEGER,
                },
                meta: {
                  entryUrl: "https://shop.example.com/",
                  browserName: "Chrome",
                  browserVersion: "141",
                  osName: "macOS",
                  deviceType: "desktop",
                  viewportWidth: 1e300,
                  viewportHeight: 900,
                },
              },
            ]),
          ),
        ),
      ).resolves.toBeUndefined();

      expect(await chunksOf(sessionId)).toEqual([
        expect.objectContaining({
          chunkIndex: 0,
          eventCount: INT32_MAX,
          errorCount: INT32_MAX,
          routeCount: INT32_MAX,
          clickCount: INT32_MAX,
        }),
      ]);

      expect(await headersOf(sessionId)).toEqual([
        expect.objectContaining({
          viewportWidth: INT32_MAX,
          viewportHeight: 900,
          errorCount: INT32_MAX,
          rageClickCount: 1,
        }),
      ]);
    });

    test.each([
      ["2286", 1e13, "2262-04-11 23:47:16.000000000"],
      ["1653", -1e13, "1900-01-01 00:00:00.000000000"],
    ])(
      "a device clock reading the year %s, and a send stamp of 1e300, are stored held where their columns end",
      async (year: string, sessionStartUnixMs: number, expected: string) => {
        const sessionId: string = sessionIdOf(`c3${year}`);

        await expect(
          SessionReplayIngestService.processFromQueue(
            jobOf(
              buildBody([
                {
                  sessionId,
                  chunkIndex: 0,
                  sessionStartUnixMs,
                  clientSendUnixMs: 1e300,
                },
              ]),
            ),
          ),
        ).resolves.toBeUndefined();

        expect(await chunksOf(sessionId)).toHaveLength(1);
        expect(await headersOf(sessionId)).toEqual([
          expect.objectContaining({
            clientReportedStartTime: expected,
            clockSkewMs: Number.MAX_SAFE_INTEGER,
          }),
        ]);
      },
    );

    /*
     * The yardstick. The rows the ingest built from these numbers before
     * #12594, written as it wrote them: the rows it builds today of an
     * ordinary frame, with the values it put where the numbers went.
     */
    test("the rows the ingest built from the same numbers before: ClickHouse refuses them or wraps the count, and a job holding one fails whole", async () => {
      const sessionId: string = sessionIdOf("y1");
      const submitSpy: SpyInstance<typeof fanInWriter.submit> = jest.spyOn(
        fanInWriter,
        "submit",
      );

      await SessionReplayIngestService.processFromQueue(
        jobOf(buildBody([{ sessionId, chunkIndex: 0 }])),
      );

      function submittedTo(tableName: string): JSONObject {
        const call: Array<unknown> = submitSpy.mock.calls.find(
          (each: Array<unknown>): boolean => {
            return (each[0] as FanInInsertTarget).model.tableName === tableName;
          },
        ) as Array<unknown>;

        return (call[1] as Array<JSONObject>)[0]!;
      }

      const chunk: JSONObject = submittedTo("RumSessionChunkV1");
      const header: JSONObject = submittedTo("RumSessionV1");

      submitSpy.mockRestore();

      function chunkAs(
        chunkIndex: number,
        values: JSONObject,
        session: string = sessionId,
      ): JSONObject {
        return {
          ...chunk,
          _id: ObjectID.generateTimeOrdered().toString(),
          sessionId: session,
          chunkIndex: chunkIndex,
          ...values,
        };
      }

      // A chunk end 7.43e12 ms on: past 2262, what DateTime64(9) holds.
      const pastDateTime64: JSONObject = {
        chunkEndOffsetMs: 7_430_000_000_000,
        chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
          new Date(SESSION_START_UNIX_MS + 7_430_000_000_000),
        ),
      };

      expect(
        await outcomeOf(
          RumSessionChunkService.insertJsonRows([chunkAs(11, pastDateTime64)]),
        ),
      ).toBe("407");

      // A chunk end past what a Date holds at all: "Invalid date".
      expect(
        await outcomeOf(
          RumSessionChunkService.insertJsonRows([
            chunkAs(12, {
              chunkEndOffsetMs: 1e16,
              chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
                new Date(SESSION_START_UNIX_MS + 1e16),
              ),
            }),
          ]),
        ),
      ).toBe("41");

      // A count from 1e21 up: JSON writes it with an exponent.
      expect(
        await outcomeOf(
          RumSessionChunkService.insertJsonRows([
            chunkAs(13, { eventCount: 1e21 }),
          ]),
        ),
      ).toBe("27");

      // 2^31 is stored, as another number.
      expect(
        await outcomeOf(
          RumSessionChunkService.insertJsonRows([
            chunkAs(14, { errorCount: 2 ** 31 }),
          ]),
        ),
      ).toBe("stored");
      expect(
        (await chunksOf(sessionId)).find((row: JSONObject): boolean => {
          return row["chunkIndex"] === 14;
        })!["errorCount"],
      ).toBe(-2_147_483_648);

      // A device clock in 2286, kept as the client-reported start.
      expect(
        await outcomeOf(
          RumSessionService.insertJsonRows([
            {
              ...header,
              clientReportedStartTime: OneUptimeDate.toClickhouseDateTime64(
                new Date(1e13),
              ),
            },
          ]),
        ),
      ).toBe("407");

      // A send stamp of 1e300, kept as the clock skew.
      expect(
        await outcomeOf(
          RumSessionService.insertJsonRows([
            { ...header, clockSkewMs: Math.trunc(1e300).toString() },
          ]),
        ),
      ).toBe("27");

      /*
       * Through the writer, as the worker submits: a job's frames are one
       * submission, so the frame beside the refused one is not stored, and
       * the job fails, to be retried with the same row. Another project's
       * rows, in the same insert, are stored.
       */
      const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
        ...readFanInWriterOptionsFromEnv(),
        // The two jobs in one insert, as soon as both wait.
        flushAtSubmissions: 2,
        maxWaitMs: 60_000,
        retryMaxAttempts: 1,
        insertClickhouseSettings: {
          ...readFanInWriterOptionsFromEnv().insertClickhouseSettings,
          wait_for_async_insert: 1,
        },
      });
      const otherSessionId: string = sessionIdOf("y2");

      const refusedJob: FanInSubmitResult = await writer.submit(
        RumSessionChunkService,
        [chunkAs(20, {}), chunkAs(21, pastDateTime64)],
      );
      const otherJob: FanInSubmitResult = await writer.submit(
        RumSessionChunkService,
        [
          chunkAs(
            0,
            { projectId: OTHER_PROJECT_ID.toString() },
            otherSessionId,
          ),
        ],
      );

      expect(await outcomeOf(refusedJob.flushed)).toBe("407");
      expect(await outcomeOf(otherJob.flushed)).toBe("stored");

      await writer.flushAll();

      expect(
        (await chunksOf(sessionId)).map((row: JSONObject): unknown => {
          return row["chunkIndex"];
        }),
      ).toEqual([0, 14]);
      expect(await chunksOf(otherSessionId, OTHER_PROJECT_ID)).toHaveLength(1);
    });
  },
);

describe("Session replay recorder numbers ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
