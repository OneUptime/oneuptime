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
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "Common/Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { PROFILE_FRAME_ORIGIN_RULES } from "Common/Utils/Profiles/ProfileFrames";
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
 * A window's functions, counted in ClickHouse (#12518), against a real
 * ClickHouse server.
 *
 * Every function list - the Profiler's, both windows of its compare view,
 * each service's hot spot on the overview, the AI tools', the insights' -
 * reads the window's heaviest 10,000 stacks. The app used to receive every
 * one of them, count them into functions (buildFunctionList), sort them and
 * keep the first `limit` and the own-code leaders (withOwnCodeLeaders):
 * tens of megabytes of frames for a few hundred functions. ClickHouse now
 * counts them (ProfileFunctionsStatement) and returns only the functions
 * the list shows.
 *
 * What must not change is any name, file, line, type, figure or place in a
 * list. So this suite stores a frame of every kind the ingest stores - a
 * Windows path, a URL with a port, an "@" in a name, a line too long to be
 * one, a frame with no "@", an empty frame, an address, every library,
 * runtime and system marker the own-code rule knows, white space and
 * letters only JavaScript's trim and toLowerCase see through, two frames
 * whose name and file join alike, frame types shorter and longer than the
 * stack, recursion, a stack under two sets of frame types, stacks and
 * functions of the same value - and a service with more unique stacks than a
 * read keeps, their values tied all through and at the cut. For every sort
 * and limit, scope and service, the list ClickHouse returns must be the one
 * the app counted from the same stack rows, as the read did before (copied
 * below): the same functions, in the same order, to the same figures.
 *
 * The stack rows are read as the flame graph reads them, heaviest first,
 * and stacks of the same value by their hash, then their frame types: the
 * order the app met them in, and the one the statement meets them in.
 *
 * The busy hour at the bottom measures what crosses the wire.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ProfileFunctionsClickhouse.test.ts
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
  FunctionListItem,
  FunctionListRequest,
  FunctionListResult,
  ServiceHotSpotsItem,
  ServiceHotSpotsRequest,
} from "Common/Server/Services/ProfileAggregationService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `profile_functions_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// What a read keeps (ProfileAggregationService.MAX_STACK_FETCH).
const MAX_STACK_FETCH: number = 10000;
// checkout's unique generated stacks: more than a read keeps.
const GENERATED_STACKS: number = MAX_STACK_FETCH + 150;
// The function list's limit when none is asked for.
const DEFAULT_LIMIT: number = 50;

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012518",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022518",
);
// More unique stacks than a read keeps, their values tied all through.
const CHECKOUT: string = "6a1d2c3b-0000-4000-8000-0000000000d1";
// A frame of every kind.
const FRAMES: string = "6a1d2c3b-0000-4000-8000-0000000000d2";
// Only another profile type.
const BILLING: string = "6a1d2c3b-0000-4000-8000-0000000000d3";

const windowStart: Date = new Date(
  Math.floor(Date.now() / HOUR) * HOUR - 3 * HOUR,
);
const windowEnd: Date = new Date(windowStart.getTime() + HOUR);

function dateOnly(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date).substring(0, 10);
}

const keptUntil: string = dateOnly(OneUptimeDate.addRemoveDays(new Date(), 30));

// A stack's hash as OtelProfilesIngestService stores it.
function stackHash(frames: Array<string>): string {
  return crypto.createHash("sha256").update(frames.join("|")).digest("hex");
}

interface StackFixture {
  frames: Array<string>;
  types: Array<string>;
}

interface SampleFixture {
  stack: StackFixture;
  value: number;
  service: string;
  project?: ObjectID | undefined;
  time?: Date | undefined;
  profileType?: string | undefined;
}

/*
 * One frame at the leaf of its stack, a function of the application's own
 * calling it: if the statement read the frame as anything other than what
 * the app reads it as - another name, file or line, the application's own
 * code or not - the caller's figures or its own would differ.
 */
interface OddFrame {
  name: string;
  frame: string;
  type: string;
}

