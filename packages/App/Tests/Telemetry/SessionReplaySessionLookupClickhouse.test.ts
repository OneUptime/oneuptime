import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import RumSession, {
  RUM_SESSION_ID_INDEX_NAME,
} from "Common/Models/AnalyticsModels/RumSession";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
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
 * The identity read a replay's manifest makes, against a real ClickHouse
 * server (issue #12252).
 *
 * The manifest reads a session's header by its id, then, for a caller who
 * may see who the session was, its identity. The identity read used to
 * name the session by id alone, so ClickHouse probed the session-id bloom
 * index of every granule the application keeps, on every manifest call and
 * every 30 s live poll. It now reads a second either side of the header's
 * start. This suite shows on headers written the way the ingest and the
 * finalizer write them (merges stopped, so every version stays a row):
 *
 *   1. The answer is the one the read before #12252 gave, for every session,
 *      including sessions whose versions disagree on their start, one whose
 *      newest version names nobody, and an id another application shares.
 *   2. The header's start is the start of the newest version, the row the
 *      identity's argMax answers from. That is why the bound is exact.
 *   3. The read touches at most two granules of each part holding the
 *      session's day, against every granule the application has for the
 *      read before, and the same on the older analyzer.
 *
 * Granules are 64 rows (index_granularity = 64, adaptive granularity off),
 * so the background sessions span hundreds of them over 30 days.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server.
 * From packages/App:
 *
 *   docker run -d --rm --name session-lookup-ch -p 18125:8123 \
 *     -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Telemetry/SessionReplaySessionLookupClickhouse.test.ts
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

import RumSessionService from "Common/Server/Services/RumSessionService";
import AnalyticsDatabaseService, {
  ClickHouseSettings,
} from "Common/Server/Services/AnalyticsDatabaseService";
import SessionReplayReadService, {
  SESSION_IDENTITY_START_TOLERANCE_MS,
  SessionReplaySessionHeader,
  SessionReplaySessionIdentity,
} from "Common/Server/Utils/SessionReplay/SessionReplayReadService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `rum_session_lookup_test_${process.pid}_${Date.now()}`;

const GRANULE_ROWS: number = 64;
const BACKGROUND_SESSIONS: number = 20000;
const OTHER_APPLICATION_SESSIONS: number = 5000;

const projectId: ObjectID = new ObjectID("6700000000000000000000e1");
const APPLICATION: string = "6700000000000000000000e2";
const OTHER_APPLICATION: string = "6700000000000000000000e3";

const ORIGIN: string = "https://shop.example.com";
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// Whole seconds, so every start below is a whole millisecond as the ingest writes it.
const now: number = Math.floor(Date.now() / 1000) * 1000;
const backgroundStart: Date = new Date(now - 30 * DAY);

// The hand-written sessions start in the newest two hours; the background is older.
const recent: number = now - 2 * HOUR;

const inRetention: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 60),
).substring(0, 10);

// A hand-written session's id: 32 hex, from a prefix.
function sessionIdOf(prefix: string): string {
  return prefix.padEnd(32, "0");
}

const SESSIONS: {
  plain: string;
  movedLater: string;
  movedLaterFinalizedEarliest: string;
  newestNamesNobody: string;
} = {
  plain: sessionIdOf("a1"),
  movedLater: sessionIdOf("a2"),
  movedLaterFinalizedEarliest: sessionIdOf("a3"),
  newestNamesNobody: sessionIdOf("a4"),
};

interface HeaderVersion {
  sessionId: string;
  version: number;
  startTime: Date;
  label: string;
  traits?: Record<string, string>;
  rumApplicationId?: string;
  isFinalized?: boolean;
}

function headerRow(data: HeaderVersion): JSONObject {
  const applicationId: string = data.rumApplicationId || APPLICATION;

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
      new Date(data.startTime.getTime() + 60000),
    ),
    sessionId: data.sessionId,
    version: String(data.version),
    isFinalized: data.isFinalized ?? false,
    sealedReason: data.isFinalized ? "idle" : "",
    durationMs: data.isFinalized ? "60000" : "0",
    chunkCount: data.isFinalized ? 2 : 0,
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    entryUrl: `${ORIGIN}/`,
    exitUrl: `${ORIGIN}/`,
    routes: [`${ORIGIN}/`],
    deviceType: "desktop",
    browserName: "Chrome",
    osName: "macOS",
    countryCode: "DK",
    identifiedUserKey: data.label ? `key-${data.label}` : "",
    identifiedUserLabel: data.label,
    identifiedUserTraits: data.traits ?? {},
    retentionDate: inRetention,
  };
}

