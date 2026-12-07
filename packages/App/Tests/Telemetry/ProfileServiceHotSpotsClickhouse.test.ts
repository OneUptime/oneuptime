import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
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
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES } from "Common/Types/Telemetry/ProfileServiceHotSpotsApi";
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

/*
 * ------------------------------------------------------------------
 * The Profiles overview's service hot spots, every service in one read
 * (#12259), against a real ClickHouse server.
 *
 * With several services profiled and none picked, the overview's services
 * card says where each of the busiest services' own time goes. It sent a
 * function list read per service - sorted by self time, limited to one
 * function - each two statements over the same window, each decompressing
 * nearly all of the window's stacks again (the samples are sorted by time
 * before service). getServiceHotSpots reads every service at once, in two
 * statements: each service's heaviest stacks, ranked per service, and each
 * service's window total.
 *
 * What must not change is what each service's line says. So this suite
 * stores samples as the ingest stores them - a service with more unique
 * stacks than a read keeps, a stack two services share, one stack under two
 * sets of frame types, a service with only kernel frames, a service with
 * only another profile type, a service not asked for, and samples of
 * another project, outside the window, of another type and past their
 * retention - and reads them both ways: each service's own function list,
 * as the overview read them, and all at once. Every answer must be the
 * same, from two statements. Each service's stacks are counted into its
 * functions in ClickHouse (#12518), so the read returns at most each
 * service's first function and its ten own-code leaders.
 *
 * The busy hour at the bottom measures the work: six services' hot spots
 * read per service (twelve statements) and at once (two).
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ProfileServiceHotSpotsClickhouse.test.ts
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
  FUNCTION_LIST_OWN_CODE_LEADERS,
  FunctionListResult,
  ServiceHotSpotsItem,
  ServiceHotSpotsRequest,
} from "Common/Server/Services/ProfileAggregationService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `profile_service_hot_spots_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// What a read keeps of a service (ProfileAggregationService.MAX_STACK_FETCH).
const MAX_STACK_FETCH: number = 10000;
// checkout's unique generated stacks: more than a read keeps.
const GENERATED_STACKS: number = MAX_STACK_FETCH + 150;

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012259",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022259",
);
// More unique stacks than a read keeps, the runtime's code at their leaves.
const CHECKOUT: string = "6a1d2c3b-0000-4000-8000-0000000000c1";
// Its own code leads; shares a stack with checkout.
const SEARCH: string = "6a1d2c3b-0000-4000-8000-0000000000c2";
// Only another profile type in the window.
const BILLING: string = "6a1d2c3b-0000-4000-8000-0000000000c3";
// Only kernel frames: no code of its own ran.
const MAILER: string = "6a1d2c3b-0000-4000-8000-0000000000c4";
// Never asked for: its heavy stacks must count toward nobody.
const OTHER: string = "6a1d2c3b-0000-4000-8000-0000000000c9";

const windowStart: Date = new Date(
  Math.floor(Date.now() / HOUR) * HOUR - 3 * HOUR,
);
const windowEnd: Date = new Date(windowStart.getTime() + HOUR);

function dateOnly(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date).substring(0, 10);
}

const keptUntil: string = dateOnly(OneUptimeDate.addRemoveDays(new Date(), 30));
const expiredOn: string = dateOnly(OneUptimeDate.addRemoveDays(new Date(), -2));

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
// The parser at another line, its own frame the leaf.
const PARSE_ORDER_LATER_LINE: StackFixture = typed(
  ["parseOrder@/app/src/orders/parse.ts:97", "main@/app/src/server.ts:12"],
  "v8js",
);
// A library under the handler.
const POOL_QUERY: StackFixture = typed(
  [
    "Socket.write@node:net:900",
    "Pool.query@/app/node_modules/pg/lib/pool.js:210",
    "handleCheckout@/app/src/routes/checkout.ts:40",
    "main@/app/src/server.ts:12",
  ],
  "v8js",
);
// The same frames as another profiler types them: two stacks.
const PARSE_ORDER_AS_NATIVE: StackFixture = typed(PARSE_ORDER.frames, "native");
const SEARCH_RANK: StackFixture = typed(
  ["rankResults@/app/src/search/rank.go:12", "main@/app/src/main.go:10"],
  "go",
);
const SEARCH_SORT: StackFixture = typed(
  [
    "sort.Slice@/usr/local/go/src/sort/slice.go:20",
    "rankResults@/app/src/search/rank.go:30",
    "main@/app/src/main.go:10",
  ],
  "go",
);
// Kernel frames name no file.
const SYSCALL: StackFixture = typed(
  ["do_syscall_64", "entry_SYSCALL_64_after_hwframe"],
  "kernel",
);
const EMPTY: StackFixture = { frames: [], types: [] };

function generatedStack(index: number): StackFixture {
  return typed(
    [
      `work${index}@/app/src/gen/file${index % 97}.go:${(index % 400) + 1}`,
      `dispatch@/app/src/gen/dispatch.go:${(index % 13) + 1}`,
      "main@/app/src/main.go:10",
    ],
    "go",
  );
}

interface SampleFixture {
  service: string;
  stack: StackFixture;
  value: number;
  time?: Date | undefined;
  project?: ObjectID | undefined;
  profileType?: string | undefined;
  retentionDate?: string | undefined;
}

function sampleRow(sample: SampleFixture, index: number): JSONObject {
  return {
    projectId: (sample.project || projectId).toString(),
    primaryEntityId: sample.service,
    primaryEntityType: "Service",
    profileId: `profile-${index % 40}`,
    traceId: "",
    spanId: "",
    time: OneUptimeDate.toClickhouseDateTime64(
      sample.time ||
        new Date(windowStart.getTime() + ((index * 7919) % (HOUR - MINUTE))),
    ),
    timeUnixNano: "0",
    stacktrace: sample.stack.frames,
    stacktraceHash: stackHash(sample.stack.frames),
    frameTypes: sample.stack.types,
    value: String(sample.value),
    profileType: sample.profileType || "cpu",
    retentionDate: sample.retentionDate || keptUntil,
  };
}

/*
 * Every stack's total distinct within its service, so the heaviest first is
 * one order and the cut at 10,000 one set, whichever way the rows are read.
 */