const ODD_FRAMES: Array<OddFrame> = [
  {
    name: "a function at a line",
    frame: "handleOrder@/app/src/orders.go:42",
    type: "go",
  },
  {
    name: "the same function at another line",
    frame: "handleOrder@/app/src/orders.go:57",
    type: "go",
  },
  {
    name: "a Windows path with a line",
    frame: "Handler.Run@C:\\app\\Handler.cs:12",
    type: "dotnet",
  },
  {
    name: "a Windows path with no line",
    frame: "Startup.Main@C:\\app\\Startup.cs",
    type: "dotnet",
  },
  {
    name: "a URL with a line",
    frame: "fetchCart@https://cdn.example.com/app.js:120",
    type: "v8js",
  },
  {
    name: "a URL with a port and no line",
    frame: "loadCart@https://cdn.example.com:8443/app.js",
    type: "v8js",
  },
  {
    name: "a bare C++ name full of colons",
    frame: "std::vector<int>::push_back",
    type: "native",
  },
  {
    name: "an '@' in the function's name",
    frame: "lambda@1@/app/src/lambda.js:3",
    type: "v8js",
  },
  {
    name: "ten digits after the last colon: no line",
    frame: "tooLong@/app/src/long.go:1234567890",
    type: "go",
  },
  { name: "line 0", frame: "lineZero@/app/src/zero.go:0", type: "go" },
  {
    name: "nothing after the last colon",
    frame: "trailing@/app/src/trailing.go:",
    type: "go",
  },
  {
    name: "a file and no line",
    frame: "noLine@/app/src/noline.go",
    type: "go",
  },
  {
    name: "a name and a file in another script",
    frame: "处理订单@/app/src/订单.go:7",
    type: "go",
  },
  { name: "an empty frame", frame: "", type: "go" },
  { name: "an address", frame: "0x7f3a12cd", type: "native" },
  {
    name: "a bare name the profiler typed native",
    frame: "memcpy_avx",
    type: "native",
  },
  {
    name: "a bare name of the application's own",
    frame: "computeTotals",
    type: "go",
  },
  { name: "the kernel, by its type", frame: "do_syscall_64", type: "kernel" },
  {
    name: "the kernel, by its file",
    frame: "tcp_sendmsg@[kernel.kallsyms]",
    type: "native",
  },
  {
    name: "a runtime function's name, with a file of the application's own",
    frame: "runtime.main@/app/src/runtime_main.go:1",
    type: "go",
  },
  {
    name: "a library ending in .so",
    frame: "mallocx@/opt/jemalloc/libjemalloc.so",
    type: "native",
  },
  {
    name: "a library with a version after .so",
    frame: "freex@/opt/jemalloc/libjemalloc.so.2",
    type: "native",
  },
  {
    name: "'<frozen ' with nothing after it: trimmed, no longer the runtime's",
    frame: "frozenEdge@<frozen ",
    type: "python",
  },
  {
    name: "white space before a runtime path",
    frame: "readFile@  node:fs:12",
    type: "v8js",
  },
  {
    name: "a no-break space and an ideographic space around a system library",
    frame: "memmove@\u00A0/lib/x86_64-linux-gnu/libc.so.6\u3000",
    type: "native",
  },
  {
    name: "an em space before a runtime function's name",
    frame: "\u2003runtime.gopark",
    type: "go",
  },
  { name: "a name of spaces only", frame: "   ", type: "go" },
  {
    name: "a frame type in capitals with a tab",
    frame: "schedule",
    type: " Kernel\t",
  },
  { name: "a frame type in capitals", frame: "memset_erms", type: "NATIVE" },
  {
    name: "the Kelvin sign in site-packages",
    frame: "loadModel@/app/site-pac\u212Aages/model.py:3",
    type: "python",
  },
  {
    name: "the Kelvin sign in the kernel's file",
    frame: "ip_output@[\u212Aernel.kallsyms]",
    type: "native",
  },
  {
    name: "the Kelvin sign in the frame type",
    frame: "irq_exit",
    type: "\u212Aernel",
  },
  {
    name: "a capital I with a dot above in /usr/lib",
    frame: "pyHelper@/usr/l\u0130b/python3/helper.py:2",
    type: "python",
  },
  {
    name: "a library path in capitals",
    frame: "upperLib@/APP/NODE_MODULES/left-pad/index.js:1",
    type: "v8js",
  },
  {
    name: "a library path with backslashes",
    frame: "nugetLib@C:\\Users\\dev\\.nuget\\packages\\json\\Json.dll",
    type: "dotnet",
  },
  ...PROFILE_FRAME_ORIGIN_RULES.dependencyPathMarkers.map(
    (marker: string, index: number): OddFrame => {
      return {
        name: `a library under ${marker}`,
        frame: `dependency${index}@/srv/app/${marker}pkg/file${index}.js:${index + 1}`,
        type: "v8js",
      };
    },
  ),
  ...PROFILE_FRAME_ORIGIN_RULES.runtimePathPrefixes.map(
    (prefix: string, index: number): OddFrame => {
      return {
        name: `the runtime under ${prefix}`,
        frame: `runtimePath${index}@${prefix}lib/file${index}:${index + 1}`,
        type: "v8js",
      };
    },
  ),
  ...PROFILE_FRAME_ORIGIN_RULES.nativePathPrefixes.map(
    (prefix: string, index: number): OddFrame => {
      return {
        name: `the system under ${prefix}`,
        frame: `nativePath${index}@${prefix}x86_64/file${index}:${index + 1}`,
        type: "native",
      };
    },
  ),
  ...PROFILE_FRAME_ORIGIN_RULES.runtimeFunctionPrefixes.map(
    (prefix: string, index: number): OddFrame => {
      return {
        name: `a runtime function named ${prefix}`,
        frame: `${prefix}work${index}`,
        type: "go",
      };
    },
  ),
];

function oddStack(odd: OddFrame, index: number): StackFixture {
  return {
    frames: [odd.frame, `caller${index}@/app/src/callers.go:${index + 1}`],
    types: [odd.type, "go"],
  };
}

const NAMED_STACKS: Array<{ name: string; stack: StackFixture }> = [
  {
    // "nul\0a" in "b", and "nul" in "a\0b": joined alike, one function in the app.
    name: "two frames whose name and file join alike",
    stack: {
      frames: ["nul\u0000a@b", "nul@a\u0000b", "main@/app/src/main.go:10"],
      types: ["go", "go", "go"],
    },
  },
  {
    name: "frame types shorter than the stack",
    stack: {
      frames: [
        "short1@/app/src/short.go:1",
        "short2@/app/node_modules/x/short.js:2",
        "main@/app/src/main.go:10",
      ],
      types: ["native"],
    },
  },
  {
    name: "frame types longer than the stack",
    stack: {
      frames: ["long1@/app/src/long1.go:1"],
      types: ["kernel", "go", "native"],
    },
  },
  {
    name: "recursion",
    stack: {
      frames: [
        "fib@/app/src/fib.py:3",
        "fib@/app/src/fib.py:5",
        "fib@/app/src/fib.py:5",
        "main@/app/src/main.py:1",
      ],
      types: ["python", "python", "python", "python"],
    },
  },
  {
    name: "a stack under one set of frame types",
    stack: {
      frames: ["twoTypes@/app/src/two.go:9", "main@/app/src/main.go:10"],
      types: ["go", "go"],
    },
  },
  {
    name: "the same stack under another",
    stack: {
      frames: ["twoTypes@/app/src/two.go:9", "main@/app/src/main.go:10"],
      types: ["native", "native"],
    },
  },
  { name: "an empty stack", stack: { frames: [], types: [] } },
];