const HEADERS: Array<HeaderVersion> = [
  // A provisional header, then the finalized one, at one start.
  {
    sessionId: SESSIONS.plain,
    version: 1000,
    startTime: new Date(recent + 10 * MINUTE),
    label: "",
  },
  {
    sessionId: SESSIONS.plain,
    version: 2000,
    startTime: new Date(recent + 10 * MINUTE),
    label: "Ada Lovelace",
    traits: { plan: "pro", seats: "4" },
    isFinalized: true,
  },
  /*
   * The ingest's start memo was out of reach, and the newest version starts
   * 50 minutes after the older one: what a session still recording can have.
   */
  {
    sessionId: SESSIONS.movedLater,
    version: 1000,
    startTime: new Date(recent + 5 * MINUTE),
    label: "old label",
    traits: { plan: "free" },
  },
  {
    sessionId: SESSIONS.movedLater,
    version: 2000,
    startTime: new Date(recent + 55 * MINUTE),
    label: "new label",
    traits: { plan: "team" },
  },
  /*
   * The same id under another application, at the very start its newest
   * version has: the read is pinned to the application it was authorized
   * against, and must not find this one.
   */
  {
    sessionId: SESSIONS.movedLater,
    version: 3000,
    startTime: new Date(recent + 55 * MINUTE),
    label: "intruder",
    rumApplicationId: OTHER_APPLICATION,
  },
  // Finalized since #12524: at the earliest start any version has.
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 1000,
    startTime: new Date(recent + 5 * MINUTE),
    label: "first",
  },
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 1500,
    startTime: new Date(recent + 55 * MINUTE),
    label: "second",
  },
  {
    sessionId: SESSIONS.movedLaterFinalizedEarliest,
    version: 2000,
    startTime: new Date(recent + 5 * MINUTE),
    label: "third",
    traits: { plan: "enterprise" },
    isFinalized: true,
  },
  /*
   * Its newest version names nobody, at another start than the version that
   * did. The read answers what the newest version says, as before.
   */
  {
    sessionId: SESSIONS.newestNamesNobody,
    version: 1000,
    startTime: new Date(recent + 20 * MINUTE),
    label: "Grace Hopper",
    traits: { plan: "pro" },
  },
  {
    sessionId: SESSIONS.newestNamesNobody,
    version: 2000,
    startTime: new Date(recent + 21 * MINUTE),
    label: "",
  },
];

/*
 * Background sessions over the 30 days before the hand-written ones, each a
 * provisional and a finalized header at one start, every one identified.
 */
function backgroundInsert(
  table: string,
  applicationId: string,
  sessions: number,
  idPrefix: string,
): string {
  return `INSERT INTO ${table} (projectId, rumApplicationId, primaryEntityId, primaryEntityType, startTime, clientReportedStartTime, endTime, sessionId, version, isFinalized, sealedReason, durationMs, chunkCount, triggerReason, samplePercentageAtCapture, entryUrl, exitUrl, routes, browserName, osName, deviceType, countryCode, identifiedUserKey, identifiedUserLabel, identifiedUserTraits, retentionDate, _id, createdAt)
    SELECT
      '${projectId.toString()}',
      '${applicationId}',
      '${applicationId}',
      'RealUserMonitor',
      toDateTime64('${OneUptimeDate.toClickhouseDateTime64(backgroundStart)}', 9) + toIntervalMillisecond(intDiv(n * ${30 * DAY - 3 * HOUR}, ${sessions})) AS rowStart,
      rowStart,
      rowStart + toIntervalSecond(60 + n % 600),
      lower(hex(MD5(concat('${idPrefix}', toString(n))))),
      [1000, 2000][v + 1],
      v = 1,
      if(v = 1, 'idle', ''),
      if(v = 1, toInt128(60000), toInt128(0)),
      if(v = 1, 2, 0),
      'sampled',
      100,
      '${ORIGIN}/',
      '${ORIGIN}/',
      ['${ORIGIN}/'],
      'Chrome',
      'macOS',
      'desktop',
      'DK',
      concat('key-', toString(n)),
      concat('user-', toString(n)),
      map('plan', ['free', 'pro', 'team'][1 + n % 3]),
      toDate('${inRetention}'),
      lower(hex(MD5(concat('${idPrefix}row-', toString(n), '-', toString(v))))),
      now()
    FROM (
      SELECT number AS n, arrayJoin([0, 1]) AS v FROM numbers(${sessions})
    )
    SETTINGS optimize_on_insert = 0`;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  table: string,
): Promise<void> {
  const model: AnalyticsBaseModel = new RumSession();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: RumSession,
      database: clickhouse,
    });

  // The model's columns and its skip indexes, the bloom filter of sessionId among them.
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

