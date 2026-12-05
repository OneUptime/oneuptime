import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import ProfileStack from "Common/Models/AnalyticsModels/ProfileStack";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import {
  ClickhouseExecuteOptions,
  Results,
} from "Common/Server/Services/AnalyticsDatabaseService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import {
  SQL,
  Statement,
} from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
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

/*
 * ------------------------------------------------------------------
 * The heaviest stacks of a window, ranked by their hash first (#12258),
 * against a real ClickHouse server.
 *
 * Every flame graph, function list, function focus and comparison reads
 * the window's samples grouped by stack, the heaviest 10,000 stacks. They
 * were grouped by the stack itself, (stacktrace, frameTypes): ClickHouse
 * held every unique stack's frames before the cut. They are now ranked by
 * stacktraceHash first, and only the heaviest stacks' samples are grouped.
 *
 * What must not change is anything a person sees. So this suite stores
 * samples as the ingest stores them (a stack's hash the SHA-256 of its
 * frames joined by "|") - more unique stacks than a read keeps, one stack
 * under two sets of frame types, a frame with a "|" in it, kernel frames
 * with no file, a function at two lines, samples of another project,
 * another service, another profile type, outside the window, past their
 * retention, of a trace's spans and of a span the trace never stored - and
 * reads them both ways: grouped as before (the statements copied below
 * from the service as they were) and as now. Every row, flame graph,
 * function list, focus and diff must be the same.
 *
 * The tables are the models' own columns under a plain MergeTree named
 * like the Distributed tables the reads use; on one server GLOBAL IN and
 * IN agree. The stored stacks' table the reads join (#12234) is there and
 * empty: every sample here carries its frames, as every sample written
 * before #12234 does. ProfileStackStoreClickhouse reads samples written
 * without them.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ProfileHeaviestStacksClickhouse.test.ts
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
  DiffFlamegraphResult,
  FlamegraphRequest,
  FlamegraphResult,
  FunctionFocusResult,
  FunctionListItem,
  FunctionListResult,
} from "Common/Server/Services/ProfileAggregationService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `profile_heaviest_stacks_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// What a read keeps (ProfileAggregationService.MAX_STACK_FETCH).
const MAX_STACK_FETCH: number = 10000;
// Unique generated stacks: more than a read keeps.
const GENERATED_STACKS: number = MAX_STACK_FETCH + 150;

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012258",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022258",
);
const checkoutService: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-0000000000c1",
);
const searchService: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-0000000000c2",
);

const windowStart: Date = new Date(
  Math.floor(Date.now() / HOUR) * HOUR - 3 * HOUR,
);
const windowEnd: Date = new Date(windowStart.getTime() + HOUR);
const baselineStart: Date = new Date(windowStart.getTime() - HOUR);

const traceId: string = "0af7651916cd43dd8448eb211c80319c";
const storedSpan: string = "b7ad6b7169203331";
const neverStoredSpan: string = "53995c3f42cd8ad8";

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

function goStack(frames: Array<string>): StackFixture {
  return {
    frames,
    types: frames.map((): string => {
      return "go";
    }),
  };
}

const HANDLE_ORDER: StackFixture = goStack([
  "handleOrder@/app/src/orders.go:42",
  "serve@/app/src/server.go:88",
  "main@/app/src/main.go:10",
]);
// The same function at another line.
const HANDLE_ORDER_LATER_LINE: StackFixture = goStack([
  "handleOrder@/app/src/orders.go:57",
  "serve@/app/src/server.go:88",
  "main@/app/src/main.go:10",
]);
// The runtime's code at the leaf, the application's below it.
const MARSHAL: StackFixture = goStack([
  "json.Marshal@/usr/local/go/src/encoding/json/encode.go:160",
  "handleOrder@/app/src/orders.go:42",
  "serve@/app/src/server.go:88",
  "main@/app/src/main.go:10",
]);
// The frames of HANDLE_ORDER, as another profiler types them: two stacks before, two now.
const HANDLE_ORDER_AS_NATIVE: StackFixture = {
  frames: HANDLE_ORDER.frames,
  types: ["native", "native", "native"],
};
// A C++ operator| frame: a "|" inside a frame.
const BITSET: StackFixture = {
  frames: [
    "std::operator|@/usr/include/c++/12/bitset:1500",
    "computeMask@/app/src/mask.cc:20",
    "main@/app/src/main.cc:5",
  ],
  types: ["native", "native", "native"],
};
// Kernel frames name no file.
const SYSCALL: StackFixture = {
  frames: ["do_syscall_64", "entry_SYSCALL_64_after_hwframe"],
  types: ["kernel", "kernel"],
};
const LODASH: StackFixture = {
  frames: [
    "merge@/app/node_modules/lodash/merge.js:12",
    "handler@/app/src/handler.js:3",
  ],
  types: ["v8js", "v8js"],
};
const EMPTY: StackFixture = { frames: [], types: [] };

const NAMED: Array<StackFixture> = [
  HANDLE_ORDER,
  HANDLE_ORDER_LATER_LINE,
  MARSHAL,
  HANDLE_ORDER_AS_NATIVE,
  BITSET,
  SYSCALL,
  LODASH,
  EMPTY,
];

function generatedStack(index: number): StackFixture {
  return goStack([
    `work${index}@/app/src/gen/file${index % 97}.go:${(index % 400) + 1}`,
    `dispatch@/app/src/gen/dispatch.go:${(index % 13) + 1}`,
    "main@/app/src/main.go:10",
  ]);
}

interface SampleFixture {
  stack: StackFixture;
  value: number;
  time?: Date | undefined;
  project?: ObjectID | undefined;
  service?: ObjectID | undefined;
  profileType?: string | undefined;
  profileId?: string | undefined;
  traceId?: string | undefined;
  spanId?: string | undefined;
  retentionDate?: string | undefined;
}

function sampleRow(sample: SampleFixture, index: number): JSONObject {
  return {
    projectId: (sample.project || projectId).toString(),
    primaryEntityId: (sample.service || checkoutService).toString(),
    primaryEntityType: "Service",
    profileId: sample.profileId || `profile-${index % 40}`,
    traceId: sample.traceId || "",
    spanId: sample.spanId || "",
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
 * Every stack's total distinct, so the heaviest first is one order and the
 * cut at 10,000 one set, whichever way the rows are grouped.
 */