function samples(): Array<SampleFixture> {
  const list: Array<SampleFixture> = [];

  [
    PARSE_ORDER,
    PARSE_ORDER_LATER_LINE,
    POOL_QUERY,
    PARSE_ORDER_AS_NATIVE,
    EMPTY,
  ].forEach((stack: StackFixture, index: number) => {
    // A named stack in three samples.
    for (let part: number = 0; part < 3; part++) {
      list.push({
        service: CHECKOUT,
        stack,
        value: 1_000_000 * (index + 1) + part,
      });
    }
  });

  for (let index: number = 0; index < GENERATED_STACKS; index++) {
    const stack: StackFixture = generatedStack(index);

    // Some in two samples: the same stack, its total their sum.
    if (index % 5 === 0) {
      list.push({ service: CHECKOUT, stack, value: index + 1 });
      list.push({ service: CHECKOUT, stack, value: 100_000 + index * 3 });
    } else {
      list.push({ service: CHECKOUT, stack, value: 100_000 + index * 3 + 1 });
    }
  }

  // search: its own code leads; a stack of checkout's, under it too.
  list.push({ service: SEARCH, stack: SEARCH_RANK, value: 900_000 });
  list.push({ service: SEARCH, stack: SEARCH_RANK, value: 1_000 });
  list.push({ service: SEARCH, stack: SEARCH_SORT, value: 700_000 });
  list.push({ service: SEARCH, stack: PARSE_ORDER, value: 66_666 });

  for (let index: number = 0; index < 30; index++) {
    list.push({
      service: SEARCH,
      stack: generatedStack(index),
      value: 50_000 + index * 7,
    });
  }

  // mailer: only the kernel's code.
  list.push({ service: MAILER, stack: SYSCALL, value: 40_000 });
  list.push({
    service: MAILER,
    stack: typed(["schedule", "do_syscall_64"], "kernel"),
    value: 30_000,
  });

  // billing: only allocations in the window.
  list.push({
    service: BILLING,
    stack: typed(["invoice@/app/src/invoice.go:3"], "go"),
    value: 5_000,
    profileType: "alloc_space",
  });

  // None of these is any read's: each would be the heaviest stack if it were.
  const heavy: number = 9_000_000_000;
  list.push({ service: OTHER, stack: generatedStack(3), value: heavy });
  list.push({ service: OTHER, stack: SEARCH_RANK, value: heavy });
  list.push({
    service: CHECKOUT,
    stack: generatedStack(5),
    value: heavy,
    project: otherProjectId,
  });
  list.push({
    service: CHECKOUT,
    stack: generatedStack(6),
    value: heavy,
    time: new Date(windowStart.getTime() - 30 * MINUTE),
  });
  list.push({
    service: SEARCH,
    stack: generatedStack(7),
    value: heavy,
    time: new Date(windowEnd.getTime() + 30 * MINUTE),
  });
  list.push({
    service: SEARCH,
    stack: generatedStack(8),
    value: heavy,
    profileType: "alloc_space",
  });
  list.push({
    service: CHECKOUT,
    stack: generatedStack(9),
    value: heavy,
    retentionDate: expiredOn,
  });

  return list;
}