type AnyAnalyticsService = AnalyticsDatabaseService<AnalyticsBaseModel>;

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

const service: AnyAnalyticsService =
  RumSessionService as unknown as AnyAnalyticsService;

function pointServiceAt(
  clickhouse: ClickhouseDatabase,
  client: ClickhouseClient,
): ServiceConnection {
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
}

function restoreService(original: ServiceConnection): void {
  Object.assign(service, original);
}

// What the index analysis selected, summed over every read of a statement.
interface IndexSelection {
  primaryKeyParts: number;
  primaryKeyGranules: number;
  // Granules the session-id bloom index had to be probed for.
  bloomProbedGranules: number;
}

function addIndexes(node: unknown, selection: IndexSelection): void {
  if (Array.isArray(node)) {
    for (const child of node) {
      addIndexes(child, selection);
    }

    return;
  }

  if (!node || typeof node !== "object") {
    return;
  }

  const record: Record<string, unknown> = node as Record<string, unknown>;

  if (Array.isArray(record["Indexes"])) {
    for (const index of record["Indexes"] as Array<Record<string, unknown>>) {
      if (index["Type"] === "PrimaryKey") {
        selection.primaryKeyParts += Number(index["Selected Parts"]);
        selection.primaryKeyGranules += Number(index["Selected Granules"]);
      }

      if (
        index["Type"] === "Skip" &&
        index["Name"] === RUM_SESSION_ID_INDEX_NAME
      ) {
        selection.bloomProbedGranules += Number(index["Initial Granules"]);
      }
    }
  }

  for (const value of Object.values(record)) {
    addIndexes(value, selection);
  }
}