function samples(): Array<SampleFixture> {
  const list: Array<SampleFixture> = [];

  NAMED.forEach((stack: StackFixture, index: number) => {
    // A named stack in three samples, of three profiles.
    for (let part: number = 0; part < 3; part++) {
      list.push({
        stack,
        value: 1_000_000 * (index + 1) + part,
        profileId: `profile-named-${part}`,
      });
    }
    // And in the hour before, for the diff.
    list.push({
      stack,
      value: 500_000 * (index + 2),
      time: new Date(baselineStart.getTime() + 10 * MINUTE + index * MINUTE),
    });
  });

  for (let index: number = 0; index < GENERATED_STACKS; index++) {
    const stack: StackFixture = generatedStack(index);

    // Some in two samples: the same stack, its total their sum.
    if (index % 5 === 0) {
      list.push({ stack, value: index + 1 });
      list.push({ stack, value: 100_000 + index * 3 });
    } else {
      list.push({ stack, value: 100_000 + index * 3 + 1 });
    }
  }

  // Another service: its own stacks and one of the first's.
  list.push({
    stack: goStack(["search@/app/src/search.go:9", "main@/app/src/main.go:10"]),
    value: 77_777,
    service: searchService,
  });
  list.push({ stack: HANDLE_ORDER, value: 66_666, service: searchService });

  // None of these is any read's: each would be the heaviest stack if it were.
  const heavy: number = 9_000_000_000;
  list.push({
    stack: generatedStack(5),
    value: heavy,
    project: otherProjectId,
  });
  list.push({
    stack: generatedStack(6),
    value: heavy,
    time: new Date(windowStart.getTime() - 30 * MINUTE),
  });
  list.push({
    stack: generatedStack(7),
    value: heavy,
    time: new Date(windowEnd.getTime() + 30 * MINUTE),
  });
  list.push({
    stack: generatedStack(8),
    value: heavy,
    profileType: "alloc_space",
  });
  list.push({
    stack: generatedStack(9),
    value: heavy,
    retentionDate: expiredOn,
  });

  // A trace's samples: of its stored span, and of a span it never stored.
  list.push({
    stack: HANDLE_ORDER,
    value: 4_000,
    traceId,
    spanId: storedSpan,
  });
  list.push({ stack: MARSHAL, value: 3_000, traceId, spanId: storedSpan });
  list.push({ stack: BITSET, value: 9_999, traceId, spanId: neverStoredSpan });

  return list;
}