// ------------------------------------------------------------------

/*
 * The samples' table, and the stored stacks' the reads join (#12234):
 * empty, every sample here carries its frames.
 */
async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  databaseName: string,
): Promise<void> {
  for (const modelType of [ProfileSample, ProfileStack] as Array<{
    new (): AnalyticsBaseModel;
  }>) {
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
      query: `CREATE TABLE ${databaseName}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });
  }
}

async function connect(databaseName: string): Promise<{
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
    database: databaseName,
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

type BuildStatement = (request: FlamegraphRequest) => Statement;

function builder(name: string): BuildStatement {
  return (
    ProfileAggregationService as unknown as Record<string, BuildStatement>
  )[name]!.bind(ProfileAggregationService);
}

const buildServiceStacksSelect: BuildStatement = builder(
  "buildServiceStacksSelect",
);
const buildGroupedStackQuery: BuildStatement = builder(
  "buildGroupedStackQuery",
);

async function rowsOf(statement: Statement): Promise<Array<JSONObject>> {
  const result: Results = await ProfileSampleService.executeQuery(statement);
  const answer: { data?: Array<JSONObject> } = (await result.json()) as {
    data?: Array<JSONObject>;
  };

  return answer.data || [];
}

/*
 * The ProfileSample statements a read sends, each under a query id of its
 * own so system.query_log can say what each cost, and the rows each
 * answered.
 */
interface SentStatements {
  queryIds: Array<string>;
  queries: Array<string>;
  answers: Array<Array<JSONObject>>;
}

function recordStatements(prefix: string): SentStatements {
  const sent: SentStatements = { queryIds: [], queries: [], answers: [] };
  const executeQuery: typeof ProfileSampleService.executeQuery =
    ProfileSampleService.executeQuery.bind(ProfileSampleService);

  jest
    .spyOn(ProfileSampleService, "executeQuery")
    .mockImplementation(
      async (
        statement: Statement | string,
        options?: ClickhouseExecuteOptions,
      ): Promise<Results> => {
        const index: number = sent.queryIds.length;
        const queryId: string = `${prefix}_${index}`;

        sent.queryIds.push(queryId);
        sent.queries.push(
          typeof statement === "string" ? statement : statement.query,
        );

        const result: Results = await executeQuery(statement, {
          ...(options || {}),
          queryId,
        });
        const answer: { data?: Array<JSONObject> } = (await result.json()) as {
          data?: Array<JSONObject>;
        };

        sent.answers[index] = answer.data || [];

        return {
          json: async (): Promise<unknown> => {
            return answer;
          },
        } as unknown as Results;
      },
    );

  return sent;
}

// The rows of the statement that counted the services' functions.
function functionRowsOf(sent: SentStatements): Array<JSONObject> {
  const index: number = sent.queries.findIndex((query: string): boolean => {
    return query.includes("AS sortRank");
  });

  expect(index).toBeGreaterThanOrEqual(0);
  return sent.answers[index]!;
}

// How many stacks the read kept of each service, as its rows say.
function keptStacksOf(rows: Array<JSONObject>): Record<string, number> {
  const kept: Record<string, number> = {};

  for (const row of rows) {
    kept[String(row["serviceId"])] = Number(row["keptStacks"]);
  }

  return kept;
}

/*
 * What the overview read before #12259: each service's own function list,
 * sorted by self time and limited to one function, all at once.
 */
async function readPerService(
  request: ServiceHotSpotsRequest,
): Promise<Array<ServiceHotSpotsItem>> {
  return await Promise.all(
    request.serviceIds.map(
      async (serviceId: ObjectID): Promise<ServiceHotSpotsItem> => {
        const answer: FunctionListResult =
          await ProfileAggregationService.getFunctionList({
            projectId: request.projectId,
            startTime: request.startTime,
            endTime: request.endTime,
            serviceIds: [serviceId],
            ...(request.excludedServiceIds !== undefined && {
              excludedServiceIds: request.excludedServiceIds,
            }),
            ...(request.profileTypes !== undefined && {
              profileTypes: request.profileTypes,
            }),
            ...(request.profileType !== undefined && {
              profileType: request.profileType,
            }),
            sortBy: "selfValue",
            limit: 1,
          });

        return { serviceId: serviceId.toString(), ...answer };
      },
    ),
  );
}

function ids(...values: Array<string>): Array<ObjectID> {
  return values.map((value: string): ObjectID => {
    return new ObjectID(value);
  });
}

const window: { startTime: Date; endTime: Date } = {
  startTime: windowStart,
  endTime: windowEnd,
};

integration("The Profiles overview's service hot spots, read at once", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;

  beforeAll(async (): Promise<void> => {
    ({ clickhouse, client } = await connect(database));

    await createTable(client, clickhouse, database);

    original = {
      database: ProfileSampleService.database,
      databaseClient: ProfileSampleService.databaseClient,
    };

    ProfileSampleService.database = clickhouse;
    ProfileSampleService.databaseClient = client;

    await client.insert({
      table: `${database}.${new ProfileSample().tableName}`,
      values: samples().map(sampleRow),
      format: "JSONEachRow",
    });
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(ProfileSampleService, original);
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

  test("the fixture: checkout has more unique stacks in the window than a read keeps", async () => {
    const rows: Array<JSONObject> = await rowsOf(
      buildGroupedStackQuery({
        projectId,
        ...window,
        serviceIds: ids(CHECKOUT),
      }),
    );

    expect(rows).toHaveLength(MAX_STACK_FETCH);
  });

  test.each([
    {
      name: "the card's services, CPU time",
      request: {
        serviceIds: ids(CHECKOUT, SEARCH, MAILER, BILLING),
        profileTypes: ["cpu"],
      },
    },
    {
      name: "the card's services, every profile type",
      request: { serviceIds: ids(CHECKOUT, SEARCH, MAILER, BILLING) },
    },
    {
      name: "a category's profile types",
      request: {
        serviceIds: ids(CHECKOUT, SEARCH, MAILER),
        profileTypes: ["cpu", "samples"],
      },
    },
    {
      name: "one profile type",
      request: { serviceIds: ids(SEARCH, CHECKOUT), profileType: "cpu" },
    },
    {
      name: "allocations",
      request: {
        serviceIds: ids(BILLING, SEARCH, CHECKOUT),
        profileTypes: ["alloc_space"],
      },
    },
    {
      name: "a service the reader may not read left out",
      request: {
        serviceIds: ids(CHECKOUT, SEARCH, MAILER),
        excludedServiceIds: ids(SEARCH),
      },
    },
    {
      name: "one service",
      request: { serviceIds: ids(MAILER) },
    },
    {
      name: "six services, two with nothing at all",
      request: {
        serviceIds: ids(
          CHECKOUT,
          SEARCH,
          MAILER,
          BILLING,
          "6a1d2c3b-0000-4000-8000-0000000000c5",
          "6a1d2c3b-0000-4000-8000-0000000000c6",
        ),
      },
    },
  ])(
    "each service's answer is its own function list's: $name",
    async (entry: { request: Partial<ServiceHotSpotsRequest> }) => {
      const request: ServiceHotSpotsRequest = {
        projectId,
        ...window,
        serviceIds: [],
        ...entry.request,
      };

      const before: Array<ServiceHotSpotsItem> = await readPerService(request);
      const after: Array<ServiceHotSpotsItem> =
        await ProfileAggregationService.getServiceHotSpots(request);

      expect(after).toEqual(before);
    },
  );

  test("what each line says: checkout's own parser, search's own ranking, mailer's busiest kernel frame, nothing for billing", async () => {
    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots({
        projectId,
        ...window,
        serviceIds: ids(CHECKOUT, SEARCH, MAILER, BILLING),
        profileTypes: ["cpu"],
      });

    const [checkout, search, mailer, billing] = answers as [
      ServiceHotSpotsItem,
      ServiceHotSpotsItem,
      ServiceHotSpotsItem,
      ServiceHotSpotsItem,
    ];

    // The runtime's JSON.parse leads checkout by self time; its parser leads its own code.
    expect(checkout.functions[0]!.functionName).toBe("JSON.parse");
    const parser: { functionName: string; lineNumber: number } | undefined =
      checkout.functions.find((item: { functionName: string }) => {
        return item.functionName === "parseOrder";
      });
    expect(parser!.lineNumber).toBe(88);
    expect(checkout.truncated).toBe(true);
    // Its samples in the window, not a sample of the other project, hour, type or the expired one.
    expect(checkout.windowSampleCount).toBe(
      5 * 3 + GENERATED_STACKS + Math.ceil(GENERATED_STACKS / 5),
    );

    expect(search.functions[0]!.functionName).toBe("rankResults");
    expect(search.functions[0]!.selfValue).toBe(901_000);
    expect(search.truncated).toBe(false);
    expect(search.windowSampleCount).toBe(4 + 30);

    expect(mailer.functions[0]!.functionName).toBe("do_syscall_64");
    expect(
      mailer.functions.every((item: { ownValue: number }) => {
        return item.ownValue === 0;
      }),
    ).toBe(true);

    expect(billing).toEqual({
      serviceId: BILLING,
      functions: [],
      windowTotal: 0,
      windowSampleCount: 0,
      truncated: false,
    });

    // The service never asked for counts toward none of them.
    for (const answer of answers) {
      expect(answer.windowTotal).toBeLessThan(9_000_000_000);
    }
  });

  test("each service's stack rows are the ones its own read keeps, heaviest first", async () => {
    const request: FlamegraphRequest = {
      projectId,
      ...window,
      serviceIds: ids(CHECKOUT, SEARCH, MAILER),
    };

    const rows: Array<JSONObject> = await rowsOf(
      buildServiceStacksSelect(request),
    );

    for (const serviceId of [CHECKOUT, SEARCH, MAILER]) {
      const own: Array<JSONObject> = await rowsOf(
        buildGroupedStackQuery({ ...request, serviceIds: ids(serviceId) }),
      );

      expect(own.length).toBeGreaterThan(0);
      expect(
        rows
          .filter((row: JSONObject): boolean => {
            return row["serviceId"] === serviceId;
          })
          .map((row: JSONObject): JSONObject => {
            // The hash the functions are met by (#12518), which the flame graph does not read.
            const stack: JSONObject = { ...row };
            delete stack["serviceId"];
            delete stack["stacktraceHash"];
            return stack;
          }),
      ).toEqual(own);
    }

    // checkout's parser under two sets of frame types: two rows, as its own read keeps them.
    expect(
      rows.filter((row: JSONObject): boolean => {
        return (
          row["serviceId"] === CHECKOUT &&
          JSON.stringify(row["stacktrace"]) ===
            JSON.stringify(PARSE_ORDER.frames)
        );
      }),
    ).toHaveLength(2);
  });

  test.each([1, 3, PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES])(
    "%i service(s): two statements, each service's stacks counted up to the read's cut, and at most its first function and ten leaders returned",
    async (count: number) => {
      const services: Array<string> = [
        CHECKOUT,
        SEARCH,
        MAILER,
        BILLING,
        "6a1d2c3b-0000-4000-8000-0000000000c5",
        "6a1d2c3b-0000-4000-8000-0000000000c6",
      ].slice(0, count);
      // The overview reads a kind of profile: CPU time here.
      const request: ServiceHotSpotsRequest = {
        projectId,
        ...window,
        serviceIds: ids(...services),
        profileTypes: ["cpu"],
      };

      const before: SentStatements = recordStatements(
        `hot_spots_per_service_${count}_${process.pid}_${Date.now()}`,
      );
      await readPerService(request);
      jest.restoreAllMocks();

      const after: SentStatements = recordStatements(
        `hot_spots_at_once_${count}_${process.pid}_${Date.now()}`,
      );
      await ProfileAggregationService.getServiceHotSpots(request);

      expect(before.queryIds).toHaveLength(2 * count);
      expect(after.queryIds).toHaveLength(2);

      const functionRows: Array<JSONObject> = functionRowsOf(after);

      expect(functionRows.length).toBeLessThanOrEqual(
        count * (1 + FUNCTION_LIST_OWN_CODE_LEADERS),
      );
      /*
       * checkout's stacks end at the cut; the others' are all theirs:
       * search's 33 stacks, mailer's 2; billing and the last two have no
       * CPU time.
       */
      expect(keptStacksOf(functionRows)).toEqual({
        [CHECKOUT]: MAX_STACK_FETCH,
        ...(count >= 2 && { [SEARCH]: 33 }),
        ...(count >= 3 && { [MAILER]: 2 }),
      });
    },
  );
});

/*
 * ------------------------------------------------------------------
 * A busy hour: six services' samples, interleaved in time as they arrive,
 * each service with more unique stacks than a read keeps, forty frames
 * each, generated in the server and hashed as the ingest hashes them
 * (PROFILE_HOT_SPOT_SAMPLES_A_SERVICE, by default 30,000).
 * ------------------------------------------------------------------
 */

const SAMPLES_A_SERVICE: number =
  Number(process.env["PROFILE_HOT_SPOT_SAMPLES_A_SERVICE"]) || 30000;
const FRAMES_A_STACK: number = 40;
const BUSY_SERVICES: Array<string> = [0, 1, 2, 3, 4, 5].map(
  (index: number): string => {
    return `6a1d2c3b-0000-4000-8000-0000000001b${index}`;
  },
);

interface QueryLogTotals {
  statements: number;
  readRows: number;
  readBytes: number;
  memoryUsage: number;
  durationMs: number;
}

integration("A busy hour's service hot spots, read at once", () => {
  const busyDatabase: string = `${database}_busy`;
  const busyProject: ObjectID = new ObjectID(
    "6a1d2c3b-0000-4000-8000-000000032259",
  );
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;

  beforeAll(async (): Promise<void> => {
    ({ clickhouse, client } = await connect(busyDatabase));

    await createTable(client, clickhouse, busyDatabase);

    original = {
      database: ProfileSampleService.database,
      databaseClient: ProfileSampleService.databaseClient,
    };
    ProfileSampleService.database = clickhouse;
    ProfileSampleService.databaseClient = client;

    /*
     * Sample n is service n % 6's, two samples a stack: forty frames of a
     * module, a handler and a line - the line is what makes most stacks of
     * a busy service unique.
     */
    await client.command({
      query: `INSERT INTO ${busyDatabase}.${new ProfileSample().tableName} (projectId, primaryEntityId, primaryEntityType, profileId, traceId, spanId, time, timeUnixNano, stacktrace, stacktraceHash, frameTypes, value, profileType, retentionDate)
        SELECT
          {project:String},
          {services:Array(String)}[(number % 6) + 1],
          'Service',
          concat('profile-', toString(number % 120)),
          '',
          '',
          toDateTime64({start:DateTime64(9)}, 9) + toIntervalMillisecond((number * 7919) % 3540000),
          0,
          arrayMap(i -> concat('handle', toString((intDiv(number, 12) + i) % 900), '@/app/src/module', toString(i % 17), '/handler', toString(i), '.go:', toString(intDiv(number, 12) * 7 + i)), range({frames:UInt32})) AS frames,
          lower(hex(SHA256(arrayStringConcat(frames, '|')))),
          arrayMap(i -> 'go', range({frames:UInt32})),
          toInt128(1000 + number),
          'cpu',
          {kept:Date}
        FROM numbers({rows:UInt64})`,
      query_params: {
        project: busyProject.toString(),
        services: BUSY_SERVICES,
        start: OneUptimeDate.toClickhouseDateTime64(windowStart),
        frames: FRAMES_A_STACK,
        rows: SAMPLES_A_SERVICE * BUSY_SERVICES.length,
        kept: keptUntil,
      },
    });
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(ProfileSampleService, original);
    }

    if (client) {
      await client.command({
        query: `DROP DATABASE IF EXISTS ${busyDatabase}`,
      });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function totalsOf(queryIds: Array<string>): Promise<QueryLogTotals> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: {
      json: () => Promise<{ data?: Array<JSONObject> }>;
    } = (await client.query({
      query: `SELECT count() AS statements, sum(read_rows) AS readRows, sum(read_bytes) AS readBytes, sum(memory_usage) AS memoryUsage, sum(query_duration_ms) AS durationMs FROM system.query_log WHERE has({ids:Array(String)}, query_id) AND type = 'QueryFinish'`,
      query_params: { ids: queryIds },
      format: "JSON",
    })) as never;

    const row: JSONObject = (await result.json()).data?.[0] || {};

    return {
      statements: Number(row["statements"]),
      readRows: Number(row["readRows"]),
      readBytes: Number(row["readBytes"]),
      memoryUsage: Number(row["memoryUsage"]),
      durationMs: Number(row["durationMs"]),
    };
  }

  test("six services' hot spots: the same answers, from two statements that read the window's stacks once", async () => {
    const request: ServiceHotSpotsRequest = {
      projectId: busyProject,
      ...window,
      serviceIds: ids(...BUSY_SERVICES),
    };
    const run: string = `${process.pid}_${Date.now()}`;

    const perService: SentStatements = recordStatements(
      `busy_hot_spots_per_service_${run}`,
    );
    const before: Array<ServiceHotSpotsItem> = await readPerService(request);
    jest.restoreAllMocks();

    const atOnce: SentStatements = recordStatements(
      `busy_hot_spots_at_once_${run}`,
    );
    const after: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(request);

    expect(after).toEqual(before);
    expect(
      after.every((answer: ServiceHotSpotsItem): boolean => {
        return answer.truncated && answer.functions.length > 0;
      }),
    ).toBe(true);

    const beforeLog: QueryLogTotals = await totalsOf(perService.queryIds);
    const afterLog: QueryLogTotals = await totalsOf(atOnce.queryIds);

    // eslint-disable-next-line no-console
    console.info(
      `${BUSY_SERVICES.length} services, ${SAMPLES_A_SERVICE} samples of ${FRAMES_A_STACK} frames each: a read per service ${JSON.stringify(beforeLog)}, at once ${JSON.stringify(afterLog)}, rows returned at once ${functionRowsOf(atOnce).length}`,
    );

    expect(beforeLog.statements).toBe(2 * BUSY_SERVICES.length);
    expect(afterLog.statements).toBe(2);
    // Each service's stacks counted up to the read's cut, and few rows returned.
    expect(Object.values(keptStacksOf(functionRowsOf(atOnce)))).toEqual(
      BUSY_SERVICES.map((): number => {
        return MAX_STACK_FETCH;
      }),
    );
    expect(functionRowsOf(atOnce).length).toBeLessThanOrEqual(
      BUSY_SERVICES.length * (1 + FUNCTION_LIST_OWN_CODE_LEADERS),
    );
    /*
     * Each read per service read the window's samples, every service's,
     * to keep its own: six times what one read of them all reads.
     */
    expect(afterLog.readBytes * 3).toBeLessThan(beforeLog.readBytes);
    expect(afterLog.readRows * 3).toBeLessThan(beforeLog.readRows);
  });
});

describe("Profile service hot spots ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
