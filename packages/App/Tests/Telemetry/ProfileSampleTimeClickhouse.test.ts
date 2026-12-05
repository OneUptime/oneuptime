import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import ProfileStack from "Common/Models/AnalyticsModels/ProfileStack";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import {
  ClickhouseExecuteOptions,
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import crypto from "crypto";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * A read of one profile reads only when the profile ran (#12260),
 * against a real ClickHouse server.
 *
 * The profile page reads one profile's samples by its id: the flame
 * graph, the function list, a function's callers and callees, the pprof
 * download. ProfileSample is partitioned by the day and sorted by project
 * and time, and its profileId has only a bloom filter: a read by the id
 * alone opened every day of the retention and tested the filter of each
 * of the project's granules. Now the read looks the profile's own time up
 * in Profile first (ProfileAggregationService.getProfileSampleTime: the
 * first start to the last end of its rows, ten minutes either side) and
 * reads the samples of that time only.
 *
 * What must not change is what the page shows. So this suite stores a
 * fortnight of profiles as the ingest stores them - one a day every few
 * hours, and the profiles the page can be asked about: one of a few
 * seconds, one across a midnight, one with no end (its samples run on
 * past it), one whose end is before its start, one sent twice, one id an
 * agent gives three profiles on three days, samples whose profile row
 * never came, a profile past its retention, the same id in another
 * project, and an id never sent - and reads each both ways: by its id
 * alone, as before (the lookup answering "not found"), and over its time.
 * Every answer must be the same; the read over its time must open at most
 * the two days the profile ran in, where the read by id opened all
 * fourteen.
 *
 * The tables are made with 64-row granules, so a day holds several, as a
 * busy project's day holds thousands: the bloom filter tested in each is
 * the work the time saves.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ProfileSampleTimeClickhouse.test.ts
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

import ProfileAggregationService, {
  FlamegraphRequest,
  ProfileSampleTime,
} from "Common/Server/Services/ProfileAggregationService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";
import ProfileService from "Common/Server/Services/ProfileService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `profile_sample_time_test_${process.pid}_${Date.now()}`;

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// The fortnight the samples were taken over, every day of it in the past.
const DAYS: number = 14;
const firstDay: Date = new Date(
  Math.floor(Date.now() / DAY) * DAY - DAYS * DAY,
);

function at(
  day: number,
  hour: number,
  minute: number = 0,
  second: number = 0,
): Date {
  return new Date(
    firstDay.getTime() +
      day * DAY +
      hour * HOUR +
      minute * MINUTE +
      second * SECOND,
  );
}

function dateOnly(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date).substring(0, 10);
}

const keptUntil: string = dateOnly(OneUptimeDate.addRemoveDays(new Date(), 30));
const expiredOn: string = dateOnly(OneUptimeDate.addRemoveDays(new Date(), -2));

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012260",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022260",
);
const CHECKOUT: string = "6a1d2c3b-0000-4000-8000-0000000000c1";
const SEARCH: string = "6a1d2c3b-0000-4000-8000-0000000000c2";

// The profiles the page is asked about.
const ONE_DAY: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b3c";
const MIDNIGHT: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b4d";
const NO_END: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b5e";
const BACKWARDS: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b6f";
const SENT_TWICE: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b70";
// An id an agent gives every profile: three profiles, three days.
const ZERO_ID: string = "00000000000000000000000000000000";
const ORPHAN: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b81";
const EXPIRED: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2b92";
const NEVER_SENT: string = "5e0b7c1a9d2f4e6b8a3c5d7e9f1a2ba3";

const TRACE_ID: string = "0af7651916cd43dd8448eb211c80319c";
const SPAN_ID: string = "b7ad6b7169203331";

// A stack's hash as OtelProfilesIngestService stores it.
function stackHash(frames: Array<string>): string {
  return crypto.createHash("sha256").update(frames.join("|")).digest("hex");
}

interface StackFixture {
  frames: Array<string>;
  types: Array<string>;
}

function typed(frames: Array<string>, type: string): StackFixture {
  return {
    frames,
    types: frames.map((): string => {
      return type;
    }),
  };
}