/*
 * ------------------------------------------------------------------
 * The stack reads as ProfileAggregationService built them before #12258:
 * grouped by (stacktrace, frameTypes), copied as they were.
 * ------------------------------------------------------------------
 */

type AppendSampleFilters = (
  statement: Statement,
  request: FlamegraphRequest,
) => void;

const appendSampleFilters: AppendSampleFilters = (
  ProfileAggregationService as unknown as {
    appendSampleFilters: AppendSampleFilters;
  }
).appendSampleFilters.bind(ProfileAggregationService);

function groupedStackQueryBefore(request: FlamegraphRequest): Statement {
  const statement: Statement = SQL`
      SELECT
        stacktrace,
        frameTypes,
        toFloat64(sum(value)) AS totalValue,
        count() AS sampleCount
      FROM ${AnalyticsTableName.ProfileSample}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
    `;

  appendSampleFilters(statement, request);

  statement.append(
    SQL` GROUP BY stacktrace, frameTypes
           ORDER BY totalValue DESC
           LIMIT ${{
             type: TableColumnType.Number,
             value: MAX_STACK_FETCH,
           }}`,
  );

  statement.append(
    getQuerySettings({
      ...INTERACTIVE_READ_TIME_LIMIT,
      tier: "interactive",
      boundScanMemory: true,
    }),
  );

  return statement;
}

function functionStackQueryBefore(
  request: FlamegraphRequest,
  functionName: string,
  fileName: string,
): Statement {
  const statement: Statement = SQL`
      SELECT
        stacktrace,
        frameTypes,
        toFloat64(sum(value)) AS totalValue,
        count() AS sampleCount
      FROM ${AnalyticsTableName.ProfileSample}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: request.projectId,
      }}
    `;

  appendSampleFilters(statement, request);

  if (fileName) {
    statement.append(
      SQL` AND arrayExists(x -> (x = ${{
        type: TableColumnType.Text,
        value: `${functionName}@${fileName}`,
      }} OR startsWith(x, ${{
        type: TableColumnType.Text,
        value: `${functionName}@${fileName}:`,
      }})), stacktrace)`,
    );
  } else {
    statement.append(
      SQL` AND has(stacktrace, ${{
        type: TableColumnType.Text,
        value: functionName,
      }})`,
    );
  }

  statement.append(
    SQL` GROUP BY stacktrace, frameTypes
           ORDER BY totalValue DESC
           LIMIT ${{
             type: TableColumnType.Number,
             value: MAX_STACK_FETCH,
           }}`,
  );

  statement.append(
    getQuerySettings({
      ...INTERACTIVE_READ_TIME_LIMIT,
      tier: "interactive",
      boundScanMemory: true,
    }),
  );

  return statement;
}

// The builders as they are now.
type BuildStackQuery = (request: FlamegraphRequest) => Statement;
type BuildFunctionStackQuery = (
  request: FlamegraphRequest,
  functionName: string,
  fileName: string,
) => Statement;

const groupedStackQuery: BuildStackQuery = (
  ProfileAggregationService as unknown as {
    buildGroupedStackQuery: BuildStackQuery;
  }
).buildGroupedStackQuery.bind(ProfileAggregationService);

