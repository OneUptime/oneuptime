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
 * User Flows over everyone finds the window's newest sessions in the sort
 * key first, against a real ClickHouse server (issue #12538).
 *
 * The read grouped every session of the window to keep the newest N - once
 * for the headers and again for the chunk read's set - and counted them
 * all, side by side. On a week of 1.4M sessions the two groupings held
 * 1.7 GB and 0.9 GB at once. Now it reads (startTime, sessionId) in key
 * order first (findNewestSessions, as the session list does), and the
 * header and chunk reads take only the sessions with a version from the
 * millisecond that read stopped at, each grouped over every version it has
 * in the window.
 *
 * The answer must be the one the whole window's statements give. This suite
 * shows it on headers written as the ingest, the finalizer and the pin
 * materializer write them (merges stopped, so every version stays):
 *
 *   1. Every read over everyone, at caps from 1 to 5,000 and over windows
 *      that cut through the sessions, answers what the whole window's
 *      statements answer: the sessions, their order, device facts,
 *      journeys and count. The fixture has sessions whose versions
 *      disagree on their start (the ingest's start memo out of reach),
 *      sessions that share a millisecond, a session of 300 versions, pinned
 *      copies, and versions outside the window or past retention.
 *   2. The header and chunk reads group only the sessions the key read
 *      reached: they run under a limit of twice the cap on GROUP BY keys,
 *      which the whole window's statements break.
 *   3. A session whose newest version starts before the millisecond the
 *      key read stopped at, while an older one starts after it, is caught,
 *      and the window is read whole.
 *   4. A window the key read reads to its start is counted by that read,
 *      and an empty one asks nothing more.
 *   5. A window whose newest rows never tell where its newest sessions end
 *      (one session's 300 versions) is read whole after three key reads.
 *
 * Granules are 64 rows (index_granularity = 64, adaptive granularity off),
 * so the 2,000 background sessions span over a hundred of them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/SessionReplayUserFlowNewestClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing. A sharded install's read over
 * everyone is in SessionReplayListSemiJoinClickhouse ("User Flows reads what
 * a single shard reads").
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
import SessionReplayUserFlowReadService, {
  UserFlowJourneysRequest,
} from "Common/Server/Utils/SessionReplay/SessionReplayUserFlowReadService";
import SessionReplayReadService from "Common/Server/Utils/SessionReplay/SessionReplayReadService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `rum_user_flow_newest_test_${process.pid}_${Date.now()}`;

const GRANULE_ROWS: number = 64;
const BACKGROUND_SESSIONS: number = 2000;

const projectId: ObjectID = new ObjectID("6800000000000000000000a1");
const APPLICATION: string = "6800000000000000000000a2";
const OTHER_APPLICATION: string = "6800000000000000000000a3";

const ORIGIN: string = "https://shop.example.com";
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// Whole seconds, so every start below is a whole millisecond as the ingest writes it.
const now: number = Math.floor(Date.now() / 1000) * 1000;
const windowStart: Date = new Date(now - 7 * DAY);
const windowEnd: Date = new Date(now);

// The hand-written sessions live in the newest two hours; the background is older.
const recent: number = now - 2 * HOUR;

function retentionIn(days: number): string {
  return OneUptimeDate.toClickhouseDateTime(
    OneUptimeDate.addRemoveDays(new Date(), days),
  ).substring(0, 10);
}

const inRetention: string = retentionIn(60);
const pinnedRetention: string = retentionIn(700);
const expired: string = retentionIn(-1);

// A session's id: 32 hex, from a prefix and a number.
function sessionIdOf(prefix: string, index: number): string {
  return `${prefix}${String(index).padStart(32 - prefix.length, "0")}`;
}

const TIED: Array<string> = Array.from(
  { length: 10 },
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
  pinned: string;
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
  pinned: sessionIdOf("c1", 1),
  newestOutsideWindow: sessionIdOf("b0", 1),
  onlyOutsideWindow: sessionIdOf("b0", 2),
  expired: sessionIdOf("b0", 3),
  otherApplication: sessionIdOf("b0", 4),
};

// The hand-written sessions of the week, besides the ten tied ones.
const WEEK_HAND_WRITTEN: number = 8;

const MANY_VERSIONS: number = 300;
const MANY_VERSIONS_START: Date = new Date(recent + 45 * MINUTE);

interface HeaderVersion {
  sessionId: string;
  version: number;
  startTime: Date;
  rumApplicationId?: string;
  isFinalized?: boolean;
  isPinnedCopy?: boolean;
  retentionDate?: string;
  deviceType?: string;
  entryUrl?: string;
}

/*
 * A provisional header names no device yet and lands on a page of its own,
 * so a read that grouped some of a session's versions and not its newest
 * would answer with other facts than the whole window's statements.
 */
function headerRow(data: HeaderVersion): JSONObject {
  const applicationId: string = data.rumApplicationId || APPLICATION;
  const isFinalized: boolean = data.isFinalized ?? false;
  const entryUrl: string = isFinalized
    ? data.entryUrl || `${ORIGIN}/`
    : `${ORIGIN}/provisional`;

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
      new Date(data.startTime.getTime() + MINUTE),
    ),
    sessionId: data.sessionId,
    version: String(data.version),
    isFinalized: isFinalized,
    isPinnedCopy: data.isPinnedCopy ?? false,
    sealedReason: isFinalized ? "idle" : "",
    durationMs: isFinalized ? "60000" : "0",
    chunkCount: isFinalized ? 1 : 0,
    triggerReason: "sampled",
    samplePercentageAtCapture: 100,
    entryUrl: entryUrl,
    exitUrl: entryUrl,
    routes: [entryUrl],
    deviceType: isFinalized ? data.deviceType || "desktop" : "",
    browserName: isFinalized ? "Chrome" : "",
    osName: isFinalized ? "macOS" : "",
    countryCode: isFinalized ? "DK" : "",
    retentionDate: data.retentionDate ?? inRetention,
  };
}

// A provisional header, then the finalized one, at one start.
function finalized(
  sessionId: string,
  startTime: Date,
  facts: Partial<HeaderVersion> = {},
): Array<HeaderVersion> {
  return [
    { sessionId: sessionId, version: 1000, startTime: startTime, ...facts },
    {
      sessionId: sessionId,
      version: 2000,
      startTime: startTime,
      isFinalized: true,
      ...facts,
    },
  ];
}

const HEADERS: Array<HeaderVersion> = [
  // Ten sessions that started in the same millisecond.
  ...TIED.flatMap((sessionId: string, index: number): Array<HeaderVersion> => {
    return finalized(sessionId, TIE_START, {
      deviceType: index % 2 === 0 ? "desktop" : "mobile",
      entryUrl: `${ORIGIN}/tied-${index}`,
    });
  }),
  /*
   * The ingest's start memo was out of reach: the older version was clamped
   * to one start and the newest to another, earlier one, as the finalizer
   * writes the earliest start any version has (#12524). Each session is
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
    deviceType: "tablet",
    entryUrl: `${ORIGIN}/moved-earlier`,
  },
  // Its newest version starts later than an older one.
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
    entryUrl: `${ORIGIN}/moved-later`,
  },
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
    entryUrl: `${ORIGIN}/finalized-earliest`,
  },
  // Two that move to the tied millisecond, with ids below the tied ones.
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
    entryUrl: `${ORIGIN}/tie-low`,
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
    entryUrl: `${ORIGIN}/tie-high`,
  },
  // A session rewritten 300 times before any merge.
  ...Array.from(
    { length: MANY_VERSIONS },
    (_value: unknown, index: number): HeaderVersion => {
      return {
        sessionId: SESSIONS.manyVersions,
        version: 1000 + index,
        startTime: MANY_VERSIONS_START,
        isFinalized: index === MANY_VERSIONS - 1,
        entryUrl: `${ORIGIN}/many-versions`,
      };
    },
  ),
  // A pinned session: its copy is a third version, kept far longer.
  ...finalized(SESSIONS.pinned, new Date(recent + 40 * MINUTE), {
    entryUrl: `${ORIGIN}/pinned`,
  }),
  {
    sessionId: SESSIONS.pinned,
    version: 3000,
    startTime: new Date(recent + 40 * MINUTE),
    isFinalized: true,
    isPinnedCopy: true,
    retentionDate: pinnedRetention,
    entryUrl: `${ORIGIN}/pinned`,
  },
  // Its older version is in the window, its newest is not: the older one is read.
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
  ...finalized(SESSIONS.otherApplication, new Date(recent + 20 * MINUTE), {
    rumApplicationId: OTHER_APPLICATION,
  }),
];

/*
 * 2,000 sessions over the window's older part, each a provisional and a
 * finalized header, one in ten a pinned copy too; every fiftieth shares its
 * start with the one before it.
 */
function backgroundStart(index: number): Date {
  const slot: number = index % 50 === 1 ? index - 1 : index;

  return new Date(
    windowStart.getTime() +
      HOUR +
      Math.floor((slot * (7 * DAY - 4 * HOUR)) / BACKGROUND_SESSIONS),
  );
}

function backgroundSessionId(index: number): string {
  return sessionIdOf("f", index);
}

const BACKGROUND: Array<HeaderVersion> = Array.from(
  { length: BACKGROUND_SESSIONS },
  (_value: unknown, index: number): Array<HeaderVersion> => {
    const facts: Partial<HeaderVersion> = {
      deviceType: ["desktop", "mobile", "tablet"][index % 3] as string,
      entryUrl: `${ORIGIN}/landing-${index % 7}`,
    };
    const versions: Array<HeaderVersion> = finalized(
      backgroundSessionId(index),
      backgroundStart(index),
      facts,
    );

    if (index % 10 === 0) {
      versions.push({
        sessionId: backgroundSessionId(index),
        version: 3000,
        startTime: backgroundStart(index),
        isFinalized: true,
        isPinnedCopy: true,
        retentionDate: pinnedRetention,
        ...facts,
      });
    }

    return versions;
  },
).flat();

interface ChunkFixture {
  sessionId: string;
  startTime: Date;
  tabId: string;
  routes: Array<string>;
  rumApplicationId?: string;
  retentionDate?: string;
}

function chunkRow(fixture: ChunkFixture): JSONObject {
  const applicationId: string = fixture.rumApplicationId || APPLICATION;

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    sessionId: fixture.sessionId,
    tabId: fixture.tabId,
    chunkIndex: 0,
    version: "1000",
    rumApplicationId: applicationId,
    primaryEntityId: applicationId,
    primaryEntityType: "RealUserMonitor",
    sessionStartTime: OneUptimeDate.toClickhouseDateTime64(fixture.startTime),
    chunkStartOffsetMs: 0,
    chunkEndOffsetMs: 15000,
    chunkStartTime: OneUptimeDate.toClickhouseDateTime64(fixture.startTime),
    chunkEndTime: OneUptimeDate.toClickhouseDateTime64(
      new Date(fixture.startTime.getTime() + 15000),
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
    errorCount: 0,
    rageClickCount: 0,
    deadClickCount: 0,
    errorClickCount: 0,
    refreshRageCount: 0,
    routeCount: fixture.routes.length,
    clickCount: 0,
    customEventCount: 0,
    customSignalCount: 0,
    customSignalFrustrationCount: 0,
    url: fixture.routes[fixture.routes.length - 1] || "",
    routes: fixture.routes,
    retentionDate: fixture.retentionDate ?? inRetention,
  };
}

// Every session's journey: the background's from its landing page, and two tabs of each hand-written one.
const CHUNKS: Array<ChunkFixture> = [
  ...Array.from(
    { length: BACKGROUND_SESSIONS },
    (_value: unknown, index: number): ChunkFixture => {
      return {
        sessionId: backgroundSessionId(index),
        startTime: backgroundStart(index),
        tabId: "tab-1",
        routes: [
          `${ORIGIN}/landing-${index % 7}`,
          `${ORIGIN}/step-${index % 5}`,
        ],
      };
    },
  ),
  ...[
    ...TIED,
    SESSIONS.movedEarlier,
    SESSIONS.movedLater,
    SESSIONS.movedLaterFinalizedEarliest,
    SESSIONS.movedToTieLow,
    SESSIONS.movedToTieHigh,
    SESSIONS.manyVersions,
    SESSIONS.pinned,
    SESSIONS.newestOutsideWindow,
  ].flatMap((sessionId: string, index: number): Array<ChunkFixture> => {
    const startTime: Date = new Date(recent + index * MINUTE);

    return [
      {
        sessionId: sessionId,
        startTime: startTime,
        tabId: "tab-1",
        routes: [`${ORIGIN}/`, `${ORIGIN}/products/${index}`],
      },
      {
        sessionId: sessionId,
        startTime: new Date(startTime.getTime() + 20000),
        tabId: "tab-2",
        routes: [`${ORIGIN}/cart`],
      },
    ];
  }),
  {
    sessionId: SESSIONS.expired,
    startTime: new Date(recent + 20 * MINUTE),
    tabId: "tab-1",
    routes: [`${ORIGIN}/expired`],
    retentionDate: expired,
  },
  {
    sessionId: SESSIONS.otherApplication,
    startTime: new Date(recent + 20 * MINUTE),
    tabId: "tab-1",
    routes: [`${ORIGIN}/other-application`],
    rumApplicationId: OTHER_APPLICATION,
  },
];

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<string> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );
  const table: string = `${database}.${model.tableName}`;

  await client.command({
    query: `CREATE TABLE ${table} (${columns.query}) ENGINE = ReplacingMergeTree(version) PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
    query_params: columns.query_params,
  });

  // Every version stays its own row, as it does until a merge.
  await client.command({ query: `SYSTEM STOP MERGES ${table}` });

  return table;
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

/*
 * What a read ran, by kind. Every statement User Flows runs over everyone
 * is one of these.
 */
type StatementKind =
  | "key read"
  | "headers of the sessions reached"
  | "headers of the window"
  | "chunks of the sessions reached"
  | "chunks of the window's newest"
  | "count";

function kindOf(query: string): StatementKind {
  if (query.includes("AS newestSessionId")) {
    return "key read";
  }

  if (query.includes("AS flowSessionCount")) {
    return "count";
  }

  if (query.includes("AS flowDeviceType")) {
    return query.includes("GLOBAL IN")
      ? "headers of the sessions reached"
      : "headers of the window";
  }

  if (query.includes("AS flowPages")) {
    return query.includes("flowNewestStart")
      ? "chunks of the window's newest"
      : "chunks of the sessions reached";
  }

  throw new Error(`A statement User Flows should not run: ${query}`);
}

interface Ran {
  kind: StatementKind;
  statement: Statement;
}

interface Read {
  response: UserFlowJourneysResponseDto;
  ran: Array<Ran>;
}

// A read, and the statements it had both services run, in the order it ran them.
async function readRecording(request: UserFlowJourneysRequest): Promise<Read> {
  const spies: Array<ReturnType<typeof jest.spyOn>> = services.map(
    (service: AnyAnalyticsService): ReturnType<typeof jest.spyOn> => {
      return jest.spyOn(service, "executeQuery");
    },
  );

  try {
    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(request);
    const calls: Array<{ order: number; statement: Statement }> = spies.flatMap(
      (
        spy: ReturnType<typeof jest.spyOn>,
      ): Array<{ order: number; statement: Statement }> => {
        return (spy.mock.calls as Array<Array<unknown>>).map(
          (
            call: Array<unknown>,
            index: number,
          ): { order: number; statement: Statement } => {
            return {
              order: spy.mock.invocationCallOrder[index]!,
              statement: call[0] as Statement,
            };
          },
        );
      },
    );

    calls.sort(
      (
        first: { order: number; statement: Statement },
        second: { order: number; statement: Statement },
      ): number => {
        return first.order - second.order;
      },
    );

    return {
      response: response,
      ran: calls.map((call: { order: number; statement: Statement }): Ran => {
        return {
          kind: kindOf(call.statement.query),
          statement: call.statement,
        };
      }),
    };
  } finally {
    for (const spy of spies) {
      spy.mockRestore();
    }
  }
}

// The answer of the whole window's statements: the read as it was before #12538.
async function readWhole(
  request: UserFlowJourneysRequest,
): Promise<UserFlowJourneysResponseDto> {
  const keyRead: ReturnType<typeof jest.spyOn> = jest
    .spyOn(SessionReplayReadService, "findNewestSessions")
    .mockResolvedValue(null);

  try {
    return await SessionReplayUserFlowReadService.readJourneys(request);
  } finally {
    keyRead.mockRestore();
  }
}

function kindsOf(read: Read): Array<StatementKind> {
  return read.ran.map((ran: Ran): StatementKind => {
    return ran.kind;
  });
}

// The way a read went: its kinds, its key reads counted as one.
function pathOf(read: Read): string {
  return kindsOf(read)
    .filter(
      (
        kind: StatementKind,
        index: number,
        kinds: Array<StatementKind>,
      ): boolean => {
        return !(kind === "key read" && kinds[index - 1] === "key read");
      },
    )
    .join(" > ");
}

function sessionIdsOf(response: UserFlowJourneysResponseDto): Array<string> {
  return response.sessions.map(
    (session: UserFlowJourneysResponseDto["sessions"][number]): string => {
      return session.sessionId;
    },
  );
}

interface FlowWindow {
  name: string;
  startTime: Date;
  endTime: Date;
}

const WEEK: FlowWindow = {
  name: "the week",
  startTime: windowStart,
  endTime: windowEnd,
};

const NEWEST_TWO_HOURS: FlowWindow = {
  name: "the newest two hours",
  startTime: new Date(recent),
  endTime: windowEnd,
};

const EMPTY: FlowWindow = {
  name: "the newest half hour, with no session",
  startTime: new Date(now - 30 * MINUTE),
  endTime: windowEnd,
};

const AROUND_MANY_VERSIONS: FlowWindow = {
  name: "a minute either side of the session rewritten 300 times",
  startTime: new Date(MANY_VERSIONS_START.getTime() - MINUTE),
  endTime: new Date(MANY_VERSIONS_START.getTime() + MINUTE),
};

const WINDOWS: Array<FlowWindow> = [
  WEEK,
  NEWEST_TWO_HOURS,
  {
    // Past the newest versions of the sessions that moved earlier, before their older ones.
    name: "from the middle of the hand-written sessions",
    startTime: new Date(recent + 35 * MINUTE),
    endTime: windowEnd,
  },
  {
    name: "the week before them",
    startTime: windowStart,
    endTime: new Date(recent),
  },
  EMPTY,
  AROUND_MANY_VERSIONS,
];

/*
 * 49 and 66 stop the key read on a background session that shares its
 * millisecond with the next one: in the week before the hand-written
 * sessions, and in the whole week.
 */
const CAPS: Array<number> = [
  1, 2, 3, 4, 5, 6, 7, 12, 15, 16, 17, 18, 20, 49, 50, 66, 67, 100, 1000, 5000,
];

function requestFor(
  flowWindow: FlowWindow,
  cap: number,
): UserFlowJourneysRequest {
  return {
    projectId: projectId,
    rumApplicationId: new ObjectID(APPLICATION),
    startTime: flowWindow.startTime,
    endTime: flowWindow.endTime,
    maxSessions: cap,
  };
}

integration("User Flows over everyone, newest sessions first (#12538)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const originals: Array<ServiceConnection> = [];

  async function rowsOf(
    statement: Statement,
    settings: ClickHouseSettings = {},
  ): Promise<Array<JSONObject>> {
    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
      clickhouse_settings: settings,
    });

    return (await result.json()) as Array<JSONObject>;
  }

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

    // connect() creates the database it is pointed at.
    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    const headerTable: string = await createTable(
      client,
      clickhouse,
      RumSession as unknown as { new (): AnalyticsBaseModel },
    );
    const chunkTable: string = await createTable(
      client,
      clickhouse,
      RumSessionChunk as unknown as { new (): AnalyticsBaseModel },
    );

    // Kept as written: a ReplacingMergeTree would fold one insert's versions.
    await client.insert({
      table: headerTable,
      values: [...HEADERS, ...BACKGROUND].map(headerRow),
      format: "JSONEachRow",
      clickhouse_settings: { optimize_on_insert: 0 },
    });
    await client.insert({
      table: chunkTable,
      values: CHUNKS.map(chunkRow),
      format: "JSONEachRow",
      clickhouse_settings: { optimize_on_insert: 0 },
    });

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

  test("the fixture is every version as written", async () => {
    const [stored] = (await (
      await client.query({
        query: `SELECT toString(sum(versions)) AS rows, toString(count()) AS sessions, toString(max(versions)) AS mostVersions FROM (SELECT count() AS versions FROM ${database}.${new RumSession().tableName} GROUP BY sessionId)`,
        format: "JSONEachRow",
      })
    ).json()) as Array<{
      rows: string;
      sessions: string;
      mostVersions: string;
    }>;

    expect(stored).toEqual({
      rows: String(HEADERS.length + BACKGROUND.length),
      sessions: String(BACKGROUND_SESSIONS + TIED.length + 11),
      mostVersions: String(MANY_VERSIONS),
    });
  });

  test("every read over everyone answers what the whole window's statements answer", async () => {
    const paths: Set<string> = new Set<string>();

    for (const flowWindow of WINDOWS) {
      for (const cap of CAPS) {
        const request: UserFlowJourneysRequest = requestFor(flowWindow, cap);
        const read: Read = await readRecording(request);

        expect([flowWindow.name, cap, read.response]).toEqual([
          flowWindow.name,
          cap,
          await readWhole(request),
        ]);

        paths.add(pathOf(read));
      }
    }

    /*
     * Not vacuous: reads narrowed to the sessions the key read reached,
     * reads that caught a session whose versions straddle where it stopped,
     * windows it read to their start, an empty one, and one whose key reads
     * could not tell.
     */
    expect(Array.from(paths).sort()).toEqual(
      [
        [
          "key read",
          "headers of the sessions reached",
          "chunks of the sessions reached",
          "count",
        ],
        [
          "key read",
          "headers of the sessions reached",
          "chunks of the sessions reached",
          "count",
          "headers of the window",
          "chunks of the window's newest",
        ],
        ["key read", "headers of the window", "chunks of the window's newest"],
        ["key read"],
        [
          "key read",
          "headers of the window",
          "chunks of the window's newest",
          "count",
        ],
      ]
        .map((kinds: Array<string>): string => {
          return kinds.join(" > ");
        })
        .sort(),
    );
  });

  test("the newest sessions of the week, their facts from their newest version and their journeys", async () => {
    const read: Read = await readRecording(requestFor(WEEK, 20));

    /*
     * The newest rows are the 300 versions of one session: the key read
     * asks for 80 rows, then 320, then 1,280, which reach the 20th session.
     */
    expect(kindsOf(read)).toEqual([
      "key read",
      "key read",
      "key read",
      "headers of the sessions reached",
      "chunks of the sessions reached",
      "count",
    ]);
    expect(sessionIdsOf(read.response)).toEqual([
      SESSIONS.movedLater,
      SESSIONS.manyVersions,
      SESSIONS.pinned,
      ...[...TIED].reverse(),
      SESSIONS.movedToTieHigh,
      SESSIONS.movedToTieLow,
      SESSIONS.movedEarlier,
      SESSIONS.movedLaterFinalizedEarliest,
      backgroundSessionId(BACKGROUND_SESSIONS - 1),
      backgroundSessionId(BACKGROUND_SESSIONS - 2),
      backgroundSessionId(BACKGROUND_SESSIONS - 3),
    ]);

    const moved: UserFlowJourneysResponseDto["sessions"][number] =
      read.response.sessions.find(
        (session: UserFlowJourneysResponseDto["sessions"][number]): boolean => {
          return session.sessionId === SESSIONS.movedEarlier;
        },
      )!;

    // Where its newest version starts, with that version's facts.
    expect(moved.startUnixMs).toBe(recent + 10 * MINUTE);
    expect(moved.deviceType).toBe("tablet");
    expect(
      moved.pages.map((index: number): string => {
        return read.response.pages[index] as string;
      }),
    ).toEqual([`${ORIGIN}/`, `${ORIGIN}/products/10`, `${ORIGIN}/cart`]);

    const many: UserFlowJourneysResponseDto["sessions"][number] =
      read.response.sessions.find(
        (session: UserFlowJourneysResponseDto["sessions"][number]): boolean => {
          return session.sessionId === SESSIONS.manyVersions;
        },
      )!;

    // Its newest of 300 versions is the finalized one.
    expect(many.deviceType).toBe("desktop");

    // Every session of the week once: pinned copies and versions count once.
    expect(read.response.sessionsInWindow).toBe(
      BACKGROUND_SESSIONS + TIED.length + WEEK_HAND_WRITTEN,
    );
    expect(read.response.isSampled).toBe(true);
  });

  test("the header and chunk reads group only the sessions the key read reached, where the whole window's break the limit", async () => {
    const cap: number = 50;
    const request: UserFlowJourneysRequest = requestFor(WEEK, cap);
    const read: Read = await readRecording(request);
    // One thread, so the limit is on the read's whole GROUP BY.
    const limit: ClickHouseSettings = {
      max_rows_to_group_by: String(2 * cap),
      group_by_overflow_mode: "throw",
      max_threads: 1,
    };

    expect(pathOf(read)).toBe(
      "key read > headers of the sessions reached > chunks of the sessions reached > count",
    );

    for (const ran of read.ran) {
      if (
        ran.kind === "headers of the sessions reached" ||
        ran.kind === "chunks of the sessions reached"
      ) {
        expect((await rowsOf(ran.statement, limit)).length).toBe(cap);
      }
    }

    for (const statement of [
      SessionReplayUserFlowReadService.buildHeaderStatement(request, cap),
      SessionReplayUserFlowReadService.buildChunkStatement(request, cap),
    ]) {
      await expect(rowsOf(statement, limit)).rejects.toThrow(
        /TOO_MANY_ROWS|Limit for rows to GROUP BY/,
      );
    }
  });

  test("a session whose newest version starts before where the key read stopped, and an older one after, is caught and the window read whole", async () => {
    /*
     * The newest row of the week is the provisional version of a session
     * whose newest version starts half an hour earlier. The key read stops
     * at it; grouped over every version, it starts below that millisecond,
     * so the sessions the key read reached cannot vouch for the newest one.
     */
    const read: Read = await readRecording(requestFor(WEEK, 1));

    expect(kindsOf(read)).toEqual([
      "key read",
      "headers of the sessions reached",
      "chunks of the sessions reached",
      "count",
      "headers of the window",
      "chunks of the window's newest",
    ]);
    expect(sessionIdsOf(read.response)).toEqual([SESSIONS.movedLater]);
    expect(read.response.sessions[0]?.pages).toHaveLength(3);
    expect(read.response.sessionsInWindow).toBe(
      BACKGROUND_SESSIONS + TIED.length + WEEK_HAND_WRITTEN,
    );
  });

  test("a window the key read reads to its start is counted by that read", async () => {
    const read: Read = await readRecording(requestFor(NEWEST_TWO_HOURS, 5000));

    expect(kindsOf(read)).toEqual([
      "key read",
      "headers of the window",
      "chunks of the window's newest",
    ]);
    // Ten tied, five whose versions disagree, the one of many versions, the pinned one; not the expired one.
    expect(read.response.sessionsInWindow).toBe(TIED.length + 7);
    expect(read.response.sessions).toHaveLength(TIED.length + 7);
    expect(read.response.isSampled).toBe(false);
  });

  test("an empty window asks nothing past the key read", async () => {
    const read: Read = await readRecording(requestFor(EMPTY, 5000));

    expect(kindsOf(read)).toEqual(["key read"]);
    expect(read.response.sessions).toEqual([]);
    expect(read.response.pages).toEqual([]);
    expect(read.response.sessionsInWindow).toBe(0);
    expect(read.response.isSampled).toBe(false);
  });

  test("a window whose newest rows are one session's versions is read whole after three key reads", async () => {
    // Two sessions asked for: 8, 32 and then 128 rows, all of the one session.
    const read: Read = await readRecording(requestFor(AROUND_MANY_VERSIONS, 2));

    expect(kindsOf(read)).toEqual([
      "key read",
      "key read",
      "key read",
      "headers of the window",
      "chunks of the window's newest",
      "count",
    ]);
    expect(sessionIdsOf(read.response)).toEqual([SESSIONS.manyVersions]);
    expect(read.response.sessionsInWindow).toBe(1);
    expect(read.response.isSampled).toBe(false);
  });

  test("the count is every session of the window once, as the whole window's statements count it", async () => {
    const [counted] = await rowsOf(
      SessionReplayUserFlowReadService.buildCountStatement(
        requestFor(WEEK, 20),
      ),
    );

    expect(Number(counted?.["flowSessionCount"])).toBe(
      BACKGROUND_SESSIONS + TIED.length + WEEK_HAND_WRITTEN,
    );
  });
});

describe("User Flows newest-first ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