/*
 * Stacks of the same value: a function at two lines, the line the app keeps
 * the one of the stack it met first; three functions of the same self time,
 * listed in the order the app met them.
 */
const TIED_STACKS: Array<StackFixture> = [
  {
    frames: ["tied@/app/src/tie.go:1", "tieCaller@/app/src/tie.go:20"],
    types: ["go", "go"],
  },
  {
    frames: ["tied@/app/src/tie.go:2", "tieCaller@/app/src/tie.go:20"],
    types: ["native", "go"],
  },
  {
    frames: ["equalA@/app/src/equal.go:1", "main@/app/src/main.go:10"],
    types: ["go", "go"],
  },
  {
    frames: ["equalB@/app/src/equal.go:2", "main@/app/src/main.go:10"],
    types: ["go", "go"],
  },
  {
    frames: ["equalC@/app/src/equal.go:3", "main@/app/src/main.go:10"],
    types: ["go", "go"],
  },
];

/*
 * checkout's stacks: a library, the kernel or its own code at the leaf, a
 * function at many lines, recursion now and then; 37 values among more than
 * 10,000 stacks, so they tie all through and at the cut.
 */
function generatedStack(index: number): StackFixture {
  const work: string = `work${index % 500}@/app/src/gen/file${index % 97}.go:${(index % 400) + 1}`;
  const frames: Array<string> = [];
  const types: Array<string> = [];

  if (index % 3 === 0) {
    frames.push("merge@/app/node_modules/lodash/merge.js:12");
    types.push("v8js");
  } else if (index % 7 === 0) {
    frames.push("do_syscall_64");
    types.push("kernel");
  }

  frames.push(work, `dispatch@/app/src/gen/dispatch.go:${(index % 13) + 1}`);
  types.push("go", "go");

  if (index % 11 === 0) {
    frames.push("dispatch@/app/src/gen/dispatch.go:99");
    types.push("go");
  }

  frames.push("main@/app/src/main.go:10");
  types.push("go");

  return { frames, types };
}

function samples(): Array<SampleFixture> {
  const list: Array<SampleFixture> = [];

  ODD_FRAMES.forEach((odd: OddFrame, index: number) => {
    list.push({
      stack: oddStack(odd, index),
      value: 10_000 + index * 17,
      service: FRAMES,
    });
  });

  NAMED_STACKS.forEach(
    (named: { name: string; stack: StackFixture }, index: number) => {
      // In two samples: a function's samples count both.
      list.push({ stack: named.stack, value: 20_000 + index, service: FRAMES });
      list.push({ stack: named.stack, value: 300 + index, service: FRAMES });
    },
  );

  TIED_STACKS.forEach((stack: StackFixture) => {
    list.push({ stack, value: 5_000, service: FRAMES });
  });

  for (let index: number = 0; index < GENERATED_STACKS; index++) {
    const stack: StackFixture = generatedStack(index);
    const value: number = 1_000 + (index % 37) * 10;

    // Some in two samples: the same stack, its value their sum.
    if (index % 5 === 0) {
      list.push({ stack, value: value - 400, service: CHECKOUT });
      list.push({ stack, value: 400, service: CHECKOUT });
    } else {
      list.push({ stack, value, service: CHECKOUT });
    }
  }

  // One of the frames service's stacks, in checkout too.
  list.push({ stack: TIED_STACKS[0]!, value: 5_000, service: CHECKOUT });

  // billing has only allocations.
  list.push({
    stack: oddStack(ODD_FRAMES[0]!, 0),
    value: 64_000,
    service: BILLING,
    profileType: "alloc_space",
  });

  // None of these is any read's: each would be the heaviest stack if it were.
  const heavy: number = 9_000_000_000;
  list.push({
    stack: generatedStack(1),
    value: heavy,
    service: CHECKOUT,
    project: otherProjectId,
  });
  list.push({
    stack: generatedStack(2),
    value: heavy,
    service: CHECKOUT,
    time: new Date(windowEnd.getTime() + 30 * MINUTE),
  });

  return list;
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
    retentionDate: keptUntil,
  };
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

// A function list asked for as the route hands a body on: a field may be there, and undefined.
interface ListCase {
  name: string;
  request: {
    [Key in keyof FunctionListRequest]?: FunctionListRequest[Key] | undefined;
  };
}

function builder(name: string): BuildStatement {
  return (
    ProfileAggregationService as unknown as Record<string, BuildStatement>
  )[name]!.bind(ProfileAggregationService);
}

// The stack rows the flame graph reads, and the function list read before #12518.
const buildGroupedStackQuery: BuildStatement = builder(
  "buildGroupedStackQuery",
);
const buildWindowTotalQuery: BuildStatement = builder("buildWindowTotalQuery");