const functionStackQuery: BuildFunctionStackQuery = (
  ProfileAggregationService as unknown as {
    buildFunctionStackQuery: BuildFunctionStackQuery;
  }
).buildFunctionStackQuery.bind(ProfileAggregationService);

const windowTotalQuery: BuildStackQuery = (
  ProfileAggregationService as unknown as {
    buildWindowTotalQuery: BuildStackQuery;
  }
).buildWindowTotalQuery.bind(ProfileAggregationService);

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
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

async function rowsOf(statement: Statement): Promise<Array<JSONObject>> {
  const result: Results = await ProfileSampleService.executeQuery(statement);
  const answer: { data?: Array<JSONObject> } = (await result.json()) as {
    data?: Array<JSONObject>;
  };

  return answer.data || [];
}

const window: { startTime: Date; endTime: Date } = {
  startTime: windowStart,
  endTime: windowEnd,
};

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
}

integration("The heaviest stacks of a window, ranked by hash first", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;
  let executeQuery: typeof ProfileSampleService.executeQuery;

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
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse, Span);
    await createTable(client, clickhouse, ProfileSample);
    await createTable(client, clickhouse, ProfileStack);

    original = {
      database: ProfileSampleService.database,
      databaseClient: ProfileSampleService.databaseClient,
    };

    ProfileSampleService.database = clickhouse;
    ProfileSampleService.databaseClient = client;
    executeQuery = ProfileSampleService.executeQuery.bind(ProfileSampleService);

    await client.insert({
      table: `${database}.${new Span().tableName}`,
      values: [
        {
          projectId: projectId.toString(),
          startTime: OneUptimeDate.toClickhouseDateTime64(
            new Date(windowStart.getTime() + 20 * MINUTE),
          ),
          endTime: OneUptimeDate.toClickhouseDateTime64(
            new Date(windowStart.getTime() + 21 * MINUTE),
          ),
          traceId,
          spanId: storedSpan,
          parentSpanId: neverStoredSpan,
          retentionDate: keptUntil,
        },
      ],
      format: "JSONEachRow",
    });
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

  /*
   * A read as it was before: the stack statement it sends is swapped for the
   * one it sent before #12258 (in the order it sends them), everything else
   * left as it is.
   */
  async function readBefore<T>(
    before: Array<Statement>,
    read: () => Promise<T>,
  ): Promise<T> {
    const queue: Array<Statement> = [...before];

    jest
      .spyOn(ProfileSampleService, "executeQuery")
      .mockImplementation(
        async (
          statement: Statement | string,
          options?: ClickhouseExecuteOptions,
        ): Promise<Results> => {
          const query: string =
            typeof statement === "string" ? statement : statement.query;

          if (!query.includes("stacktraceHash GLOBAL IN")) {
            return await executeQuery(statement, options);
          }

          const swapped: Statement | undefined = queue.shift();

          if (!swapped) {
            throw new Error("A stack read the test did not expect.");
          }

          return await executeQuery(swapped, options);
        },
      );

    try {
      const answer: T = await read();
      expect(queue).toHaveLength(0);
      return answer;
    } finally {
      jest.restoreAllMocks();
    }
  }

  test("the fixture: more unique stacks in the window than a read keeps", async () => {
    const rows: Array<JSONObject> = await rowsOf(
      groupedStackQueryBefore({ projectId, ...window }),
    );

    expect(rows).toHaveLength(MAX_STACK_FETCH);

    const result: {
      json: () => Promise<{ data?: Array<{ stacks?: string | number }> }>;
    } = (await client.query({
      query: `SELECT uniqExact(stacktrace, frameTypes) AS stacks FROM ${database}.${new ProfileSample().tableName} WHERE projectId = {projectId:String}`,
      query_params: { projectId: projectId.toString() },
      format: "JSON",
    })) as never;

    expect(Number((await result.json()).data?.[0]?.stacks)).toBeGreaterThan(
      MAX_STACK_FETCH + 100,
    );
  });

  test.each([
    { name: "the window, past the 10,000 kept", request: {} },
    { name: "one service", request: { serviceIds: [searchService] } },
    {
      name: "every service but one",
      request: { excludedServiceIds: [searchService] },
    },
    { name: "one profile type", request: { profileType: "cpu" } },
    {
      name: "a category's profile types",
      request: { profileTypes: ["cpu", "samples"] },
    },
    { name: "one profile", request: { profileId: "profile-named-1" } },
    { name: "a trace, its stored spans only", request: { traceId } },
    {
      name: "a trace's span",
      request: { traceId, spanIds: [neverStoredSpan] },
    },
  ])(
    "the stack rows are the rows grouped by stack: $name",
    async (entry: { request: Partial<FlamegraphRequest> }) => {
      const request: FlamegraphRequest = {
        projectId,
        ...(entry.request.traceId ? {} : window),
        ...entry.request,
      };

      const before: Array<JSONObject> = await rowsOf(
        groupedStackQueryBefore(request),
      );
      const after: Array<JSONObject> = await rowsOf(groupedStackQuery(request));

      expect(before.length).toBeGreaterThan(0);
      expect(after).toEqual(before);
    },
  );

  test("the heaviest 10,000 are kept, heaviest first; a stack under two sets of frame types is two rows; a '|' in a frame is its own stack", async () => {
    const rows: Array<JSONObject> = await rowsOf(
      groupedStackQuery({ projectId, ...window }),
    );

    expect(rows).toHaveLength(MAX_STACK_FETCH);

    for (let index: number = 1; index < rows.length; index++) {
      expect(Number(rows[index]!["totalValue"])).toBeLessThan(
        Number(rows[index - 1]!["totalValue"]),
      );
    }

    const handleOrder: Array<JSONObject> = rows.filter((row: JSONObject) => {
      return (
        JSON.stringify(row["stacktrace"]) ===
        JSON.stringify(HANDLE_ORDER.frames)
      );
    });

    expect(
      handleOrder
        .map((row: JSONObject) => {
          return JSON.stringify(row["frameTypes"]);
        })
        .sort(),
    ).toEqual([
      JSON.stringify(["go", "go", "go"]),
      JSON.stringify(["native", "native", "native"]),
    ]);

    const bitset: JSONObject | undefined = rows.find((row: JSONObject) => {
      return (row["stacktrace"] as Array<string>)[0] === BITSET.frames[0];
    });

    expect(bitset!["stacktrace"]).toEqual(BITSET.frames);
    // Its three profiles' samples and the trace's.
    expect(Number(bitset!["sampleCount"])).toBe(4);
  });

  test.each([
    {
      name: "a function in a file",
      functionName: "handleOrder",
      fileName: "/app/src/orders.go",
    },
    {
      name: "a kernel function, no file",
      functionName: "do_syscall_64",
      fileName: "",
    },
    {
      name: "a generated function",
      functionName: "dispatch",
      fileName: "/app/src/gen/dispatch.go",
    },
    {
      name: "a function no sample has",
      functionName: "nowhere",
      fileName: "/app/src/none.go",
    },
  ])(
    "a function's stack rows are the rows grouped by stack: $name",
    async (entry: { functionName: string; fileName: string }) => {
      const request: FlamegraphRequest = { projectId, ...window };

      const before: Array<JSONObject> = await rowsOf(
        functionStackQueryBefore(request, entry.functionName, entry.fileName),
      );
      const after: Array<JSONObject> = await rowsOf(
        functionStackQuery(request, entry.functionName, entry.fileName),
      );

      expect(after).toEqual(before);
    },
  );

  test("a flame graph is the one grouped by stack: the window, a service, a trace", async () => {
    const requests: Array<FlamegraphRequest> = [
      { projectId, ...window },
      { projectId, ...window, serviceIds: [searchService] },
      { projectId, traceId },
    ];

    for (const request of requests) {
      const after: FlamegraphResult =
        await ProfileAggregationService.getFlamegraph(request);
      const before: FlamegraphResult = await readBefore(
        [groupedStackQueryBefore(request)],
        () => {
          return ProfileAggregationService.getFlamegraph(request);
        },
      );

      expect(after).toEqual(before);
    }

    const truncated: FlamegraphResult =
      await ProfileAggregationService.getFlamegraph({ projectId, ...window });
    expect(truncated.truncated).toBe(true);
  });

  test.each([
    { sortBy: "selfValue" as const, limit: 1 },
    { sortBy: "selfValue" as const, limit: 50 },
    { sortBy: "totalValue" as const, limit: 500 },
    { sortBy: "ownValue" as const, limit: 200 },
    { sortBy: "sampleCount" as const, limit: 20 },
  ])(
    "a function list is the one grouped by stack: by $sortBy, the first $limit",
    async (entry: {
      sortBy: "selfValue" | "totalValue" | "ownValue" | "sampleCount";
      limit: number;
    }) => {
      const request: FlamegraphRequest = { projectId, ...window };
      const read: () => Promise<FunctionListResult> =
        (): Promise<FunctionListResult> => {
          return ProfileAggregationService.getFunctionList({
            ...request,
            sortBy: entry.sortBy,
            limit: entry.limit,
          });
        };

      const after: FunctionListResult = await read();

      /*
       * Before: the stack rows grouped by stack, counted, sorted and cut in
       * the app. The function list now counts its stacks in ClickHouse
       * (#12518); ProfileFunctionsClickhouse proves that count on every
       * kind of frame and tie.
       */
      const [rows, totals]: [Array<JSONObject>, Array<JSONObject>] =
        await Promise.all([
          rowsOf(groupedStackQueryBefore(request)),
          rowsOf(windowTotalQuery(request)),
        ]);
      const items: Array<FunctionListItem> =
        ProfileAggregationService.buildFunctionList(rows);

      items.sort((a: FunctionListItem, b: FunctionListItem): number => {
        if (entry.sortBy === "totalValue") {
          return b.totalValue - a.totalValue;
        }

        if (entry.sortBy === "sampleCount") {
          return b.sampleCount - a.sampleCount;
        }

        if (entry.sortBy === "ownValue") {
          return b.ownValue - a.ownValue || b.selfValue - a.selfValue;
        }

        return b.selfValue - a.selfValue;
      });

      expect(after).toEqual({
        functions: ProfileAggregationService.withOwnCodeLeaders(
          items,
          entry.limit,
        ),
        windowTotal: Number(totals[0]?.["windowTotal"] || 0),
        windowSampleCount: Number(totals[0]?.["windowSampleCount"] || 0),
        truncated: rows.length >= MAX_STACK_FETCH,
      });
      expect(after.functions.length).toBeGreaterThanOrEqual(
        Math.min(entry.limit, 1),
      );
    },
  );

  test("a function's focus is the one grouped by stack", async () => {
    for (const focus of [
      { functionName: "handleOrder", fileName: "/app/src/orders.go" },
      { functionName: "main", fileName: "/app/src/main.go" },
      { functionName: "do_syscall_64", fileName: "" },
    ]) {
      const request: FlamegraphRequest = { projectId, ...window };
      const read: () => Promise<FunctionFocusResult> =
        (): Promise<FunctionFocusResult> => {
          return ProfileAggregationService.getFunctionFocus({
            ...request,
            ...focus,
          });
        };

      const after: FunctionFocusResult = await read();
      const before: FunctionFocusResult = await readBefore(
        [functionStackQueryBefore(request, focus.functionName, focus.fileName)],
        read,
      );

      expect(after).toEqual(before);
    }
  });

  test("a diff of two hours is the one grouped by stack", async () => {
    const read: () => Promise<DiffFlamegraphResult> =
      (): Promise<DiffFlamegraphResult> => {
        return ProfileAggregationService.getDiffFlamegraph({
          projectId,
          baselineStartTime: baselineStart,
          baselineEndTime: windowStart,
          comparisonStartTime: windowStart,
          comparisonEndTime: windowEnd,
        });
      };

    const after: DiffFlamegraphResult = await read();
    const before: DiffFlamegraphResult = await readBefore(
      [
        groupedStackQueryBefore({
          projectId,
          startTime: baselineStart,
          endTime: windowStart,
        }),
        groupedStackQueryBefore({
          projectId,
          startTime: windowStart,
          endTime: windowEnd,
        }),
      ],
      read,
    );

    expect(after).toEqual(before);
  });
});