integration("the identity read a manifest makes (#12252)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let options: ClickHouseClientConfigOptions;
  let original: ServiceConnection | undefined;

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

    const table: string = `${database}.RumSessionV1`;

    await createTable(client, clickhouse, table);
    await client.command({
      query: backgroundInsert(
        table,
        APPLICATION,
        BACKGROUND_SESSIONS,
        "background-",
      ),
    });
    await client.command({
      query: backgroundInsert(
        table,
        OTHER_APPLICATION,
        OTHER_APPLICATION_SESSIONS,
        "other-",
      ),
    });
    await client.insert({
      table: table,
      values: HEADERS.map(headerRow),
      format: "JSONEachRow",
      // Kept as written: a ReplacingMergeTree would fold one insert's versions.
      clickhouse_settings: { optimize_on_insert: 0 },
    });

    original = pointServiceAt(clickhouse, client);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      restoreService(original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  async function headerOf(
    sessionId: string,
  ): Promise<SessionReplaySessionHeader> {
    const header: SessionReplaySessionHeader | null =
      await SessionReplayReadService.getSessionHeader({
        projectId: projectId,
        sessionId: sessionId,
        rumApplicationId: new ObjectID(APPLICATION),
      });

    if (!header) {
      throw new Error(`No header for ${sessionId}`);
    }

    return header;
  }

  // The identity read as the manifest makes it, and the statement it ran.
  async function identityOf(header: SessionReplaySessionHeader): Promise<{
    identity: SessionReplaySessionIdentity;
    statement: Statement;
  }> {
    const reads: ReturnType<typeof jest.spyOn> = jest.spyOn(
      RumSessionService,
      "executeQuery",
    );

    try {
      const identity: SessionReplaySessionIdentity =
        await SessionReplayReadService.getSessionIdentity({
          projectId: projectId,
          rumApplicationId: new ObjectID(APPLICATION),
          sessionId: header.sessionId,
          startTime: header.startTime,
        });

      expect(reads).toHaveBeenCalledTimes(1);

      return {
        identity: identity,
        statement: (
          reads.mock.calls as Array<Array<unknown>>
        )[0]![0] as Statement,
      };
    } finally {
      reads.mockRestore();
    }
  }

  // The identity read before #12252: the session by its id alone.
  function identityBefore12252(sessionId: string): Statement {
    return {
      query: `SELECT argMax(identifiedUserLabel, version) AS aggIdentifiedUserLabel, argMax(identifiedUserTraits, version) AS aggIdentifiedUserTraits FROM ${database}.RumSessionV1 WHERE projectId = {projectId:String} AND rumApplicationId = {rumApplicationId:String} AND sessionId = {sessionId:String} AND retentionDate >= now() GROUP BY projectId, rumApplicationId, sessionId LIMIT 1`,
      query_params: {
        projectId: projectId.toString(),
        rumApplicationId: APPLICATION,
        sessionId: sessionId,
      },
    } as unknown as Statement;
  }

  async function answerBefore12252(
    sessionId: string,
  ): Promise<SessionReplaySessionIdentity> {
    const statement: Statement = identityBefore12252(sessionId);
    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
    });
    const [row] = (await result.json()) as Array<{
      aggIdentifiedUserLabel: string;
      aggIdentifiedUserTraits: Record<string, string>;
    }>;

    return {
      identifiedUserLabel: row ? row.aggIdentifiedUserLabel : "",
      identifiedUserTraits: row ? row.aggIdentifiedUserTraits : {},
    };
  }

  async function selectionOf(
    statement: Statement,
    settings?: ClickHouseSettings | undefined,
  ): Promise<IndexSelection> {
    const result: { json: () => Promise<unknown> } = (await client.query({
      query: `EXPLAIN json = 1, indexes = 1 ${statement.query}`,
      query_params: statement.query_params,
      format: "JSONEachRow",
      ...(settings ? { clickhouse_settings: settings } : {}),
    })) as never;
    const plans: Array<{ explain: string }> = (await result.json()) as Array<{
      explain: string;
    }>;
    const selection: IndexSelection = {
      primaryKeyParts: 0,
      primaryKeyGranules: 0,
      bloomProbedGranules: 0,
    };

    for (const plan of plans) {
      addIndexes(JSON.parse(plan.explain), selection);
    }

    return selection;
  }

  // The granules holding the application's rows, across every part and day.
  async function applicationGranules(): Promise<number> {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT uniqExact(_part, intDiv(_part_offset, ${GRANULE_ROWS})) AS granules, uniqExact(_partition_id) AS days FROM ${database}.RumSessionV1 WHERE rumApplicationId = {rumApplicationId:String}`,
      query_params: { rumApplicationId: APPLICATION },
      format: "JSONEachRow",
    });
    const [layout] = (await result.json()) as Array<{
      granules: string | number;
      days: string | number;
    }>;

    expect(Number(layout!.days)).toBeGreaterThanOrEqual(30);

    return Number(layout!.granules);
  }

  test("the header's start is where the newest version starts, the row the identity answers from", async () => {
    expect((await headerOf(SESSIONS.plain)).startTime.getTime()).toBe(
      recent + 10 * MINUTE,
    );
    expect((await headerOf(SESSIONS.movedLater)).startTime.getTime()).toBe(
      recent + 55 * MINUTE,
    );
    expect(
      (
        await headerOf(SESSIONS.movedLaterFinalizedEarliest)
      ).startTime.getTime(),
    ).toBe(recent + 5 * MINUTE);
    expect(
      (await headerOf(SESSIONS.newestNamesNobody)).startTime.getTime(),
    ).toBe(recent + 21 * MINUTE);
  });

  test("every session's identity is the one the read before #12252 gave", async () => {
    const expected: Record<string, SessionReplaySessionIdentity> = {
      [SESSIONS.plain]: {
        identifiedUserLabel: "Ada Lovelace",
        identifiedUserTraits: { plan: "pro", seats: "4" },
      },
      [SESSIONS.movedLater]: {
        identifiedUserLabel: "new label",
        identifiedUserTraits: { plan: "team" },
      },
      [SESSIONS.movedLaterFinalizedEarliest]: {
        identifiedUserLabel: "third",
        identifiedUserTraits: { plan: "enterprise" },
      },
      [SESSIONS.newestNamesNobody]: {
        identifiedUserLabel: "",
        identifiedUserTraits: {},
      },
    };

    for (const sessionId of Object.values(SESSIONS)) {
      const { identity } = await identityOf(await headerOf(sessionId));

      expect([sessionId, identity]).toEqual([sessionId, expected[sessionId]]);
      expect([sessionId, identity]).toEqual([
        sessionId,
        await answerBefore12252(sessionId),
      ]);
    }

    // A background session, found among thousands in its day.
    const backgroundSessionId: string = await (async (): Promise<string> => {
      const result: { json: () => Promise<unknown> } = await client.query({
        query: `SELECT lower(hex(MD5('background-12345'))) AS id`,
        format: "JSONEachRow",
      });
      const [row] = (await result.json()) as Array<{ id: string }>;

      return row!.id;
    })();
    const { identity } = await identityOf(await headerOf(backgroundSessionId));

    expect(identity).toEqual({
      identifiedUserLabel: "user-12345",
      identifiedUserTraits: { plan: "free" },
    });
    expect(identity).toEqual(await answerBefore12252(backgroundSessionId));
  });

  test("it reads at most two granules of each part holding the session's day, where the read before probed every granule the application has", async () => {
    const granules: number = await applicationGranules();
    const { statement } = await identityOf(await headerOf(SESSIONS.movedLater));
    const bounded: IndexSelection = await selectionOf(statement);
    const before: IndexSelection = await selectionOf(
      identityBefore12252(SESSIONS.movedLater),
    );

    expect(SESSION_IDENTITY_START_TOLERANCE_MS).toBe(1000);

    // The background's part of the day and the hand-written sessions' part.
    expect(bounded.primaryKeyParts).toBeGreaterThanOrEqual(1);
    expect(bounded.primaryKeyParts).toBeLessThanOrEqual(2);
    expect(bounded.primaryKeyGranules).toBeLessThanOrEqual(
      2 * bounded.primaryKeyParts,
    );
    expect(bounded.bloomProbedGranules).toBeLessThanOrEqual(
      2 * bounded.primaryKeyParts,
    );

    expect(granules).toBeGreaterThan(300);
    expect(before.primaryKeyGranules).toBeGreaterThanOrEqual(granules);
    expect(before.bloomProbedGranules).toBeGreaterThanOrEqual(granules);
  });

  test("a server on the older analyzer reads the same few granules", async () => {
    const found: { json: () => Promise<unknown> } = await client.query({
      query:
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      format: "JSONEachRow",
    });
    const [setting] = (await found.json()) as Array<{ name: string }>;

    if (!setting) {
      return;
    }

    const { statement } = await identityOf(
      await headerOf(SESSIONS.movedLaterFinalizedEarliest),
    );
    const older: IndexSelection = await selectionOf(statement, {
      [setting.name]: 0,
    } as ClickHouseSettings);

    expect(older.primaryKeyParts).toBeGreaterThanOrEqual(1);
    expect(older.primaryKeyGranules).toBeLessThanOrEqual(
      2 * older.primaryKeyParts,
    );
    expect(older.bloomProbedGranules).toBeLessThanOrEqual(
      2 * older.primaryKeyParts,
    );

    const olderOptions: ClickHouseClientConfigOptions = {
      ...options,
      clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
    };
    const olderDatabase: ClickhouseDatabase = new ClickhouseDatabase(
      olderOptions,
    );
    const olderClient: ClickhouseClient =
      await olderDatabase.connect(olderOptions);
    const own: ServiceConnection = pointServiceAt(olderDatabase, olderClient);

    try {
      const header: SessionReplaySessionHeader = await headerOf(
        SESSIONS.movedLaterFinalizedEarliest,
      );
      const { identity } = await identityOf(header);

      expect(identity).toEqual({
        identifiedUserLabel: "third",
        identifiedUserTraits: { plan: "enterprise" },
      });
    } finally {
      restoreService(own);
      await olderDatabase.disconnect();
    }
  });
});

describe("session lookup ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