async function rowsOf(statement: Statement): Promise<Array<JSONObject>> {
  const result: Results = await ProfileSampleService.executeQuery(statement);
  const answer: { data?: Array<JSONObject> } = (await result.json()) as {
    data?: Array<JSONObject>;
  };

  return answer.data || [];
}

function filtersOf(request: FunctionListRequest): FlamegraphRequest {
  return {
    projectId: request.projectId,
    ...(request.startTime !== undefined && { startTime: request.startTime }),
    ...(request.endTime !== undefined && { endTime: request.endTime }),
    ...(request.serviceIds !== undefined && { serviceIds: request.serviceIds }),
    ...(request.excludedServiceIds !== undefined && {
      excludedServiceIds: request.excludedServiceIds,
    }),
    ...(request.profileType !== undefined && {
      profileType: request.profileType,
    }),
    ...(request.profileTypes !== undefined && {
      profileTypes: request.profileTypes,
    }),
  };
}

/*
 * ------------------------------------------------------------------
 * The function list as the app counted it before #12518, copied as it
 * was: the stack rows, counted, sorted and cut in the app.
 * ------------------------------------------------------------------
 */
async function functionListBefore(
  request: FunctionListRequest,
): Promise<FunctionListResult> {
  const filters: FlamegraphRequest = filtersOf(request);
  const [rows, windowTotalRows]: [Array<JSONObject>, Array<JSONObject>] =
    await Promise.all([
      rowsOf(buildGroupedStackQuery(filters)),
      rowsOf(buildWindowTotalQuery(filters)),
    ]);

  const items: Array<FunctionListItem> =
    ProfileAggregationService.buildFunctionList(rows);
  const sortBy: string = request.sortBy || "selfValue";

  items.sort((a: FunctionListItem, b: FunctionListItem) => {
    if (sortBy === "totalValue") {
      return b.totalValue - a.totalValue;
    }

    if (sortBy === "sampleCount") {
      return b.sampleCount - a.sampleCount;
    }

    if (sortBy === "ownValue") {
      return b.ownValue - a.ownValue || b.selfValue - a.selfValue;
    }

    return b.selfValue - a.selfValue;
  });

  const limit: number = request.limit ?? DEFAULT_LIMIT;

  return {
    functions: ProfileAggregationService.withOwnCodeLeaders(items, limit),
    windowTotal: Number(windowTotalRows[0]?.["windowTotal"] || 0),
    windowSampleCount: Number(windowTotalRows[0]?.["windowSampleCount"] || 0),
    truncated: rows.length >= MAX_STACK_FETCH,
  };
}

/*
 * Each service's hot spot as the app counted it before: its own function
 * list, sorted by self time, one function long. One service at a time, so
 * a busy service's stacks are parsed one service at a time.
 */