/*
 * ------------------------------------------------------------------
 * What ClickHouse holds for it: an hour of samples with far more unique
 * stacks than a read keeps (PROFILE_STACKS_AT_SCALE, by default the 100,000
 * the issue measures at), each 40 frames long, generated in the server and
 * hashed as the ingest hashes them.
 * ------------------------------------------------------------------
 */

const STACKS_AT_SCALE: number =
  Number(process.env["PROFILE_STACKS_AT_SCALE"]) || 100000;
const FRAMES_A_STACK: number = 40;

interface QueryLogEntry {
  memoryUsage: number;
  readRows: number;
  durationMs: number;
  spilled: number;
}

integration("The heaviest stacks of a busy hour, ranked by hash first", () => {
  const scaleDatabase: string = `${database}_scale`;
  const scaleProject: ObjectID = new ObjectID(
    "6a1d2c3b-0000-4000-8000-000000032258",
  );
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;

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
      database: scaleDatabase,
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    const model: ProfileSample = new ProfileSample();
    const generator: StatementGenerator<AnalyticsBaseModel> =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: ProfileSample,
        database: clickhouse,
      });
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    await client.command({
      query: `CREATE TABLE ${scaleDatabase}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });

    // The stored stacks the reads join (#12234): none, every sample carries its frames.
    const stackModel: ProfileStack = new ProfileStack();
    const stackColumns: Statement = new StatementGenerator<AnalyticsBaseModel>({
      modelType: ProfileStack,
      database: clickhouse,
    }).toColumnsCreateStatement(stackModel.tableColumns);

    await client.command({
      query: `CREATE TABLE ${scaleDatabase}.${stackModel.tableName} (${stackColumns.query}) ENGINE = MergeTree PARTITION BY (${stackModel.partitionKey}) ORDER BY (${stackModel.sortKeys.join(", ")})`,
      query_params: stackColumns.query_params,
    });

    original = {
      database: ProfileSampleService.database,
      databaseClient: ProfileSampleService.databaseClient,
    };
    ProfileSampleService.database = clickhouse;
    ProfileSampleService.databaseClient = client;

    /*
     * Two samples a stack, in an hour: forty frames of a module, a handler
     * and a line - the line is what makes most stacks of a busy service
     * unique - hashed as OtelProfilesIngestService hashes them.
     */
    await client.command({
      query: `INSERT INTO ${scaleDatabase}.${model.tableName} (projectId, primaryEntityId, primaryEntityType, profileId, traceId, spanId, time, timeUnixNano, stacktrace, stacktraceHash, frameTypes, value, profileType, retentionDate)
        SELECT
          {project:String},
          {service:String},
          'Service',
          concat('profile-', toString(number % 120)),
          '',
          '',
          toDateTime64({start:DateTime64(9)}, 9) + toIntervalMillisecond((number * 7919) % 3540000),
          0,
          arrayMap(i -> concat('handle', toString((intDiv(number, 2) + i) % 900), '@/app/src/module', toString(i % 17), '/handler', toString(i), '.go:', toString(intDiv(number, 2) * 7 + i)), range({frames:UInt32})) AS frames,
          lower(hex(SHA256(arrayStringConcat(frames, '|')))),
          arrayMap(i -> 'go', range({frames:UInt32})),
          toInt128(1000 + number),
          'cpu',
          {kept:Date}
        FROM numbers({rows:UInt64})`,
      query_params: {
        project: scaleProject.toString(),
        service: checkoutService.toString(),
        start: OneUptimeDate.toClickhouseDateTime64(windowStart),
        frames: FRAMES_A_STACK,
        rows: STACKS_AT_SCALE * 2,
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
        query: `DROP DATABASE IF EXISTS ${scaleDatabase}`,
      });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  async function logOf(queryId: string): Promise<QueryLogEntry> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: {
      json: () => Promise<{ data?: Array<JSONObject> }>;
    } = (await client.query({
      query: `SELECT memory_usage AS memoryUsage, read_rows AS readRows, query_duration_ms AS durationMs, ProfileEvents['ExternalAggregationWritePart'] AS spilled FROM system.query_log WHERE query_id = {id:String} AND type = 'QueryFinish' ORDER BY event_time_microseconds DESC LIMIT 1`,
      query_params: { id: queryId },
      format: "JSON",
    })) as never;

    const row: JSONObject = (await result.json()).data?.[0] || {};

    return {
      memoryUsage: Number(row["memoryUsage"]),
      readRows: Number(row["readRows"]),
      durationMs: Number(row["durationMs"]),
      spilled: Number(row["spilled"]),
    };
  }

  test("the same 10,000 stacks, in a fraction of the memory grouping by stack held", async () => {
    const request: FlamegraphRequest = {
      projectId: scaleProject,
      ...window,
    };
    const run: string = `${process.pid}_${Date.now()}`;

    const beforeResult: Results = await ProfileSampleService.executeQuery(
      groupedStackQueryBefore(request),
      { queryId: `profile_stacks_before_${run}` },
    );
    const before: Array<JSONObject> =
      ((await beforeResult.json()) as { data?: Array<JSONObject> }).data || [];

    const afterResult: Results = await ProfileSampleService.executeQuery(
      groupedStackQuery(request),
      { queryId: `profile_stacks_after_${run}` },
    );
    const after: Array<JSONObject> =
      ((await afterResult.json()) as { data?: Array<JSONObject> }).data || [];

    // Each stack's two samples, so every total distinct: one order, one cut.
    expect(before).toHaveLength(MAX_STACK_FETCH);
    expect(after).toEqual(before);

    const beforeLog: QueryLogEntry = await logOf(
      `profile_stacks_before_${run}`,
    );
    const afterLog: QueryLogEntry = await logOf(`profile_stacks_after_${run}`);

    // eslint-disable-next-line no-console
    console.info(
      `${STACKS_AT_SCALE} unique stacks of ${FRAMES_A_STACK} frames: grouped by stack ${JSON.stringify(beforeLog)}, ranked by hash first ${JSON.stringify(afterLog)}`,
    );

    expect(beforeLog.memoryUsage).toBeGreaterThan(0);
    expect(afterLog.memoryUsage).toBeGreaterThan(0);
    /*
     * Every unique stack's frames, against the heaviest 10,000's and a hash
     * for each. Measured on 26.7: 601 MB against 101 MB here; 1.2 GB against
     * 136 MB at 200,000 stacks; 1.45 GB against 196 MB at 100,000 stacks of
     * frames three times as long. What it holds no longer grows with the
     * number of stacks. With the stored stacks' join (#12234): 598 MB
     * against 122 MB here.
     */
    expect(afterLog.memoryUsage * 3).toBeLessThan(beforeLog.memoryUsage);
    expect(afterLog.spilled).toBe(0);
    /*
     * Two passes: each sample is read twice, without its frames the first
     * time. The kept hashes are read back from the ranking's array twice
     * (#12234), a row of system.one each; the stored stacks are none here.
     */
    expect(afterLog.readRows - 2 * beforeLog.readRows).toBeGreaterThanOrEqual(
      0,
    );
    expect(afterLog.readRows - 2 * beforeLog.readRows).toBeLessThanOrEqual(2);
  });
});

describe("Profile heaviest stacks ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