// The runtime's JSON.parse under checkout's own order parser.
const PARSE_ORDER: StackFixture = typed(
  [
    "JSON.parse@node:internal/json:1",
    "parseOrder@/app/src/orders/parse.ts:88",
    "handleCheckout@/app/src/routes/checkout.ts:40",
    "main@/app/src/server.ts:12",
  ],
  "v8js",
);
// The parser itself the leaf, called from elsewhere.
const PARSE_ORDER_ALONE: StackFixture = typed(
  ["parseOrder@/app/src/orders/parse.ts:97", "main@/app/src/server.ts:12"],
  "v8js",
);
const POOL_QUERY: StackFixture = typed(
  [
    "Socket.write@node:net:900",
    "Pool.query@/app/node_modules/pg/lib/pool.js:210",
    "handleCheckout@/app/src/routes/checkout.ts:40",
    "main@/app/src/server.ts:12",
  ],
  "v8js",
);
const SYSCALL: StackFixture = typed(
  ["do_syscall_64", "entry_SYSCALL_64_after_hwframe"],
  "kernel",
);

function generatedStack(index: number): StackFixture {
  return typed(
    [
      `work${index}@/app/src/gen/file${index % 17}.go:${(index % 40) + 1}`,
      `dispatch@/app/src/gen/dispatch.go:${(index % 13) + 1}`,
      "main@/app/src/main.go:10",
    ],
    "go",
  );
}

interface SampleFixture {
  stack: StackFixture;
  value: number;
  time: Date;
  profileType?: string | undefined;
  spanId?: string | undefined;
}

interface ProfileFixture {
  profileId: string;
  service: string;
  startTime: Date;
  endTime: Date;
  project?: ObjectID | undefined;
  // Its rows in Profile: one; two when sent twice; none when it never came.
  rows?: number | undefined;
  retentionDate?: string | undefined;
  samples: Array<SampleFixture>;
}

// `count` samples spread over `seconds` from `start`, the stacks taking turns.
function spread(data: {
  start: Date;
  seconds: number;
  count: number;
  stacks: Array<StackFixture>;
  value: number;
}): Array<SampleFixture> {
  const list: Array<SampleFixture> = [];

  for (let index: number = 0; index < data.count; index++) {
    list.push({
      stack: data.stacks[index % data.stacks.length]!,
      value: data.value + index * 13,
      time: new Date(
        data.start.getTime() +
          Math.floor(
            (index * data.seconds * SECOND) / Math.max(1, data.count - 1),
          ),
      ),
    });
  }

  return list;
}