async function serviceHotSpotsBefore(
  request: ServiceHotSpotsRequest,
): Promise<Array<ServiceHotSpotsItem>> {
  const answers: Array<ServiceHotSpotsItem> = [];

  for (const serviceId of request.serviceIds) {
    const answer: FunctionListResult = await functionListBefore({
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

    answers.push({ serviceId: serviceId.toString(), ...answer });
  }

  return answers;
}

interface SentStatement {
  queryId: string;
  // The JSON the app received and parsed.
  jsonBytes: number;
}

/*
 * The ProfileSample statements a read sends, each under a query id of its
 * own, so system.query_log can say what each cost, and the size of the JSON
 * each answer came back as.
 */
function recordStatements(prefix: string): Array<SentStatement> {
  const sent: Array<SentStatement> = [];
  const executeQuery: typeof ProfileSampleService.executeQuery =
    ProfileSampleService.executeQuery.bind(ProfileSampleService);

  jest
    .spyOn(ProfileSampleService, "executeQuery")
    .mockImplementation(
      async (
        statement: Statement | string,
        options?: ClickhouseExecuteOptions,
      ): Promise<Results> => {
        const record: SentStatement = {
          queryId: `${prefix}_${sent.length}`,
          jsonBytes: 0,
        };
        sent.push(record);

        const result: Results = await executeQuery(statement, {
          ...(options || {}),
          queryId: record.queryId,
        });
        const answer: string = await result.text();
        record.jsonBytes = Buffer.byteLength(answer);

        return {
          json: async (): Promise<unknown> => {
            return JSON.parse(answer);
          },
        } as unknown as Results;
      },
    );

  return sent;
}

interface QueryCost {
  query: string;
  resultRows: number;
  jsonBytes: number;
  readRows: number;
  memoryUsage: number;
  durationMs: number;
}

async function costsOf(
  client: ClickhouseClient,
  sent: Array<SentStatement>,
): Promise<Array<QueryCost>> {
  await client.command({ query: "SYSTEM FLUSH LOGS" });

  const result: {
    json: () => Promise<{ data?: Array<JSONObject> }>;
  } = (await client.query({
    query: `SELECT query_id AS queryId, query, result_rows AS resultRows, read_rows AS readRows, memory_usage AS memoryUsage, query_duration_ms AS durationMs FROM system.query_log WHERE has({ids:Array(String)}, query_id) AND type = 'QueryFinish' ORDER BY query_id`,
    query_params: {
      ids: sent.map((statement: SentStatement): string => {
        return statement.queryId;
      }),
    },
    format: "JSON",
  })) as never;

  return ((await result.json()).data || []).map((row: JSONObject) => {
    return {
      query: String(row["query"]),
      resultRows: Number(row["resultRows"]),
      jsonBytes:
        sent.find((statement: SentStatement): boolean => {
          return statement.queryId === row["queryId"];
        })?.jsonBytes || 0,
      readRows: Number(row["readRows"]),
      memoryUsage: Number(row["memoryUsage"]),
      durationMs: Number(row["durationMs"]),
    };
  });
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

type Sort = "selfValue" | "totalValue" | "sampleCount" | "ownValue";

const SORTS: Array<Sort> = [
  "selfValue",
  "totalValue",
  "sampleCount",
  "ownValue",
];

integration("A window's functions, counted in ClickHouse", () => {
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

  test("the fixture: checkout has more unique stacks than a read keeps, their values tied at the cut", async () => {
    const rows: Array<JSONObject> = await rowsOf(
      buildGroupedStackQuery({
        projectId,
        ...window,
        serviceIds: ids(CHECKOUT),
      }),
    );

    expect(rows).toHaveLength(MAX_STACK_FETCH);

    const last: number = Number(rows[rows.length - 1]!["totalValue"]);
    const valuesAtTheCut: number = rows.filter((row: JSONObject) => {
      return Number(row["totalValue"]) === last;
    }).length;

    // The cut falls inside a run of stacks of the same value.
    expect(valuesAtTheCut).toBeGreaterThan(100);
    expect(
      new Set(
        rows.map((row: JSONObject) => {
          return row["totalValue"];
        }),
      ).size,
    ).toBeLessThan(40);
  });

  const limits: Array<number> = [0, 1, 7, DEFAULT_LIMIT, 200, 100000];

  test.each(
    SORTS.flatMap((sortBy: Sort) => {
      return limits.map((limit: number) => {
        return { sortBy, limit };
      });
    }),
  )(
    "checkout, by $sortBy, the first $limit: the list the app counted",
    async (entry: { sortBy: Sort; limit: number }) => {
      const request: FunctionListRequest = {
        projectId,
        ...window,
        serviceIds: ids(CHECKOUT),
        sortBy: entry.sortBy,
        limit: entry.limit,
      };

      const after: FunctionListResult =
        await ProfileAggregationService.getFunctionList(request);
      const before: FunctionListResult = await functionListBefore(request);

      expect(after).toEqual(before);
      expect(after.truncated).toBe(true);
      expect(after.functions.length).toBeGreaterThanOrEqual(
        Math.min(entry.limit, 1),
      );
    },
  );

  test.each(
    SORTS.flatMap((sortBy: Sort) => {
      return [1, 12, 100000].map((limit: number) => {
        return { sortBy, limit };
      });
    }),
  )(
    "a frame of every kind, by $sortBy, the first $limit: the list the app counted",
    async (entry: { sortBy: Sort; limit: number }) => {
      const request: FunctionListRequest = {
        projectId,
        ...window,
        serviceIds: ids(FRAMES),
        sortBy: entry.sortBy,
        limit: entry.limit,
      };

      const after: FunctionListResult =
        await ProfileAggregationService.getFunctionList(request);
      const before: FunctionListResult = await functionListBefore(request);

      expect(after).toEqual(before);
      expect(after.truncated).toBe(false);
    },
  );

  const listCases: Array<ListCase> = [
    { name: "the whole window", request: {} },
    {
      name: "every service but one",
      request: { excludedServiceIds: ids(CHECKOUT) },
    },
    {
      name: "a category's profile types",
      request: { profileTypes: ["cpu", "samples"] },
    },
    { name: "allocations", request: { profileTypes: ["alloc_space"] } },
    { name: "one profile type", request: { profileType: "cpu" } },
    { name: "no limit asked for", request: { limit: undefined } },
    // The route hands the body's limit on as it came.
    {
      name: "a limit sent as text",
      request: { limit: "5" as unknown as number },
    },
    { name: "a fraction of a limit", request: { limit: 2.5 } },
    { name: "a limit below zero", request: { limit: -3 } },
    { name: "a limit that is not a number", request: { limit: Number.NaN } },
    { name: "an endless limit", request: { limit: Number.POSITIVE_INFINITY } },
    {
      name: "a sort the list does not know",
      request: { sortBy: "name" as unknown as Sort },
    },
  ];

  test.each(listCases)(
    "$name: the list the app counted",
    async (entry: ListCase) => {
      const request: FunctionListRequest = {
        projectId,
        ...window,
        limit: 30,
        ...(entry.request as Partial<FunctionListRequest>),
      };

      const after: FunctionListResult =
        await ProfileAggregationService.getFunctionList(request);
      const before: FunctionListResult = await functionListBefore(request);

      expect(after).toEqual(before);
    },
  );

  test("each frame is the function the app makes of it", async () => {
    const answer: FunctionListResult =
      await ProfileAggregationService.getFunctionList({
        projectId,
        ...window,
        serviceIds: ids(FRAMES),
        limit: 100000,
      });

    function find(functionName: string, fileName: string): FunctionListItem {
      const found: FunctionListItem | undefined = answer.functions.find(
        (item: FunctionListItem): boolean => {
          return (
            item.functionName === functionName && item.fileName === fileName
          );
        },
      );

      expect(found).toBeDefined();
      return found!;
    }

    // A Windows path's line, and none where the colon is the drive's.
    expect(find("Handler.Run", "C:\\app\\Handler.cs").lineNumber).toBe(12);
    expect(find("Startup.Main", "C:\\app\\Startup.cs").lineNumber).toBe(0);
    // A port is no line.
    expect(
      find("loadCart", "https://cdn.example.com:8443/app.js").lineNumber,
    ).toBe(0);
    expect(find("fetchCart", "https://cdn.example.com/app.js").lineNumber).toBe(
      120,
    );
    // The first "@" splits a frame.
    expect(find("lambda", "1@/app/src/lambda.js").lineNumber).toBe(3);
    expect(find("tooLong", "/app/src/long.go:1234567890").lineNumber).toBe(0);
    expect(find("trailing", "/app/src/trailing.go:").lineNumber).toBe(0);
    expect(find("std::vector<int>::push_back", "").ownValue).toBe(0);

    /*
     * Two frames joined alike are one function, under the frame met first,
     * and in one stack, counted once.
     */
    const joined: FunctionListItem = find("nul\u0000a", "b");
    expect(joined.totalValue).toBe(20_000 + 300);
    expect(joined.selfValue).toBe(20_000 + 300);
    expect(joined.sampleCount).toBe(2);
    expect(
      answer.functions.some((item: FunctionListItem): boolean => {
        return item.functionName === "nul" && item.fileName === "a\u0000b";
      }),
    ).toBe(false);

    // Recursion counts a stack once.
    const fib: FunctionListItem = find("fib", "/app/src/fib.py");
    expect(fib.totalValue).toBe(20_003 + 303);
    expect(fib.selfValue).toBe(20_003 + 303);
    expect(fib.sampleCount).toBe(2);
    expect(fib.lineNumber).toBe(3);

    // Only JavaScript's trim and toLowerCase say these are not the application's own.
    for (const notOwn of [
      find("loadModel", "/app/site-pac\u212Aages/model.py"),
      find("ip_output", "[\u212Aernel.kallsyms]"),
      find("irq_exit", ""),
      find("readFile", "  node:fs"),
      find("memmove", "\u00A0/lib/x86_64-linux-gnu/libc.so.6\u3000"),
      find("\u2003runtime.gopark", ""),
      find("schedule", ""),
    ]) {
      expect(notOwn.ownValue).toBe(0);
    }

    // And these are its own.
    for (const own of [
      find("frozenEdge", "<frozen "),
      find("pyHelper", "/usr/l\u0130b/python3/helper.py"),
      find("runtime.main", "/app/src/runtime_main.go"),
      find("computeTotals", ""),
    ]) {
      expect(own.ownValue).toBeGreaterThan(0);
    }
  });

  test("checkout's tied stacks: a function's line is the one of the stack met first", async () => {
    const answer: FunctionListResult =
      await ProfileAggregationService.getFunctionList({
        projectId,
        ...window,
        serviceIds: ids(FRAMES),
        sortBy: "totalValue",
        limit: 100000,
      });
    const tied: FunctionListItem | undefined = answer.functions.find(
      (item: FunctionListItem): boolean => {
        return item.functionName === "tied";
      },
    );
    const lineOfTheFirstStack: number =
      stackHash(TIED_STACKS[0]!.frames) < stackHash(TIED_STACKS[1]!.frames)
        ? 1
        : 2;

    expect(tied!.totalValue).toBe(10_000);
    expect(tied!.lineNumber).toBe(lineOfTheFirstStack);
    expect(tied!.frameType).toBe(lineOfTheFirstStack === 1 ? "go" : "native");

    // Of the same self time, in the order the stacks are met: by their hash.
    const equal: Array<string> = answer.functions
      .filter((item: FunctionListItem): boolean => {
        return item.functionName.startsWith("equal");
      })
      .map((item: FunctionListItem): string => {
        return item.functionName;
      });
    const byHash: Array<string> = TIED_STACKS.slice(2)
      .map((stack: StackFixture): { name: string; hash: string } => {
        return {
          name: stack.frames[0]!.split("@")[0]!,
          hash: stackHash(stack.frames),
        };
      })
      .sort((a: { hash: string }, b: { hash: string }): number => {
        return a.hash < b.hash ? -1 : 1;
      })
      .map((entry: { name: string }): string => {
        return entry.name;
      });

    expect(equal).toEqual(byHash);
  });

  test.each([
    { name: "the frames service and checkout", services: [FRAMES, CHECKOUT] },
    {
      name: "with billing, CPU time",
      services: [FRAMES, CHECKOUT, BILLING],
      profileTypes: ["cpu"],
    },
    {
      name: "allocations",
      services: [BILLING, FRAMES],
      profileTypes: ["alloc_space"],
    },
    {
      name: "a service left out",
      services: [CHECKOUT, FRAMES],
      excludedServiceIds: [FRAMES],
    },
  ])(
    "each service's hot spot is the one the app counted: $name",
    async (entry: {
      services: Array<string>;
      profileTypes?: Array<string>;
      excludedServiceIds?: Array<string>;
    }) => {
      const request: ServiceHotSpotsRequest = {
        projectId,
        ...window,
        serviceIds: ids(...entry.services),
        ...(entry.profileTypes && { profileTypes: entry.profileTypes }),
        ...(entry.excludedServiceIds && {
          excludedServiceIds: ids(...entry.excludedServiceIds),
        }),
      };

      const after: Array<ServiceHotSpotsItem> =
        await ProfileAggregationService.getServiceHotSpots(request);
      const before: Array<ServiceHotSpotsItem> =
        await serviceHotSpotsBefore(request);

      expect(after).toEqual(before);
    },
  );

  test("only the functions shown cross the wire: the first by the sort and the own-code leaders", async () => {
    const run: string = `functions_shown_${process.pid}_${Date.now()}`;
    const request: FunctionListRequest = {
      projectId,
      ...window,
      serviceIds: ids(CHECKOUT),
      sortBy: "selfValue",
      limit: 5,
    };

    const sent: Array<SentStatement> = recordStatements(run);
    const answer: FunctionListResult =
      await ProfileAggregationService.getFunctionList(request);
    jest.restoreAllMocks();

    const stacksRun: string = `functions_stacks_${process.pid}_${Date.now()}`;
    const stacksSent: Array<SentStatement> = recordStatements(stacksRun);
    await rowsOf(
      buildGroupedStackQuery({
        projectId,
        ...window,
        serviceIds: ids(CHECKOUT),
      }),
    );
    jest.restoreAllMocks();

    const costs: Array<QueryCost> = await costsOf(client, sent);
    const functions: QueryCost = costs.find((cost: QueryCost) => {
      return cost.query.includes("sortRank");
    })!;
    const [stacks] = (await costsOf(client, stacksSent)) as [QueryCost];

    // Two statements: the functions and the window's total.
    expect(costs).toHaveLength(2);
    // Every row is a function the list shows.
    expect(functions.resultRows).toBe(answer.functions.length);
    expect(functions.resultRows).toBeLessThanOrEqual(
      5 + FUNCTION_LIST_OWN_CODE_LEADERS,
    );
    expect(stacks.resultRows).toBe(MAX_STACK_FETCH);
    expect(functions.jsonBytes * 50).toBeLessThan(stacks.jsonBytes);
  });
});

/*
 * ------------------------------------------------------------------
 * A busy hour: six services, each with more unique stacks than a read
 * keeps, forty frames a stack, a function at many lines, libraries and the
 * kernel at the leaves, generated in the server and hashed as the ingest
 * hashes them (PROFILE_FUNCTIONS_SAMPLES samples a service, by default
 * 24,000).
 * ------------------------------------------------------------------
 */

const BUSY_SAMPLES: number =
  Number(process.env["PROFILE_FUNCTIONS_SAMPLES"]) || 24000;
const BUSY_SERVICES: Array<string> = [1, 2, 3, 4, 5, 6].map(
  (index: number): string => {
    return `6a1d2c3b-0000-4000-8000-0000000001e${index}`;
  },
);
const FRAMES_A_STACK: number = 40;

// The read before #12518 streamed every service's stacks to the app.
const buildServiceStacksSelect: BuildStatement = builder(
  "buildServiceStacksSelect",
);

interface StreamedCost {
  jsonBytes: number;
  memoryUsage: number;
  durationMs: number;
}

integration("A busy hour's function lists, counted in ClickHouse", () => {
  const busyDatabase: string = `${database}_busy`;
  const busyProject: ObjectID = new ObjectID(
    "6a1d2c3b-0000-4000-8000-000000032518",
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
     * Two samples a stack, each stack one service's: forty frames of a
     * handler, a module and a line - the line is what makes most stacks of
     * a busy service unique - a library or the kernel at every third and
     * fifth leaf.
     */
    await client.command({
      query: `INSERT INTO ${busyDatabase}.${new ProfileSample().tableName} (projectId, primaryEntityId, primaryEntityType, profileId, traceId, spanId, time, timeUnixNano, stacktrace, stacktraceHash, frameTypes, value, profileType, retentionDate)
        SELECT
          {project:String},
          {services:Array(String)}[intDiv(number, 2) % length({services:Array(String)}) + 1],
          'Service',
          concat('profile-', toString(number % 120)),
          '',
          '',
          toDateTime64({start:DateTime64(9)}, 9) + toIntervalMillisecond((number * 7919) % 3540000),
          0,
          arrayMap(i -> multiIf(i = 0 AND intDiv(number, 2) % 3 = 0, 'merge@/app/node_modules/lodash/merge.js:12', i = 0 AND intDiv(number, 2) % 5 = 0, 'do_syscall_64', concat('handle', toString((intDiv(number, 2) + i) % 900), '@/app/src/module', toString(i % 17), '/handler', toString(i), '.go:', toString(intDiv(number, 2) * 7 + i))), range({frames:UInt32})) AS frames,
          lower(hex(SHA256(arrayStringConcat(frames, '|')))),
          arrayMap(i -> multiIf(i = 0 AND intDiv(number, 2) % 3 = 0, 'v8js', i = 0 AND intDiv(number, 2) % 5 = 0, 'kernel', 'go'), range({frames:UInt32})),
          toInt128(1000 + (number % 61) * 10),
          'cpu',
          {kept:Date}
        FROM numbers({rows:UInt64})`,
      query_params: {
        project: busyProject.toString(),
        services: BUSY_SERVICES,
        start: OneUptimeDate.toClickhouseDateTime64(windowStart),
        frames: FRAMES_A_STACK,
        rows: BUSY_SAMPLES * BUSY_SERVICES.length,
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

  function costLine(cost: {
    jsonBytes: number;
    memoryUsage: number;
    durationMs: number;
  }): string {
    return `${(cost.jsonBytes / 1024 / 1024).toFixed(2)} MB of JSON, ${(cost.memoryUsage / 1024 / 1024).toFixed(0)} MB of memory, ${cost.durationMs} ms`;
  }

  test("a function list: the list the app counted, from a few kilobytes instead of every kept stack's frames", async () => {
    const request: FunctionListRequest = {
      projectId: busyProject,
      ...window,
      sortBy: "selfValue",
      limit: 200,
    };
    const run: string = `${process.pid}_${Date.now()}`;

    const beforeSent: Array<SentStatement> = recordStatements(
      `busy_functions_before_${run}`,
    );
    const startedBefore: number = Date.now();
    const before: FunctionListResult = await functionListBefore(request);
    const beforeMs: number = Date.now() - startedBefore;
    jest.restoreAllMocks();

    const afterSent: Array<SentStatement> = recordStatements(
      `busy_functions_after_${run}`,
    );
    const startedAfter: number = Date.now();
    const after: FunctionListResult =
      await ProfileAggregationService.getFunctionList(request);
    const afterMs: number = Date.now() - startedAfter;
    jest.restoreAllMocks();

    expect(after).toEqual(before);
    expect(after.truncated).toBe(true);

    const stacks: QueryCost = (await costsOf(client, beforeSent)).find(
      (cost: QueryCost) => {
        return !cost.query.includes("AS windowTotal");
      },
    )!;
    const functions: QueryCost = (await costsOf(client, afterSent)).find(
      (cost: QueryCost) => {
        return cost.query.includes("sortRank");
      },
    )!;

    // eslint-disable-next-line no-console
    console.info(
      `A function list of ${BUSY_SAMPLES * BUSY_SERVICES.length} samples of ${FRAMES_A_STACK} frames. Before: the stacks read, ${costLine(stacks)}, counted in the app: ${beforeMs} ms in all. After: the functions counted in ClickHouse, ${costLine(functions)}: ${afterMs} ms in all.`,
    );

    expect(stacks.resultRows).toBe(MAX_STACK_FETCH);
    expect(functions.resultRows).toBe(after.functions.length);
    expect(functions.resultRows).toBeLessThanOrEqual(
      200 + FUNCTION_LIST_OWN_CODE_LEADERS,
    );
    expect(functions.jsonBytes * 100).toBeLessThan(stacks.jsonBytes);
    // Counting the stacks holds little more than reading them did.
    expect(functions.memoryUsage).toBeLessThan(3 * stacks.memoryUsage);
  });

  test("six services' hot spots: the ones the app counted, from a few kilobytes instead of every service's kept stacks", async () => {
    const request: ServiceHotSpotsRequest = {
      projectId: busyProject,
      ...window,
      serviceIds: ids(...BUSY_SERVICES),
    };
    const run: string = `${process.pid}_${Date.now()}`;

    // What the read before #12518 streamed: every service's kept stacks.
    const streamedId: string = `busy_hot_spots_streamed_${run}`;
    const streamedStatement: Statement = buildServiceStacksSelect({
      projectId: busyProject,
      ...window,
      serviceIds: ids(...BUSY_SERVICES),
    });
    streamedStatement.append(
      getQuerySettings({
        ...INTERACTIVE_READ_TIME_LIMIT,
        tier: "interactive",
        boundScanMemory: true,
        additionalSettings: { output_format_parallel_formatting: 0 },
      }),
    );
    const streamed: { stream: AsyncIterable<Buffer> } = (await client.exec({
      query: `${streamedStatement.query} FORMAT JSONEachRow`,
      query_params: streamedStatement.query_params,
      query_id: streamedId,
    })) as unknown as { stream: AsyncIterable<Buffer> };
    let streamedBytes: number = 0;

    for await (const chunk of streamed.stream) {
      streamedBytes += chunk.length;
    }

    const afterSent: Array<SentStatement> = recordStatements(
      `busy_hot_spots_after_${run}`,
    );
    const startedAfter: number = Date.now();
    const after: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(request);
    const afterMs: number = Date.now() - startedAfter;
    jest.restoreAllMocks();

    const functions: QueryCost = (await costsOf(client, afterSent)).find(
      (cost: QueryCost) => {
        return cost.query.includes("sortRank");
      },
    )!;
    const [streamedLog] = (await costsOf(client, [
      { queryId: streamedId, jsonBytes: streamedBytes },
    ])) as [QueryCost];
    const before: StreamedCost = {
      jsonBytes: streamedBytes,
      memoryUsage: streamedLog.memoryUsage,
      durationMs: streamedLog.durationMs,
    };

    // eslint-disable-next-line no-console
    console.info(
      `${BUSY_SERVICES.length} services' hot spots. Before: every service's stacks streamed, ${costLine(before)}. After: the functions counted in ClickHouse, ${costLine(functions)}: ${afterMs} ms in all.`,
    );

    expect(streamedLog.resultRows).toBe(MAX_STACK_FETCH * BUSY_SERVICES.length);
    for (const item of after) {
      expect(item.truncated).toBe(true);
      expect(item.functions.length).toBeGreaterThan(0);
    }
    expect(functions.resultRows).toBeLessThanOrEqual(
      BUSY_SERVICES.length * (1 + FUNCTION_LIST_OWN_CODE_LEADERS),
    );
    expect(functions.jsonBytes * 1000).toBeLessThan(before.jsonBytes);
    expect(functions.memoryUsage).toBeLessThan(3 * before.memoryUsage);

    // The same hot spots as each service's own list, counted in the app.
    expect(after).toEqual(await serviceHotSpotsBefore(request));
  });
});

describe("Profile functions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
