import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import { ExceptionListStats } from "Common/Types/Telemetry/ExceptionListStats";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import { ClickHouseSettings } from "Common/Server/Services/AnalyticsDatabaseService";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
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
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * The exceptions list's affected users and trend charts against a real
 * ClickHouse server.
 *
 * The unit suite (Common ExceptionListStatsReader.test.ts) pins the SQL the
 * reader sends. What only a server shows is what it COUNTS: that users are
 * distinct and an occurrence naming nobody counts nobody, that each
 * occurrence lands in the right one of the 24 bars - the range's first and
 * last instants included - and that the project, the range, the
 * fingerprints, the retention and the caller's read scope all narrow the
 * read. So this suite runs ExceptionListStatsReader.read, exactly as the
 * route calls it, over rows in a table built from the real ExceptionInstance
 * model (its userId column included).
 *
 * The trend and the users are one read (#12273): the suite holds it to the
 * answers the two reads it replaced gave, on either analyzer, and holds
 * the trend read alone - what a table without the userId column yet gets -
 * to the same trends, on a table built without that column.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ExceptionListStatsClickhouse.test.ts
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

/*
 * The exception groups live in Postgres: the caller's read of them is
 * stubbed, and each test says which exceptions it may read. So is the
 * caller's telemetry scope, which each test sets.
 */
jest.mock("Common/Server/Services/TelemetryExceptionService", () => {
  return {
    __esModule: true,
    default: { findBy: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryReadAccess", () => {
  return {
    __esModule: true,
    default: { getServiceFilter: jest.fn() },
  };
});

import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import TelemetryReadAccess from "Common/Server/Utils/Telemetry/TelemetryReadAccess";
import ExceptionListStatsReader from "Common/Server/Utils/Telemetry/ExceptionListStatsReader";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `exception_list_stats_test_${process.pid}_${Date.now()}`;

const findBy: jest.Mock =
  TelemetryExceptionService.findBy as unknown as jest.Mock;
const getServiceFilter: jest.Mock =
  TelemetryReadAccess.getServiceFilter as unknown as jest.Mock;

const projectId: ObjectID = new ObjectID("8800000000000000000000a1");
const otherProjectId: ObjectID = new ObjectID("8800000000000000000000a2");
const checkoutServiceId: ObjectID = new ObjectID("8800000000000000000000b1");
const billingServiceId: ObjectID = new ObjectID("8800000000000000000000b2");

const CHECKOUT: string = "30000000-0000-4000-8000-0000000000c1";
const BILLING: string = "30000000-0000-4000-8000-0000000000c2";
const QUIET: string = "30000000-0000-4000-8000-0000000000c3";

const HOUR_MS: number = 60 * 60 * 1000;
// A 24-hour range of whole hours: bar N holds hour N.
const rangeEnd: Date = new Date(
  Math.floor(Date.now() / HOUR_MS) * HOUR_MS - HOUR_MS,
);
const rangeStart: Date = new Date(rangeEnd.getTime() - 24 * HOUR_MS);

interface OccurrenceFixture {
  projectId?: ObjectID;
  serviceId?: ObjectID;
  fingerprint: string;
  userId?: string | undefined;
  // Milliseconds after the range's start.
  at: number;
  expired?: boolean;
  // The occurrence it repeats: an iOS crash's second report (#9923).
  duplicateOf?: string | undefined;
}

const occurrences: Array<OccurrenceFixture> = [
  // checkout-fp: three users, one of them twice, one occurrence naming nobody.
  { fingerprint: "checkout-fp", userId: "ana", at: 0 },
  { fingerprint: "checkout-fp", userId: "ana", at: 30 * 60 * 1000 },
  { fingerprint: "checkout-fp", userId: "ben", at: 5 * HOUR_MS + 1000 },
  { fingerprint: "checkout-fp", userId: "cy", at: 5 * HOUR_MS + 2000 },
  { fingerprint: "checkout-fp", userId: "", at: 5 * HOUR_MS + 3000 },
  { fingerprint: "checkout-fp", userId: undefined, at: 23 * HOUR_MS },
  // The range's very last instant: the last bar.
  { fingerprint: "checkout-fp", userId: "dee", at: 24 * HOUR_MS },
  // Outside the range on either side: not counted.
  { fingerprint: "checkout-fp", userId: "early", at: -1000 },
  { fingerprint: "checkout-fp", userId: "late", at: 24 * HOUR_MS + 1000 },
  // Past its retention: not counted.
  { fingerprint: "checkout-fp", userId: "expired", at: HOUR_MS, expired: true },
  // Another project with the same fingerprint: not counted.
  {
    projectId: otherProjectId,
    fingerprint: "checkout-fp",
    userId: "other-project",
    at: HOUR_MS,
  },

  // billing-fp, in another service: one user, three occurrences.
  {
    serviceId: billingServiceId,
    fingerprint: "billing-fp",
    userId: "zed",
    at: 10 * HOUR_MS,
  },
  {
    serviceId: billingServiceId,
    fingerprint: "billing-fp",
    userId: "zed",
    at: 10 * HOUR_MS + 1,
  },
  {
    serviceId: billingServiceId,
    fingerprint: "billing-fp",
    userId: "zed",
    at: 11 * HOUR_MS,
  },
  /*
   * The second report of one of zed's crashes, from another reporter, kept
   * beside it (#9923): no occurrence, no user, no bar. Its user is one no
   * other occurrence names, so counting it would show.
   */
  {
    serviceId: billingServiceId,
    fingerprint: "billing-fp",
    userId: "yan",
    at: 12 * HOUR_MS,
    duplicateOf: "8800000000000000000000f1",
  },

  // A fingerprint nobody asked about.
  { fingerprint: "unrelated-fp", userId: "ana", at: HOUR_MS },

  /*
   * An exception merged into the checkout one: ana again, and eve. Read for
   * it only when the test says it was merged.
   */
  { fingerprint: "checkout-merged-fp", userId: "ana", at: 2 * HOUR_MS },
  { fingerprint: "checkout-merged-fp", userId: "eve", at: 2 * HOUR_MS + 1 },

  /*
   * Users a scrub rule hid (#10435), as the occurrences store them.
   * redacted-fp: three people, every one's id redacted.
   */
  { fingerprint: "redacted-fp", userId: "[REDACTED]", at: 3 * HOUR_MS },
  { fingerprint: "redacted-fp", userId: "[REDACTED]", at: 3 * HOUR_MS + 1 },
  { fingerprint: "redacted-fp", userId: "[REDACTED]", at: 3 * HOUR_MS + 2 },
  /*
   * scrubbed-fp: one user no rule touched; three a Hash rule hid - one of
   * them twice, one in the form tokens had before #10394; and three
   * occurrences whose user Redact or Mask hid, one only in part.
   */
  { fingerprint: "scrubbed-fp", userId: "ana", at: 4 * HOUR_MS },
  {
    fingerprint: "scrubbed-fp",
    userId: "[HASHED:3f9a1c0e7b2d4a68]",
    at: 4 * HOUR_MS + 1,
  },
  {
    fingerprint: "scrubbed-fp",
    userId: "[HASHED:3f9a1c0e7b2d4a68]",
    at: 4 * HOUR_MS + 2,
  },
  {
    fingerprint: "scrubbed-fp",
    userId: "[HASHED:0c4f2e9b7a1d5e36]",
    at: 4 * HOUR_MS + 3,
  },
  {
    fingerprint: "scrubbed-fp",
    userId: "[HASHED:8c87b489]",
    at: 4 * HOUR_MS + 4,
  },
  { fingerprint: "scrubbed-fp", userId: "j***@***.com", at: 4 * HOUR_MS + 5 },
  {
    fingerprint: "scrubbed-fp",
    userId: "auth0|[REDACTED]",
    at: 4 * HOUR_MS + 6,
  },
  { fingerprint: "scrubbed-fp", userId: "[REDACTED]", at: 4 * HOUR_MS + 7 },
];

const REDACTED: string = "30000000-0000-4000-8000-0000000000c4";
const SCRUBBED: string = "30000000-0000-4000-8000-0000000000c5";

function occurrenceRow(fixture: OccurrenceFixture): JSONObject {
  const time: Date = new Date(rangeStart.getTime() + fixture.at);
  const retention: Date = fixture.expired
    ? OneUptimeDate.addRemoveDays(new Date(), -2)
    : OneUptimeDate.addRemoveDays(new Date(), 30);

  const row: JSONObject = {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (fixture.projectId || projectId).toString(),
    primaryEntityId: (fixture.serviceId || checkoutServiceId).toString(),
    primaryEntityType: "Service",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000),
    exceptionType: "TypeError",
    stackTrace: "",
    message: "cart is undefined",
    spanStatusCode: 2,
    escaped: false,
    traceId: "",
    spanId: "",
    fingerprint: fixture.fingerprint,
    spanName: "",
    release: "",
    environment: "",
    parsedFrames: "",
    attributes: {},
    attributeKeys: [],
    entityKeys: [],
    retentionDate: OneUptimeDate.toClickhouseDateTime(retention).substring(
      0,
      10,
    ),
  };

  // undefined leaves the column out, the way a row from before it reads.
  if (fixture.userId !== undefined) {
    row["userId"] = fixture.userId;
  }

  if (fixture.duplicateOf !== undefined) {
    row["duplicateOf"] = fixture.duplicateOf;
  }

  return row;
}

function group(
  id: string,
  fingerprint: string,
  serviceId: ObjectID,
  mergedIntoId?: string | undefined,
): TelemetryException {
  const exception: TelemetryException = new TelemetryException();
  exception._id = id;
  exception.fingerprint = fingerprint;
  exception.primaryEntityId = serviceId;
  if (mergedIntoId) {
    exception.mergedIntoTelemetryExceptionId = new ObjectID(mergedIntoId);
  }
  return exception;
}

// The exceptions merged into the ones read; none unless a test says so.
let mergedMembers: Array<TelemetryException> = [];

// Every exception of the fixture, in the order a page asks about them.
const EVERY_EXCEPTION: Array<string> = [
  CHECKOUT,
  BILLING,
  QUIET,
  REDACTED,
  SCRUBBED,
];

function everyGroup(): Array<TelemetryException> {
  return [
    group(CHECKOUT, "checkout-fp", checkoutServiceId),
    group(BILLING, "billing-fp", billingServiceId),
    group(QUIET, "quiet-fp", checkoutServiceId),
    group(REDACTED, "redacted-fp", checkoutServiceId),
    group(SCRUBBED, "scrubbed-fp", checkoutServiceId),
  ];
}

// The fixture's trend for one exception: its bars that hold occurrences.
function trendOf(bars: Record<number, number>): Array<number> {
  const trend: Array<number> = new Array(24).fill(0);

  for (const [bar, count] of Object.entries(bars)) {
    trend[Number(bar)] = count;
  }

  return trend;
}

/*
 * What the two reads (the trend, then the users) answered for every
 * exception of the fixture: the cases above pin each number one by one.
 */
const EVERY_ANSWER: ExceptionListStats["items"] = [
  {
    telemetryExceptionId: CHECKOUT,
    // ana, ben, cy and dee.
    affectedUsers: 4,
    hiddenUsers: 0,
    hiddenUserOccurrences: 0,
    trend: trendOf({ 0: 2, 5: 3, 23: 2 }),
  },
  {
    telemetryExceptionId: BILLING,
    affectedUsers: 1,
    hiddenUsers: 0,
    hiddenUserOccurrences: 0,
    trend: trendOf({ 10: 2, 11: 1 }),
  },
  {
    telemetryExceptionId: QUIET,
    affectedUsers: 0,
    hiddenUsers: 0,
    hiddenUserOccurrences: 0,
    trend: trendOf({}),
  },
  {
    telemetryExceptionId: REDACTED,
    affectedUsers: 0,
    hiddenUsers: 0,
    hiddenUserOccurrences: 3,
    trend: trendOf({ 3: 3 }),
  },
  {
    telemetryExceptionId: SCRUBBED,
    affectedUsers: 1,
    hiddenUsers: 3,
    hiddenUserOccurrences: 3,
    trend: trendOf({ 4: 8 }),
  },
];

// As the ClickHouse client refuses a read naming a column the table lacks.
function userIdMissing(): Error {
  const error: Error & { code?: string; type?: string } = new Error(
    "Unknown expression or function identifier `userId` in scope SELECT ...",
  );
  error.code = "47";
  error.type = "UNKNOWN_IDENTIFIER";
  return error;
}

/*
 * The table, from the real model. Without the userId column when asked:
 * the table of an install the schema sync has not given it yet.
 */
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  databaseName: string = database,
  options: { withoutUserId?: boolean } = {},
): Promise<void> {
  const model: AnalyticsBaseModel = new ExceptionInstance();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: ExceptionInstance as unknown as { new (): AnalyticsBaseModel },
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns.filter((column: { key: string }): boolean => {
      return !options.withoutUserId || column.key !== "userId";
    }),
  );

  await client.command({
    query: `CREATE TABLE ${databaseName}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

interface Connection {
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}

async function connect(
  options: ClickHouseClientConfigOptions,
): Promise<Connection> {
  const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);

  return { clickhouse, client: await clickhouse.connect(options) };
}

// The reader reads, and the fixture is written, through this connection.
function use(connection: Connection): void {
  ExceptionInstanceService.database = connection.clickhouse;
  ExceptionInstanceService.databaseClient = connection.client;
  ExceptionInstanceService.ingestDatabase = connection.clickhouse;
  ExceptionInstanceService.ingestDatabaseClient = connection.client;
}

/*
 * The older analyzer, under whichever of its names this server knows; null
 * on a server that has only one.
 */
async function olderAnalyzerSetting(
  client: ClickhouseClient,
): Promise<string | null> {
  const found: { json: () => Promise<unknown> } = await client.query({
    query:
      "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
    format: "JSONEachRow",
  });
  const [setting] = (await found.json()) as Array<{ name: string }>;

  return setting ? setting.name : null;
}

function withOlderAnalyzer(
  options: ClickHouseClientConfigOptions,
  setting: string,
): ClickHouseClientConfigOptions {
  return {
    ...options,
    clickhouse_settings: { [setting]: 0 } as ClickHouseSettings,
  };
}

async function read(ids: Array<string>): Promise<ExceptionListStats> {
  return ExceptionListStatsReader.read({
    telemetryExceptionIds: ids.map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    startTime: rangeStart,
    endTime: rangeEnd,
    props: { tenantId: projectId, userId: ObjectID.generate() },
  });
}

integration("the exceptions list's stats against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;
  let options: ClickHouseClientConfigOptions;
  // The same table, read with the older analyzer; null on a server without it.
  let older: Connection | null = null;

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
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse);

    original = {
      database: ExceptionInstanceService.database,
      databaseClient: ExceptionInstanceService.databaseClient,
      ingestDatabase: ExceptionInstanceService.ingestDatabase,
      ingestDatabaseClient: ExceptionInstanceService.ingestDatabaseClient,
    };

    ExceptionInstanceService.database = clickhouse;
    ExceptionInstanceService.databaseClient = client;
    ExceptionInstanceService.ingestDatabase = clickhouse;
    ExceptionInstanceService.ingestDatabaseClient = client;

    await ExceptionInstanceService.insertJsonRows(
      occurrences.map(occurrenceRow),
      { clickhouseSettings: { wait_for_async_insert: 1 } },
    );

    const setting: string | null = await olderAnalyzerSetting(client);

    if (setting) {
      older = await connect(withOlderAnalyzer(options, setting));
    }
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(ExceptionInstanceService, original);
    }

    if (older) {
      await older.client.close();
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  beforeEach(() => {
    mergedMembers = [];
    findBy.mockReset().mockImplementation((async (args: {
      query: Record<string, unknown>;
    }) => {
      if ("mergedIntoTelemetryExceptionId" in args.query) {
        return mergedMembers;
      }

      return [
        group(CHECKOUT, "checkout-fp", checkoutServiceId),
        group(BILLING, "billing-fp", billingServiceId),
        group(QUIET, "quiet-fp", checkoutServiceId),
      ];
    }) as never);
    getServiceFilter.mockReset().mockResolvedValue({
      serviceIds: [checkoutServiceId, billingServiceId],
    } as never);
  });

  test("users are distinct, and occurrences that name nobody count nobody", async () => {
    const stats: ExceptionListStats = await read([CHECKOUT, BILLING, QUIET]);
    const users: Array<number | null> = stats.items.map(
      (item: { affectedUsers: number | null }) => {
        return item.affectedUsers;
      },
    );

    // ana, ben, cy and dee - not early, late, expired or the other project's.
    expect(users).toEqual([4, 1, 0]);
    // Nobody's id was hidden.
    expect(
      stats.items.map((item: ExceptionListStats["items"][number]) => {
        return [item.hiddenUsers, item.hiddenUserOccurrences];
      }),
    ).toEqual([
      [0, 0],
      [0, 0],
      [0, 0],
    ]);
  });

  describe("users a scrub rule hid (#10435)", () => {
    beforeEach(() => {
      findBy.mockImplementation((async (args: {
        query: Record<string, unknown>;
      }) => {
        if ("mergedIntoTelemetryExceptionId" in args.query) {
          return [];
        }

        return [
          group(REDACTED, "redacted-fp", checkoutServiceId),
          group(SCRUBBED, "scrubbed-fp", checkoutServiceId),
        ];
      }) as never);
    });

    test("exceptions from three users whose ids are redacted count no users, not one: three events with a hidden user", async () => {
      const stats: ExceptionListStats = await read([REDACTED]);

      expect(stats.items[0]).toEqual(
        expect.objectContaining({
          affectedUsers: 0,
          hiddenUsers: 0,
          hiddenUserOccurrences: 3,
        }),
      );
    });

    test("a hashed user id counts as its own user, once however often; redacted and masked ones never do", async () => {
      const stats: ExceptionListStats = await read([SCRUBBED]);

      expect(stats.items[0]).toEqual(
        expect.objectContaining({
          // ana.
          affectedUsers: 1,
          // Two of today's tokens and one from before #10394.
          hiddenUsers: 3,
          // The mask, "auth0|[REDACTED]" and "[REDACTED]".
          hiddenUserOccurrences: 3,
        }),
      );
      expect(
        stats.items[0]!.trend.reduce((a: number, b: number) => {
          return a + b;
        }),
      ).toBe(8);
    });
  });

  test("each occurrence in the range lands in its hour's bar, the last instant in the last", async () => {
    const stats: ExceptionListStats = await read([CHECKOUT, BILLING]);
    const checkout: Array<number> = stats.items[0]!.trend;
    const billing: Array<number> = stats.items[1]!.trend;

    expect(stats.bucketSizeInSeconds).toBe(3600);
    expect(checkout[0]).toBe(2);
    expect(checkout[5]).toBe(3);
    expect(checkout[23]).toBe(2);
    expect(
      checkout.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(7);
    expect(billing[10]).toBe(2);
    expect(billing[11]).toBe(1);
    expect(
      billing.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(3);
  });

  test("a crash's second report, kept as a repeat of its first, counts no occurrence, user or bar", async () => {
    const stats: ExceptionListStats = await read([BILLING]);

    expect(stats.items[0]!.affectedUsers).toBe(1);
    expect(stats.items[0]!.trend[12]).toBe(0);
    expect(
      stats.items[0]!.trend.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(3);
  });

  test("an exception with no occurrence in the range has a flat trend", async () => {
    const stats: ExceptionListStats = await read([QUIET]);

    expect(stats.items[0]!.trend).toEqual(new Array(24).fill(0));
  });

  test("the caller's read scope narrows the read: its users and its trend", async () => {
    getServiceFilter.mockResolvedValue({
      serviceIds: [checkoutServiceId],
    } as never);

    const stats: ExceptionListStats = await read([CHECKOUT, BILLING]);

    expect(stats.items[0]!.affectedUsers).toBe(4);
    expect(stats.items[1]!.affectedUsers).toBe(0);
    expect(
      stats.items[1]!.trend.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(0);
  });

  test("an exception merged into another counts there: its occurrences in the trend, a user met in both once", async () => {
    mergedMembers = [
      group(
        "30000000-0000-4000-8000-0000000000c4",
        "checkout-merged-fp",
        checkoutServiceId,
        CHECKOUT,
      ),
    ];

    const stats: ExceptionListStats = await read([CHECKOUT]);

    // ana, ben, cy and dee, and eve: ana met both and counts once.
    expect(stats.items[0]!.affectedUsers).toBe(5);
    expect(stats.items[0]!.trend[2]).toBe(2);
    expect(
      stats.items[0]!.trend.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(9);
  });

  test("an exception the caller may not read is not answered for", async () => {
    findBy.mockResolvedValue([
      group(CHECKOUT, "checkout-fp", checkoutServiceId),
    ] as never);

    const stats: ExceptionListStats = await read([CHECKOUT, BILLING]);

    expect(
      stats.items.map((item: { telemetryExceptionId: string }) => {
        return item.telemetryExceptionId;
      }),
    ).toEqual([CHECKOUT]);
  });

  describe("the trend and the users in one read (#12273)", () => {
    let execute: SpyInstance<typeof ExceptionInstanceService.executeQuery>;

    beforeEach(() => {
      findBy.mockImplementation((async (args: {
        query: Record<string, unknown>;
      }) => {
        if ("mergedIntoTelemetryExceptionId" in args.query) {
          return mergedMembers;
        }

        return everyGroup();
      }) as never);
      execute = jest.spyOn(ExceptionInstanceService, "executeQuery");
    });

    afterEach(() => {
      execute.mockRestore();
      use({ clickhouse, client });
    });

    test("an answer reads ClickHouse once, and answers what the trend and the users read apart answered", async () => {
      const stats: ExceptionListStats = await read(EVERY_EXCEPTION);

      expect(execute).toHaveBeenCalledTimes(1);
      expect(stats.items).toEqual(EVERY_ANSWER);
    });

    test("the older analyzer answers the same", async () => {
      if (!older) {
        return;
      }

      use(older);

      expect((await read(EVERY_EXCEPTION)).items).toEqual(EVERY_ANSWER);
      expect(execute).toHaveBeenCalledTimes(1);
    });

    test("the trend read alone, sent when the one read is refused for its userId column, draws the same trends and leaves the users unknown", async () => {
      execute.mockImplementationOnce(async () => {
        throw userIdMissing();
      });

      const stats: ExceptionListStats = await read(EVERY_EXCEPTION);

      // Refused, then the trend alone.
      expect(execute).toHaveBeenCalledTimes(2);
      expect(stats.items).toEqual(
        EVERY_ANSWER.map((item: ExceptionListStats["items"][number]) => {
          return {
            ...item,
            affectedUsers: null,
            hiddenUsers: 0,
            hiddenUserOccurrences: 0,
          };
        }),
      );
    });

    test("an exception merged into another counts there in the one read too", async () => {
      mergedMembers = [
        group(
          "30000000-0000-4000-8000-0000000000c6",
          "checkout-merged-fp",
          checkoutServiceId,
          CHECKOUT,
        ),
      ];

      const stats: ExceptionListStats = await read([CHECKOUT]);

      expect(execute).toHaveBeenCalledTimes(1);
      expect(stats.items[0]).toEqual({
        ...EVERY_ANSWER[0]!,
        // ana counts once; eve joins her.
        affectedUsers: 5,
        trend: trendOf({ 0: 2, 2: 2, 5: 3, 23: 2 }),
      });
    });
  });

  /*
   * An install whose table has not gained the userId column yet: the
   * schema sync adds it, and a new release's pods can read before the sync
   * ran. The one read is refused there, by either analyzer, and the list
   * keeps its charts.
   */
  describe("a table without the userId column yet", () => {
    const withoutUserId: string = `${database}_before_user_id`;
    let tables: Array<Connection> = [];

    beforeAll(async (): Promise<void> => {
      const current: Connection = await connect({
        ...options,
        database: withoutUserId,
      });
      await createTable(current.client, current.clickhouse, withoutUserId, {
        withoutUserId: true,
      });

      use(current);
      await ExceptionInstanceService.insertJsonRows(
        occurrences.map((fixture: OccurrenceFixture): JSONObject => {
          const row: JSONObject = occurrenceRow(fixture);
          delete row["userId"];
          return row;
        }),
        { clickhouseSettings: { wait_for_async_insert: 1 } },
      );
      use({ clickhouse, client });

      tables = [current];

      const setting: string | null = await olderAnalyzerSetting(current.client);

      if (setting) {
        tables.push(
          await connect(
            withOlderAnalyzer({ ...options, database: withoutUserId }, setting),
          ),
        );
      }
    });

    afterAll(async (): Promise<void> => {
      use({ clickhouse, client });

      for (const table of tables) {
        await table.client.close();
      }

      await client.command({
        query: `DROP DATABASE IF EXISTS ${withoutUserId}`,
      });
    });

    beforeEach(() => {
      findBy.mockImplementation((async (args: {
        query: Record<string, unknown>;
      }) => {
        if ("mergedIntoTelemetryExceptionId" in args.query) {
          return [];
        }

        return everyGroup();
      }) as never);
    });

    afterEach(() => {
      use({ clickhouse, client });
    });

    test("is refused the one read, then reads the trend alone: the same trends, and users unknown, on either analyzer", async () => {
      expect(tables.length).toBeGreaterThan(0);

      for (const table of tables) {
        use(table);

        const execute: SpyInstance<
          typeof ExceptionInstanceService.executeQuery
        > = jest.spyOn(ExceptionInstanceService, "executeQuery");

        try {
          const stats: ExceptionListStats = await read(EVERY_EXCEPTION);

          expect(execute).toHaveBeenCalledTimes(2);
          expect(
            stats.items.map((item: ExceptionListStats["items"][number]) => {
              return [item.telemetryExceptionId, item.trend];
            }),
          ).toEqual(
            EVERY_ANSWER.map((item: ExceptionListStats["items"][number]) => {
              return [item.telemetryExceptionId, item.trend];
            }),
          );
          for (const item of stats.items) {
            expect(item.affectedUsers).toBeNull();
            expect(item.hiddenUsers).toBe(0);
            expect(item.hiddenUserOccurrences).toBe(0);
          }
        } finally {
          execute.mockRestore();
        }
      }
    });
  });
});

describe("the exceptions list's stats ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