function profiles(): Array<ProfileFixture> {
  const list: Array<ProfileFixture> = [];

  // Every day, a profile every four hours: what the read must not open.
  for (let day: number = 0; day < DAYS; day++) {
    for (const hour of [1, 5, 9, 13, 17, 21]) {
      const start: Date = at(day, hour);

      list.push({
        profileId: `background-${day}-${hour}`,
        service: hour % 2 === 1 && day % 2 === 0 ? CHECKOUT : SEARCH,
        startTime: start,
        endTime: new Date(start.getTime() + 30 * SECOND),
        samples: spread({
          start,
          seconds: 30,
          count: 40,
          stacks: [
            PARSE_ORDER,
            generatedStack(day + hour),
            generatedStack(day * hour),
            POOL_QUERY,
          ],
          value: 5_000,
        }),
      });
    }
  }

  // A few seconds, the profile page's usual one.
  const oneDayStart: Date = at(6, 10);
  const oneDaySamples: Array<SampleFixture> = [
    ...spread({
      start: oneDayStart,
      seconds: 45,
      count: 120,
      stacks: [
        PARSE_ORDER,
        PARSE_ORDER_ALONE,
        POOL_QUERY,
        SYSCALL,
        generatedStack(1),
        generatedStack(2),
        generatedStack(3),
      ],
      value: 10_000,
    }),
    // A sample with no time of its own is stored at its profile's start.
    { stack: PARSE_ORDER, value: 77_777, time: oneDayStart },
    // Allocations of the same profile: a profile type filter leaves them out.
    {
      stack: PARSE_ORDER_ALONE,
      value: 900_000,
      time: new Date(oneDayStart.getTime() + 10 * SECOND),
      profileType: "alloc_space",
    },
  ];
  // Some of its samples name a span of a trace.
  oneDaySamples.forEach((sample: SampleFixture, index: number) => {
    if (index % 4 === 0) {
      sample.spanId = SPAN_ID;
    }
  });
  list.push({
    profileId: ONE_DAY,
    service: CHECKOUT,
    startTime: oneDayStart,
    endTime: new Date(oneDayStart.getTime() + 45 * SECOND),
    samples: oneDaySamples,
  });

  // Across a midnight: two days.
  const midnightStart: Date = at(8, 23, 59, 40);
  list.push({
    profileId: MIDNIGHT,
    service: SEARCH,
    startTime: midnightStart,
    endTime: new Date(midnightStart.getTime() + 40 * SECOND),
    samples: spread({
      start: midnightStart,
      seconds: 40,
      count: 60,
      stacks: [PARSE_ORDER, generatedStack(4), SYSCALL],
      value: 20_000,
    }),
  });

  // No end sent: stored at its start, its samples a minute past it.
  const noEndStart: Date = at(3, 12);
  list.push({
    profileId: NO_END,
    service: CHECKOUT,
    startTime: noEndStart,
    endTime: noEndStart,
    samples: spread({
      start: noEndStart,
      seconds: 59,
      count: 50,
      stacks: [PARSE_ORDER, generatedStack(5)],
      value: 30_000,
    }),
  });

  // An end before its start: its samples between the two.
  list.push({
    profileId: BACKWARDS,
    service: SEARCH,
    startTime: at(11, 8, 0, 30),
    endTime: at(11, 8, 0, 0),
    samples: spread({
      start: at(11, 8, 0, 0),
      seconds: 30,
      count: 30,
      stacks: [PARSE_ORDER_ALONE, generatedStack(6)],
      value: 40_000,
    }),
  });

  // Sent twice: two rows, every sample twice.
  const twiceStart: Date = at(4, 15);
  const twiceSamples: Array<SampleFixture> = spread({
    start: twiceStart,
    seconds: 30,
    count: 30,
    stacks: [PARSE_ORDER, POOL_QUERY],
    value: 50_000,
  });
  list.push({
    profileId: SENT_TWICE,
    service: CHECKOUT,
    startTime: twiceStart,
    endTime: new Date(twiceStart.getTime() + 30 * SECOND),
    rows: 2,
    samples: [...twiceSamples, ...twiceSamples],
  });

  // One id, three profiles, three days, two services.
  [
    { day: 1, service: SEARCH },
    { day: 7, service: CHECKOUT },
    { day: 12, service: SEARCH },
  ].forEach((entry: { day: number; service: string }, index: number) => {
    const start: Date = at(entry.day, 6);
    list.push({
      profileId: ZERO_ID,
      service: entry.service,
      startTime: start,
      endTime: new Date(start.getTime() + 20 * SECOND),
      samples: spread({
        start,
        seconds: 20,
        count: 25,
        stacks: [PARSE_ORDER, generatedStack(10 + index)],
        value: 60_000 + index * 1_000,
      }),
    });
  });

  // Samples whose profile row never came.
  list.push({
    profileId: ORPHAN,
    service: CHECKOUT,
    startTime: at(5, 9),
    endTime: at(5, 9, 0, 20),
    rows: 0,
    samples: spread({
      start: at(5, 9),
      seconds: 20,
      count: 20,
      stacks: [PARSE_ORDER, generatedStack(7)],
      value: 70_000,
    }),
  });

  // Past its retention: nothing to read either way.
  list.push({
    profileId: EXPIRED,
    service: CHECKOUT,
    startTime: at(2, 14),
    endTime: at(2, 14, 0, 30),
    retentionDate: expiredOn,
    samples: spread({
      start: at(2, 14),
      seconds: 30,
      count: 20,
      stacks: [PARSE_ORDER],
      value: 80_000,
    }),
  });

  // The page's profile's id in another project, days later: neither read's.
  list.push({
    profileId: ONE_DAY,
    service: CHECKOUT,
    project: otherProjectId,
    startTime: at(13, 3),
    endTime: at(13, 3, 0, 30),
    samples: spread({
      start: at(13, 3),
      seconds: 30,
      count: 20,
      stacks: [PARSE_ORDER, SYSCALL],
      value: 9_000_000_000,
    }),
  });

  return list;
}

// Profile's row, as OtelProfilesIngestService writes it.
function profileRow(profile: ProfileFixture): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    projectId: (profile.project || projectId).toString(),
    primaryEntityId: profile.service,
    primaryEntityType: "Service",
    profileId: profile.profileId,
    traceId: "",
    spanId: "",
    startTime: OneUptimeDate.toClickhouseDateTime(profile.startTime),
    endTime: OneUptimeDate.toClickhouseDateTime(profile.endTime),
    durationNano: String(
      Math.max(0, profile.endTime.getTime() - profile.startTime.getTime()) *
        1_000_000,
    ),
    profileType: "cpu",
    unit: "nanoseconds",
    sampleCount: profile.samples.length,
    retentionDate: profile.retentionDate || keptUntil,
  };
}

// A sample's row, as OtelProfilesIngestService writes it.
function sampleRow(profile: ProfileFixture, sample: SampleFixture): JSONObject {
  return {
    _id: ObjectID.generate().toString(),
    projectId: (profile.project || projectId).toString(),
    primaryEntityId: profile.service,
    primaryEntityType: "Service",
    profileId: profile.profileId,
    traceId: sample.spanId ? TRACE_ID : "",
    spanId: sample.spanId || "",
    time: OneUptimeDate.toClickhouseDateTime(sample.time),
    timeUnixNano: String(sample.time.getTime() * 1_000_000),
    stacktrace: sample.stack.frames,
    stacktraceHash: stackHash(sample.stack.frames),
    frameTypes: sample.stack.types,
    value: String(sample.value),
    profileType: sample.profileType || "cpu",
    retentionDate: profile.retentionDate || keptUntil,
  };
}

// ------------------------------------------------------------------

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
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
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = 64`,
    query_params: columns.query_params,
  });
}

async function connect(): Promise<{
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}> {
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
    request_timeout: 120000,
  };

  const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
  const client: ClickhouseClient = await clickhouse.connect(options);

  return { clickhouse, client };
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
}

// The ProfileSample statements a read sends.
function recordSampleStatements(): Array<Statement> {
  const sent: Array<Statement> = [];
  const executeQuery: typeof ProfileSampleService.executeQuery =
    ProfileSampleService.executeQuery.bind(ProfileSampleService);

  jest
    .spyOn(ProfileSampleService, "executeQuery")
    .mockImplementation(
      async (
        statement: Statement | string,
        options?: ClickhouseExecuteOptions,
      ): Promise<Results> => {
        sent.push(statement as Statement);
        return await executeQuery(statement, options);
      },
    );

  return sent;
}

// Each read of one profile the page makes.
interface PageRead {
  name: string;
  read: (request: FlamegraphRequest) => Promise<unknown>;
}

const PAGE_READS: Array<PageRead> = [
  {
    name: "the flame graph",
    read: async (request: FlamegraphRequest): Promise<unknown> => {
      return await ProfileAggregationService.getFlamegraph(request);
    },
  },
  {
    name: "the function list",
    read: async (request: FlamegraphRequest): Promise<unknown> => {
      return await ProfileAggregationService.getFunctionList({
        ...request,
        sortBy: "selfValue",
        limit: 50,
      });
    },
  },
  {
    name: "parseOrder's callers and callees",
    read: async (request: FlamegraphRequest): Promise<unknown> => {
      return await ProfileAggregationService.getFunctionFocus({
        ...request,
        functionName: "parseOrder",
        fileName: "/app/src/orders/parse.ts",
      });
    },
  },
];

// A read as it was: its profile's time "not found", so read by id alone.
async function readByIdAlone(
  pageRead: PageRead,
  request: FlamegraphRequest,
): Promise<unknown> {
  const spy: SpyInstance<
    typeof ProfileAggregationService.getProfileSampleTime
  > = jest
    .spyOn(ProfileAggregationService, "getProfileSampleTime")
    .mockResolvedValue(null);

  try {
    return await pageRead.read(request);
  } finally {
    spy.mockRestore();
  }
}

function ids(...values: Array<string>): Array<ObjectID> {
  return values.map((value: string): ObjectID => {
    return new ObjectID(value);
  });
}

// What a page shows of a read, the samples' whole value with it.
function totalOf(answer: unknown): number {
  const record: JSONObject = answer as JSONObject;

  if (record["flamegraph"]) {
    return Number((record["flamegraph"] as JSONObject)["totalValue"] || 0);
  }

  return Number(record["windowTotal"] || 0);
}

/*
 * The index analysis of each read of the sample table a statement makes,
 * as EXPLAIN reports it: the parts its time selects (Min-Max), of how many,
 * and the granules whose profile id filter it tests (Skip).
 */
interface SampleTableRead {
  partsSelected: number;
  partsInTable: number;
  granulesTested: number;
}

function sampleTableReads(plan: unknown, into: Array<SampleTableRead>): void {
  if (Array.isArray(plan)) {
    for (const item of plan) {
      sampleTableReads(item, into);
    }

    return;
  }

  if (!plan || typeof plan !== "object") {
    return;
  }

  const node: JSONObject = plan as JSONObject;

  if (
    node["Node Type"] === "ReadFromMergeTree" &&
    String(node["Description"] || "").endsWith(new ProfileSample().tableName)
  ) {
    const indexes: Array<JSONObject> = (node["Indexes"] ||
      []) as Array<JSONObject>;
    const minMax: JSONObject | undefined = indexes.find(
      (index: JSONObject): boolean => {
        return index["Type"] === "Min-Max";
      },
    );
    const skip: JSONObject | undefined = indexes.find(
      (index: JSONObject): boolean => {
        return index["Type"] === "Skip" && index["Name"] === "idx_profile_id";
      },
    );

    into.push({
      partsSelected: Number(minMax?.["Selected Parts"]),
      partsInTable: Number(minMax?.["Initial Parts"]),
      granulesTested: Number(skip?.["Initial Granules"]),
    });
  }

  for (const value of Object.values(node)) {
    sampleTableReads(value, into);
  }
}

integration("A read of one profile reads only when the profile ran", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const original: Map<unknown, ServiceConnection> = new Map();

  async function explain(
    statement: Statement,
  ): Promise<Array<SampleTableRead>> {
    const result: { json: () => Promise<unknown> } = (await client.query({
      query: `EXPLAIN json = 1, indexes = 1 ${statement.query}`,
      query_params: statement.query_params,
      format: "JSONEachRow",
    })) as never;
    const rows: Array<{ explain: string }> = (await result.json()) as Array<{
      explain: string;
    }>;
    const reads: Array<SampleTableRead> = [];

    for (const row of rows) {
      sampleTableReads(JSON.parse(row.explain), reads);
    }

    return reads;
  }

  async function activeParts(table: string): Promise<number> {
    const result: { json: () => Promise<unknown> } = (await client.query({
      query: `SELECT count() AS parts, uniqExact(partition) AS partitions FROM system.parts WHERE database = {database:String} AND table = {table:String} AND active`,
      query_params: { database, table },
      format: "JSONEachRow",
    })) as never;
    const rows: Array<{ parts: string; partitions: string }> =
      (await result.json()) as Array<{ parts: string; partitions: string }>;

    // One part a day: the parts an EXPLAIN counts are the days.
    expect(Number(rows[0]!.parts)).toBe(Number(rows[0]!.partitions));

    return Number(rows[0]!.parts);
  }

  beforeAll(async (): Promise<void> => {
    ({ clickhouse, client } = await connect());

    await createTable(client, clickhouse, Profile);
    await createTable(client, clickhouse, ProfileSample);
    // The stored stacks the reads join (#12234): none, every sample carries its frames.
    await createTable(client, clickhouse, ProfileStack);

    for (const service of [ProfileService, ProfileSampleService]) {
      original.set(service, {
        database: service.database,
        databaseClient: service.databaseClient,
      });
      service.database = clickhouse;
      service.databaseClient = client;
    }

    const all: Array<ProfileFixture> = profiles();

    await client.insert({
      table: `${database}.${new Profile().tableName}`,
      values: all.flatMap((profile: ProfileFixture): Array<JSONObject> => {
        return Array.from({ length: profile.rows ?? 1 }, () => {
          return profileRow(profile);
        });
      }),
      format: "JSONEachRow",
    });

    // One insert: one part a day.
    await client.insert({
      table: `${database}.${new ProfileSample().tableName}`,
      values: all.flatMap((profile: ProfileFixture): Array<JSONObject> => {
        return profile.samples.map((sample: SampleFixture): JSONObject => {
          return sampleRow(profile, sample);
        });
      }),
      format: "JSONEachRow",
    });
  });

  afterAll(async (): Promise<void> => {
    for (const [service, connection] of original) {
      Object.assign(service as Record<string, unknown>, connection);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the fixture: a fortnight of samples, a part a day", async () => {
    expect(await activeParts(new ProfileSample().tableName)).toBe(DAYS);
  });

  test.each([
    {
      name: "a few seconds",
      profileId: ONE_DAY,
      from: at(6, 10),
      to: at(6, 10, 0, 45),
    },
    {
      name: "across a midnight",
      profileId: MIDNIGHT,
      from: at(8, 23, 59, 40),
      to: at(9, 0, 0, 20),
    },
    {
      name: "no end: its start",
      profileId: NO_END,
      from: at(3, 12),
      to: at(3, 12),
    },
    {
      name: "an end before its start: both",
      profileId: BACKWARDS,
      from: at(11, 8, 0, 0),
      to: at(11, 8, 0, 30),
    },
    {
      name: "sent twice",
      profileId: SENT_TWICE,
      from: at(4, 15),
      to: at(4, 15, 0, 30),
    },
    {
      name: "an id three profiles have: the first's start to the last's end",
      profileId: ZERO_ID,
      from: at(1, 6),
      to: at(12, 6, 0, 20),
    },
    {
      name: "past its retention: still its own",
      profileId: EXPIRED,
      from: at(2, 14),
      to: at(2, 14, 0, 30),
    },
  ])(
    "a profile's time, $name, ten minutes either side",
    async (entry: { profileId: string; from: Date; to: Date }) => {
      expect(
        await ProfileAggregationService.getProfileSampleTime({
          projectId,
          profileId: entry.profileId,
        }),
      ).toEqual({
        startTime: new Date(entry.from.getTime() - 10 * MINUTE),
        endTime: new Date(entry.to.getTime() + 10 * MINUTE),
      });
    },
  );

  test("no time for samples whose profile never came, an id never sent, or a profile in services the read leaves out", async () => {
    for (const request of [
      { projectId, profileId: ORPHAN },
      { projectId, profileId: NEVER_SENT },
      { projectId, profileId: ONE_DAY, serviceIds: ids(SEARCH) },
      { projectId, profileId: ONE_DAY, excludedServiceIds: ids(CHECKOUT) },
    ]) {
      expect(
        await ProfileAggregationService.getProfileSampleTime(request),
      ).toBeNull();
    }

    // The id's three profiles, in the one service the read keeps.
    expect(
      await ProfileAggregationService.getProfileSampleTime({
        projectId,
        profileId: ZERO_ID,
        serviceIds: ids(CHECKOUT),
      }),
    ).toEqual({
      startTime: new Date(at(7, 6).getTime() - 10 * MINUTE),
      endTime: new Date(at(7, 6, 0, 20).getTime() + 10 * MINUTE),
    });
  });

  const PROFILE_REQUESTS: Array<{
    name: string;
    request: Omit<FlamegraphRequest, "projectId">;
    // Whether the read finds samples: an empty answer proves little.
    hasSamples: boolean;
  }> = [
    {
      name: "a few seconds",
      request: { profileId: ONE_DAY },
      hasSamples: true,
    },
    {
      name: "across a midnight",
      request: { profileId: MIDNIGHT },
      hasSamples: true,
    },
    {
      name: "no end, its samples a minute past its start",
      request: { profileId: NO_END },
      hasSamples: true,
    },
    {
      name: "an end before its start",
      request: { profileId: BACKWARDS },
      hasSamples: true,
    },
    {
      name: "sent twice",
      request: { profileId: SENT_TWICE },
      hasSamples: true,
    },
    {
      name: "an id three profiles have",
      request: { profileId: ZERO_ID },
      hasSamples: true,
    },
    {
      name: "an id three profiles have, in one service",
      request: { profileId: ZERO_ID, serviceIds: ids(SEARCH) },
      hasSamples: true,
    },
    {
      name: "its CPU time",
      request: { profileId: ONE_DAY, profileTypes: ["cpu"] },
      hasSamples: true,
    },
    {
      name: "in its own service",
      request: { profileId: ONE_DAY, serviceIds: ids(CHECKOUT) },
      hasSamples: true,
    },
    {
      name: "every service but another",
      request: { profileId: ONE_DAY, excludedServiceIds: ids(SEARCH) },
      hasSamples: true,
    },
    {
      name: "a span of a trace",
      request: { profileId: ONE_DAY, traceId: TRACE_ID, spanIds: [SPAN_ID] },
      hasSamples: true,
    },
    {
      name: "a window's start of its own",
      request: { profileId: ONE_DAY, startTime: at(6, 10, 0, 20) },
      hasSamples: true,
    },
    {
      name: "in a service it is not in",
      request: { profileId: ONE_DAY, serviceIds: ids(SEARCH) },
      hasSamples: false,
    },
    {
      name: "samples whose profile never came",
      request: { profileId: ORPHAN },
      hasSamples: true,
    },
    {
      name: "past its retention",
      request: { profileId: EXPIRED },
      hasSamples: false,
    },
    {
      name: "an id never sent",
      request: { profileId: NEVER_SENT },
      hasSamples: false,
    },
  ];

  describe.each(PAGE_READS)("$name", (pageRead: PageRead) => {
    test.each(PROFILE_REQUESTS)(
      "shows what the read by id alone showed: $name",
      async (entry: {
        request: Omit<FlamegraphRequest, "projectId">;
        hasSamples: boolean;
      }) => {
        const request: FlamegraphRequest = { projectId, ...entry.request };

        const before: unknown = await readByIdAlone(pageRead, request);
        const after: unknown = await pageRead.read(request);

        expect(after).toEqual(before);
        expect(totalOf(before) > 0).toBe(entry.hasSamples);
      },
    );

    test("a profile of a few seconds opens its one day, where the read by id opened all fourteen", async () => {
      const request: FlamegraphRequest = { projectId, profileId: ONE_DAY };

      const sentBefore: Array<Statement> = recordSampleStatements();
      await readByIdAlone(pageRead, request);
      jest.restoreAllMocks();

      const sentAfter: Array<Statement> = recordSampleStatements();
      await pageRead.read(request);
      jest.restoreAllMocks();

      expect(sentAfter).toHaveLength(sentBefore.length);

      for (const statement of sentBefore) {
        const reads: Array<SampleTableRead> = await explain(statement);
        expect(reads.length).toBeGreaterThan(0);

        for (const read of reads) {
          expect(read.partsInTable).toBe(DAYS);
          expect(read.partsSelected).toBe(DAYS);
        }
      }

      for (const statement of sentAfter) {
        const reads: Array<SampleTableRead> = await explain(statement);
        expect(reads.length).toBeGreaterThan(0);

        for (const read of reads) {
          expect(read.partsInTable).toBe(DAYS);
          expect(read.partsSelected).toBe(1);
        }
      }

      const granulesBefore: number = (await explain(sentBefore[0]!))[0]!
        .granulesTested;
      const granulesAfter: number = (await explain(sentAfter[0]!))[0]!
        .granulesTested;

      // The id's filter tested in the profile's granules, not the fortnight's.
      expect(granulesAfter).toBeGreaterThan(0);
      expect(granulesAfter * 10).toBeLessThan(granulesBefore);
    });

    test("a profile across a midnight opens its two days", async () => {
      const sent: Array<Statement> = recordSampleStatements();
      await pageRead.read({ projectId, profileId: MIDNIGHT });
      jest.restoreAllMocks();

      for (const statement of sent) {
        for (const read of await explain(statement)) {
          expect(read.partsSelected).toBe(2);
        }
      }
    });
  });

  test("the pprof download's samples: the same rows over the profile's time", async () => {
    for (const profileId of [ONE_DAY, MIDNIGHT, NO_END, ZERO_ID, SENT_TWICE]) {
      const time: ProfileSampleTime | null =
        await ProfileAggregationService.getProfileSampleTime({
          projectId,
          profileId,
        });

      expect(time).not.toBeNull();

      const read: (bounded: boolean) => Promise<Array<string>> = async (
        bounded: boolean,
      ): Promise<Array<string>> => {
        const rows: Array<ProfileSample> = await ProfileSampleService.findBy({
          query: {
            projectId,
            profileId,
            ...(bounded && {
              time: new InBetween<Date>(time!.startTime, time!.endTime),
            }),
          },
          select: { stacktrace: true, value: true, labels: true },
          limit: 50000,
          skip: 0,
          sort: { value: SortOrder.Descending },
          props: { isRoot: true },
        });

        return rows
          .map((row: ProfileSample): string => {
            return JSON.stringify([row.value, row.stacktrace, row.labels]);
          })
          .sort();
      };

      const before: Array<string> = await read(false);
      const after: Array<string> = await read(true);

      expect(before.length).toBeGreaterThan(0);
      expect(after).toEqual(before);
    }
  });
});

// ------------------------------------------------------------------

describe("ClickHouse availability guard", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["CI"] && !endpoint) {
      throw new Error(
        "TEST_CLICKHOUSE_URL is not set under CI: the profile sample time suite above did not run. The App Test workflow starts a ClickHouse service for it; make sure it still does.",
      );
    }
  });
});
