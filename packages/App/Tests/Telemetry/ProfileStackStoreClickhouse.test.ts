import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import ProfileStack from "Common/Models/AnalyticsModels/ProfileStack";
import Span from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService, {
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
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import Query from "Common/Server/Types/AnalyticsDatabase/Query";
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
 * Each profile stack stored once (#12234), against a real ClickHouse
 * server.
 *
 * Ingest writes a sample without its stack's frames once the stack is
 * stored in ProfileStackV1 and its write has settled (ProfileStackStore):
 * the sample keeps its stack's hash and frame types, and the reads take
 * the frames from the stored stack. Leaving the frames out is gated, and
 * the gate is off in the release that adds ProfileStackV1, so a rollback
 * to the release before loses none; the release after turns it on
 * (#12728). This suite runs with it on, as that release will. What must
 * not change is any answer a read gives. So this suite writes one set of
 * samples twice:
 *
 *   - as before #12234 (the old rows): every sample carries its frames;
 *   - as ingest writes them now (the new rows): five ingest jobs over 40
 *     minutes, each deciding with a ProfileStackBatch which of its samples
 *     leave their frames out, the real ProfileStackStore writing the
 *     stacks it stores into ProfileStackV1 through ProfileStackService. A
 *     stack's first samples carry their frames and its later ones do not;
 *     a stack with a "|" in a frame, or no frames, carries what it has; a
 *     stack another service keeps longer is stored again, for longer.
 *
 * and reads both with every read there is: flame graphs (the window, a
 * service, a profile, a trace), the function list, a function's focus,
 * the diff of two hours, the function comparison, each service's hot
 * spots, a Profiles monitor's stack share, the profile list, a profile's
 * samples as the pprof export and the REST API read them, and usage
 * billing. Every answer over the new rows is the answer over the old rows,
 * and the flame graphs and focuses are also the ones the reads gave before
 * #12234, their statements copied below as they were.
 *
 * At the bottom, a service profiled continuously: the bytes a sample row
 * takes on disk with its frames and without, and the flame graph read
 * over each.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Telemetry/ProfileStackStoreClickhouse.test.ts
 *
 * Add TEST_CLICKHOUSE_CLUSTER_NAME=<one of the server's clusters> to create
 * the tables as a clustered install has them - each model's Replicated
 * <table>Local on every shard and the Distributed table over them, from
 * the models' own statements - and read across the shards. The App Test
 * workflow provides a single server; the guard at the bottom fails the run
 * there if it ever goes missing.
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
  FunctionComparisonResult,
  FunctionFocusResult,
  FunctionListResult,
  ProfileSampleTime,
  ServiceHotSpotsItem,
  StackShareResult,
} from "Common/Server/Services/ProfileAggregationService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";
import ProfileService from "Common/Server/Services/ProfileService";
import ProfileStackService, {
  ProfileStackService as ProfileStackServiceClass,
} from "Common/Server/Services/ProfileStackService";
import ProfileStackStore, {
  ProfileStackBatch,
} from "Common/Server/Utils/Profile/ProfileStackStore";
import TelemetryFanInWriter, {
  FanInInsertTarget,
  FanInSubmitOptions,
  FanInSubmitResult,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

const clusterName: string | undefined =
  process.env["TEST_CLICKHOUSE_CLUSTER_NAME"]?.trim() || undefined;

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const run: string = `${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;

// What a read keeps (ProfileAggregationService.MAX_STACK_FETCH).
const MAX_STACK_FETCH: number = 10000;
// Unique generated stacks: more than a read keeps.
const GENERATED_STACKS: number = MAX_STACK_FETCH + 150;

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012234",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022234",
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
// Before any read's window: where the generated stacks are first sampled.
const earlyStart: Date = new Date(baselineStart.getTime() - HOUR);

const window: { startTime: Date; endTime: Date } = {
  startTime: windowStart,
  endTime: windowEnd,
};

const traceId: string = "0af7651916cd43dd8448eb211c80319c";
const storedSpan: string = "b7ad6b7169203331";
const neverStoredSpan: string = "53995c3f42cd8ad8";

// When the first ingest job runs; the others run JOB_MINUTES after it.
const ingestStart: Date = new Date();
const JOB_MINUTES: Array<number> = [0, 5, 11, 20, 40];

const RETENTION_IN_DAYS: number = 30;
// The search service keeps its profiles longer: its stacks are stored again, for longer.
const LONGER_RETENTION_IN_DAYS: number = 60;
const PAST_RETENTION_IN_DAYS: number = -2;

// A stack's hash as OtelProfilesIngestService stores it.
function stackHash(frames: ReadonlyArray<string>): string {
  return crypto.createHash("sha256").update(frames.join("|")).digest("hex");
}

function dateOnly(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date).substring(0, 10);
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
// The frames of HANDLE_ORDER as another profiler types them: one hash, one stored stack, two rows.
const HANDLE_ORDER_AS_NATIVE: StackFixture = {
  frames: HANDLE_ORDER.frames,
  types: ["native", "native", "native"],
};
// A "|" in a frame, what the hash joins frames with: its samples always carry their frames.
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
// No frames: nothing to store.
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

// First sampled by the third job.
const NEW_STACK: StackFixture = goStack([
  "refund@/app/src/refunds.go:31",
  "serve@/app/src/server.go:88",
  "main@/app/src/main.go:10",
]);
// The search service's own.
const SEARCH: StackFixture = goStack([
  "search@/app/src/search.go:9",
  "main@/app/src/main.go:10",
]);

function generatedStack(index: number): StackFixture {
  return goStack([
    `work${index}@/app/src/gen/file${index % 97}.go:${(index % 400) + 1}`,
    `dispatch@/app/src/gen/dispatch.go:${(index % 13) + 1}`,
    "main@/app/src/main.go:10",
  ]);
}

interface SampleFixture {
  stack: StackFixture;
  // The ingest job that writes it (JOB_MINUTES).
  job: number;
  /*
   * Millions of its value: its value is weight * 1,000,000 + its serial, so
   * every value is distinct and so is every stack's total.
   */
  weight: number;
  profileId: string;
  time?: Date | undefined;
  project?: ObjectID | undefined;
  service?: ObjectID | undefined;
  profileType?: string | undefined;
  traceId?: string | undefined;
  spanId?: string | undefined;
  retentionInDays?: number | undefined;
}

interface NumberedSample extends SampleFixture {
  serial: number;
}

function valueOf(sample: NumberedSample): number {
  return sample.weight * 1_000_000 + sample.serial;
}

function timeOf(sample: NumberedSample): Date {
  return (
    sample.time ||
    new Date(windowStart.getTime() + ((sample.serial * 7919) % (HOUR - MINUTE)))
  );
}

// As ingest dates it: the ingestion date plus its resource's retention.
function retentionOf(sample: NumberedSample): Date {
  return OneUptimeDate.addRemoveDays(
    ingestStart,
    sample.retentionInDays ?? RETENTION_IN_DAYS,
  );
}

function fixtureSamples(): Array<NumberedSample> {
  const list: Array<SampleFixture> = [];

  // Every named stack in every job, of three profiles; and in the hour before, for the diff.
  NAMED.forEach((stack: StackFixture, index: number): void => {
    for (let job: number = 0; job < JOB_MINUTES.length; job++) {
      list.push({
        stack,
        job,
        weight: 50_000 + index * 100 + job,
        profileId: `profile-named-${job % 3}`,
      });
    }

    list.push({
      stack,
      job: 4,
      weight: 40_000 + index * 100,
      profileId: "profile-baseline",
      time: new Date(baselineStart.getTime() + 10 * MINUTE + index * MINUTE),
    });
  });

  // A stack first sampled by the third job: its samples carry their frames until its write has settled.
  for (const job of [2, 3, 4]) {
    list.push({
      stack: NEW_STACK,
      job,
      weight: 45_000 + job,
      profileId: `profile-named-${job % 3}`,
    });
  }

  /*
   * More stacks than a read keeps, each first sampled before any read's
   * window: in the window, none of their samples carries its frames.
   */
  for (let index: number = 0; index < GENERATED_STACKS; index++) {
    const stack: StackFixture = generatedStack(index);

    list.push({
      stack,
      job: 0,
      weight: 0,
      profileId: `profile-early-${index % 40}`,
      time: new Date(earlyStart.getTime() + index * 100),
    });
    list.push({
      stack,
      job: 2 + (index % 3),
      weight: index + 1,
      profileId: `profile-gen-${index % 40}`,
    });

    // Some in two samples: the same stack, its total their sum.
    if (index % 7 === 0) {
      list.push({
        stack,
        job: 4,
        weight: 0,
        profileId: `profile-gen-${index % 40}`,
      });
    }
  }

  // The search service: its own stack, and one of checkout's, kept twice as long.
  for (const job of [2, 3, 4]) {
    list.push({
      stack: SEARCH,
      job,
      weight: 30_000 + job,
      service: searchService,
      profileId: "profile-search",
      retentionInDays: LONGER_RETENTION_IN_DAYS,
    });
    list.push({
      stack: HANDLE_ORDER,
      job,
      weight: 31_000 + job,
      service: searchService,
      profileId: "profile-search",
      retentionInDays: LONGER_RETENTION_IN_DAYS,
    });
  }

  /*
   * None of these is any read's - another project, before or after the
   * window, another profile type, past its retention - though each would
   * be the heaviest stack if it were. Each is stored, so written without
   * its frames.
   */
  const heavy: number = 9_000_000;

  list.push({
    stack: generatedStack(5),
    job: 0,
    weight: heavy,
    project: otherProjectId,
    profileId: "profile-other",
  });
  list.push({
    stack: generatedStack(5),
    job: 3,
    weight: heavy + 1,
    project: otherProjectId,
    profileId: "profile-other",
  });
  list.push({
    stack: generatedStack(6),
    job: 3,
    weight: heavy,
    profileId: "profile-before",
    time: new Date(windowStart.getTime() - 30 * MINUTE),
  });
  list.push({
    stack: generatedStack(7),
    job: 3,
    weight: heavy,
    profileId: "profile-after",
    time: new Date(windowEnd.getTime() + 30 * MINUTE),
  });
  list.push({
    stack: generatedStack(8),
    job: 3,
    weight: heavy,
    profileId: "profile-alloc",
    profileType: "alloc_space",
  });
  list.push({
    stack: generatedStack(9),
    job: 3,
    weight: heavy,
    profileId: "profile-expired",
    retentionInDays: PAST_RETENTION_IN_DAYS,
  });

  // A trace's samples: of its stored span, and of a span it never stored.
  list.push({
    stack: HANDLE_ORDER,
    job: 3,
    weight: 60_000,
    profileId: "profile-trace",
    traceId,
    spanId: storedSpan,
  });
  list.push({
    stack: MARSHAL,
    job: 4,
    weight: 61_000,
    profileId: "profile-trace",
    traceId,
    spanId: storedSpan,
  });
  list.push({
    stack: BITSET,
    job: 3,
    weight: 62_000,
    profileId: "profile-trace",
    traceId,
    spanId: neverStoredSpan,
  });

  return list.map((sample: SampleFixture, index: number): NumberedSample => {
    return { ...sample, serial: index + 1 };
  });
}

function sampleRow(
  sample: NumberedSample,
  frames: ReadonlyArray<string>,
): JSONObject {
  return {
    projectId: (sample.project || projectId).toString(),
    primaryEntityId: (sample.service || checkoutService).toString(),
    primaryEntityType: "Service",
    profileId: sample.profileId,
    traceId: sample.traceId || "",
    spanId: sample.spanId || "",
    time: OneUptimeDate.toClickhouseDateTime64(timeOf(sample)),
    timeUnixNano: "0",
    stacktrace: [...frames],
    stacktraceHash: stackHash(sample.stack.frames),
    frameTypes: sample.stack.types,
    value: String(valueOf(sample)),
    profileType: sample.profileType || "cpu",
    labels: { "thread.name": `worker-${sample.job}` },
    retentionDate: OneUptimeDate.toClickhouseDateTime(retentionOf(sample)),
  };
}

// One profile row for each profile the samples name, as the profiles worker writes them.
function profileRows(samples: Array<NumberedSample>): Array<JSONObject> {
  const byProfile: Map<string, Array<NumberedSample>> = new Map<
    string,
    Array<NumberedSample>
  >();

  for (const sample of samples) {
    const key: string = `${(sample.project || projectId).toString()}/${sample.profileId}`;
    const group: Array<NumberedSample> = byProfile.get(key) || [];

    group.push(sample);
    byProfile.set(key, group);
  }

  return Array.from(byProfile.values()).map(
    (group: Array<NumberedSample>): JSONObject => {
      const first: NumberedSample = group[0]!;
      let start: number = Number.MAX_SAFE_INTEGER;
      let end: number = 0;
      let retention: Date = retentionOf(first);

      for (const sample of group) {
        start = Math.min(start, timeOf(sample).getTime());
        end = Math.max(end, timeOf(sample).getTime());

        if (retentionOf(sample).getTime() > retention.getTime()) {
          retention = retentionOf(sample);
        }
      }

      const traced: NumberedSample | undefined = group.find(
        (sample: NumberedSample): boolean => {
          return Boolean(sample.traceId);
        },
      );
      const service: ObjectID = first.service || checkoutService;

      return {
        projectId: (first.project || projectId).toString(),
        primaryEntityId: service.toString(),
        primaryEntityType: "Service",
        profileId: first.profileId,
        traceId: traced?.traceId || "",
        spanId: traced?.spanId || "",
        startTime: OneUptimeDate.toClickhouseDateTime64(new Date(start)),
        endTime: OneUptimeDate.toClickhouseDateTime64(new Date(end)),
        durationNano: String((end - start) * 1_000_000),
        profileType: first.profileType || "cpu",
        unit: "nanoseconds",
        periodType: "cpu",
        period: "10000000",
        attributes: {
          "service.name": service === searchService ? "search" : "checkout",
        },
        sampleCount: group.length,
        retentionDate: OneUptimeDate.toClickhouseDateTime(retention),
      };
    },
  );
}

/*
 * ------------------------------------------------------------------
 * The stack reads as ProfileAggregationService sent them before #12234,
 * copied as they were (#12258): the heaviest hashes ranked, their samples
 * grouped by (stacktraceHash, frameTypes), each stack's frames from any of
 * its samples, since every sample carried them. A function's focus kept
 * its function's stacks in both passes.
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

function functionFilterBefore(
  functionName: string,
  fileName: string,
): Statement {
  return fileName
    ? SQL` AND arrayExists(x -> (x = ${{
        type: TableColumnType.Text,
        value: `${functionName}@${fileName}`,
      }} OR startsWith(x, ${{
        type: TableColumnType.Text,
        value: `${functionName}@${fileName}:`,
      }})), stacktrace)`
    : SQL` AND has(stacktrace, ${{
        type: TableColumnType.Text,
        value: functionName,
      }})`;
}

function stackQueryBefore(
  request: FlamegraphRequest,
  functionFilter: Statement | null,
): Statement {
  const where: Statement = SQL` WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: request.projectId,
  }}`;

  appendSampleFilters(where, request);

  if (functionFilter) {
    where.append(functionFilter);
  }

  const statement: Statement = SQL`
      SELECT
        stackFrames AS stacktrace,
        frameTypes,
        totalValue,
        sampleCount
      FROM (
        SELECT
          stacktraceHash,
          any(stacktrace) AS stackFrames,
          frameTypes,
          toFloat64(sum(value)) AS totalValue,
          count() AS sampleCount
        FROM ${AnalyticsTableName.ProfileSample}`;

  statement.append(where);

  statement.append(
    SQL` AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ${AnalyticsTableName.ProfileSample}`,
  );

  statement.append(where);

  statement.append(
    SQL` GROUP BY stacktraceHash
           ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC
           LIMIT ${{
             type: TableColumnType.Number,
             value: MAX_STACK_FETCH,
           }})
        GROUP BY stacktraceHash, frameTypes
      )
      ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC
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
      additionalSettings: { output_format_parallel_formatting: 0 },
    }),
  );

  return statement;
}

// The stack read as it is now.
type BuildStackQuery = (request: FlamegraphRequest) => Statement;

const groupedStackQuery: BuildStackQuery = (
  ProfileAggregationService as unknown as {
    buildGroupedStackQuery: BuildStackQuery;
  }
).buildGroupedStackQuery.bind(ProfileAggregationService);

// ------------------------------------------------------------------

interface TestDatabase {
  name: string;
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}

async function connect(name: string): Promise<TestDatabase> {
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
    database: name,
    request_timeout: 300000,
  };

  const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);
  const client: ClickhouseClient = await clickhouse.connect(options);

  return { name, clickhouse, client };
}

async function drop(target: TestDatabase | undefined): Promise<void> {
  if (!target) {
    return;
  }

  await target.client.command({
    query: `DROP DATABASE IF EXISTS ${target.name}${
      clusterName ? ` ON CLUSTER '${clusterName}'` : ""
    } SYNC`,
  });
  await target.clickhouse.disconnect();
}

// Inserts into a Distributed table reach every shard before the insert returns.
const INSERT_SETTINGS: { insert_distributed_sync?: 1 } = clusterName
  ? { insert_distributed_sync: 1 }
  : {};

function storageTableOf(tableName: string): string {
  return clusterName ? `${tableName}Local` : tableName;
}

async function createTables(
  target: TestDatabase,
  modelTypes: Array<{ new (): AnalyticsBaseModel }>,
): Promise<void> {
  for (const modelType of modelTypes) {
    const model: AnalyticsBaseModel = new modelType();
    const generator: StatementGenerator<AnalyticsBaseModel> =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: modelType,
        database: target.clickhouse,
      });

    if (clusterName) {
      // The Distributed engine names the database it reads from the environment.
      const databaseInEnvironment: string | undefined =
        process.env["CLICKHOUSE_DATABASE"];

      process.env["CLICKHOUSE_DATABASE"] = target.name;

      try {
        for (const statement of [
          generator.toTableCreateStatement(),
          generator.toDistributedTableCreateStatement(),
        ]) {
          await target.client.command({
            query: statement.query,
            query_params: statement.query_params,
          });
        }
      } finally {
        if (databaseInEnvironment === undefined) {
          delete process.env["CLICKHOUSE_DATABASE"];
        } else {
          process.env["CLICKHOUSE_DATABASE"] = databaseInEnvironment;
        }
      }

      // A row past its retention stays until the test drops it, so both databases keep the same rows.
      await target.client.command({
        query: `SYSTEM STOP TTL MERGES ON CLUSTER '${clusterName}' ${target.name}.${storageTableOf(model.tableName)}`,
      });

      continue;
    }

    /*
     * One server: the model's columns under a plain MergeTree named like
     * the Distributed table the reads use, as the other profile suites
     * have them. The stacks' table keeps its engine, TTL and settings, so a
     * stack's rows fold as they merge.
     */
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );
    const isStackTable: boolean =
      model.tableEngine === AnalyticsTableEngine.AggregatingMergeTree;

    await target.client.command({
      query: `CREATE TABLE ${target.name}.${model.tableName} (${columns.query}) ENGINE = ${
        isStackTable ? "AggregatingMergeTree" : "MergeTree"
      } PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})${
        isStackTable
          ? ` TTL ${model.ttlExpression} SETTINGS ${model.tableSettings}`
          : ""
      }`,
      query_params: columns.query_params,
    });
  }
}

async function rowsIn(
  target: TestDatabase,
  query: string,
): Promise<Array<JSONObject>> {
  const result: {
    json: () => Promise<{ data?: Array<JSONObject> }>;
  } = (await target.client.query({ query, format: "JSON" })) as never;

  return (await result.json()).data || [];
}

/*
 * The services a read goes through, wired to one database: its reads, its
 * inserts and the statements its generator writes.
 */
interface WiredService {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
  statementGenerator: StatementGenerator<AnalyticsBaseModel>;
}

const WIRED: Array<{
  service: WiredService;
  modelType: { new (): AnalyticsBaseModel };
}> = [
  {
    service: ProfileSampleService as unknown as WiredService,
    modelType: ProfileSample,
  },
  {
    service: ProfileStackService as unknown as WiredService,
    modelType: ProfileStack,
  },
  {
    service: ProfileService as unknown as WiredService,
    modelType: Profile,
  },
];

const UNWIRED: Array<WiredService> = WIRED.map(
  (entry: { service: WiredService }): WiredService => {
    return {
      database: entry.service.database,
      databaseClient: entry.service.databaseClient,
      ingestDatabase: entry.service.ingestDatabase,
      ingestDatabaseClient: entry.service.ingestDatabaseClient,
      statementGenerator: entry.service.statementGenerator,
    };
  },
);

function wire(target: TestDatabase): void {
  for (const entry of WIRED) {
    entry.service.database = target.clickhouse;
    entry.service.databaseClient = target.client;
    entry.service.ingestDatabase = target.clickhouse;
    entry.service.ingestDatabaseClient = target.client;
    entry.service.statementGenerator =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: entry.modelType,
        database: target.clickhouse,
      });
  }
}

function unwire(): void {
  WIRED.forEach((entry: { service: WiredService }, index: number): void => {
    Object.assign(entry.service, UNWIRED[index]!);
  });
}

interface WrittenRows {
  samples: Array<NumberedSample>;
  // Every sample with its frames, as before #12234.
  old: Array<JSONObject>;
  // As ingest writes them now.
  new: Array<JSONObject>;
}

/*
 * The samples, job by job, as the profiles worker writes them: each job a
 * ProfileStackBatch, the clock at the job's minute. The stacks the store
 * writes go through the fan-in writer, here straight into the wired
 * database's ProfileStackV1, acked once ClickHouse took them, as the
 * writer acks them.
 */
async function writeAsIngestDoes(
  samples: Array<NumberedSample>,
): Promise<WrittenRows> {
  const written: WrittenRows = { samples: [], old: [], new: [] };
  let clock: Date = ingestStart;

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(clock.getTime());
  });
  jest
    .spyOn(TelemetryFanInWriter, "submit")
    .mockImplementation(
      async (
        target: FanInInsertTarget,
        rows: Array<JSONObject>,
        options?: FanInSubmitOptions,
      ): Promise<FanInSubmitResult> => {
        await target.insertJsonRows(rows, {
          clickhouseSettings: options?.clickhouseSettings,
        });

        return { flushed: Promise.resolve() };
      },
    );

  try {
    for (let job: number = 0; job < JOB_MINUTES.length; job++) {
      clock = new Date(ingestStart.getTime() + JOB_MINUTES[job]! * MINUTE);

      /*
       * With the gate on, as the release that turns it on writes samples
       * (#12728): this release keeps every sample's frames, which reads
       * the same as the old rows by construction.
       */
      const batch: ProfileStackBatch = new ProfileStackBatch({
        leavesOutFrames: true,
      });

      for (const sample of samples) {
        if (sample.job !== job) {
          continue;
        }

        const leavesOutFrames: boolean = batch.leavesOutFrames({
          projectId: (sample.project || projectId).toString(),
          stacktraceHash: stackHash(sample.stack.frames),
          frames: sample.stack.frames,
          retentionDate: retentionOf(sample),
          now: clock,
        });

        written.samples.push(sample);
        written.old.push(sampleRow(sample, sample.stack.frames));
        written.new.push(
          sampleRow(sample, leavesOutFrames ? [] : sample.stack.frames),
        );
      }

      batch.write();
      await ProfileStackStore.whenIdle();
    }
  } finally {
    jest.restoreAllMocks();
  }

  return written;
}

async function insertRows(
  target: TestDatabase,
  tableName: string,
  rows: Array<JSONObject>,
): Promise<void> {
  await target.client.insert({
    table: `${target.name}.${tableName}`,
    values: rows,
    format: "JSONEachRow",
    clickhouse_settings: INSERT_SETTINGS,
  });
}

// One read over the old rows and over the new.
interface Both<T> {
  before: T;
  after: T;
}

interface UsageRow {
  primaryEntityId: string;
  primaryEntityType: string | null;
  rowCount: number;
  estimatedBytes: number;
}

function sortedUsage(rows: Array<UsageRow>): Array<UsageRow> {
  return [...rows].sort((a: UsageRow, b: UsageRow): number => {
    return `${a.primaryEntityId}/${a.primaryEntityType}`.localeCompare(
      `${b.primaryEntityId}/${b.primaryEntityType}`,
    );
  });
}

function bytesOf(rows: Array<UsageRow>): number {
  return rows.reduce((total: number, row: UsageRow): number => {
    return total + row.estimatedBytes;
  }, 0);
}

integration(
  "Each profile stack stored once: every read answers as before",
  () => {
    let oldRows: TestDatabase | undefined;
    let newRows: TestDatabase | undefined;
    let written: WrittenRows = { samples: [], old: [], new: [] };
    let executeQuery: typeof ProfileSampleService.executeQuery;
    const clusterInEnvironment: string | undefined =
      process.env["CLICKHOUSE_CLUSTER_NAME"];

    beforeAll(async (): Promise<void> => {
      if (clusterName) {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = clusterName;
      }

      oldRows = await connect(`profile_stack_store_old_${run}`);
      newRows = await connect(`profile_stack_store_new_${run}`);

      for (const target of [oldRows, newRows]) {
        await createTables(target, [
          Span,
          Profile,
          ProfileSample,
          ProfileStack,
        ]);
      }

      // The stacks ingest stores go to the new rows' database.
      ProfileStackStore.forget();
      wire(newRows);

      const samples: Array<NumberedSample> = fixtureSamples();

      written = await writeAsIngestDoes(samples);

      for (const [target, rows] of [
        [oldRows, written.old],
        [newRows, written.new],
      ] as Array<[TestDatabase, Array<JSONObject>]>) {
        await insertRows(target, new Span().tableName, [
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
            retentionDate: dateOnly(
              OneUptimeDate.addRemoveDays(new Date(), 30),
            ),
          },
        ]);
        await insertRows(target, new Profile().tableName, profileRows(samples));
        await insertRows(target, new ProfileSample().tableName, rows);
      }

      if (clusterName) {
        // The stacks went through the Distributed table: on to the shards.
        await newRows.client.command({
          query: `SYSTEM FLUSH DISTRIBUTED ${newRows.name}.${AnalyticsTableName.ProfileStack}`,
        });
      }

      executeQuery =
        ProfileSampleService.executeQuery.bind(ProfileSampleService);
    });

    afterAll(async (): Promise<void> => {
      unwire();
      ProfileStackStore.forget();

      await drop(oldRows);
      await drop(newRows);

      if (clusterInEnvironment === undefined) {
        delete process.env["CLICKHOUSE_CLUSTER_NAME"];
      } else {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = clusterInEnvironment;
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    // A read over the old rows, then over the new.
    async function readBoth<T>(read: () => Promise<T>): Promise<Both<T>> {
      wire(oldRows!);
      const before: T = await read();

      wire(newRows!);
      const after: T = await read();

      return { before, after };
    }

    /*
     * A read as it was before #12234, over the old rows: the stack
     * statements it sends are swapped for the ones it sent then, in the order
     * it sends them, everything else left as it is.
     */
    async function readBefore<T>(
      before: Array<Statement>,
      read: () => Promise<T>,
    ): Promise<T> {
      const queue: Array<Statement> = [...before];

      wire(oldRows!);

      jest
        .spyOn(ProfileSampleService, "executeQuery")
        .mockImplementation(
          async (
            statement: Statement | string,
            options?: ClickhouseExecuteOptions,
          ): Promise<Results> => {
            const query: string =
              typeof statement === "string" ? statement : statement.query;

            if (!query.includes("heaviestStackHashes")) {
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

    function carriesFrames(index: number): boolean {
      return (written.new[index]!["stacktrace"] as Array<string>).length > 0;
    }

    function whereSamples(
      keep: (sample: NumberedSample) => boolean,
    ): Array<boolean> {
      const carried: Array<boolean> = [];

      written.samples.forEach((sample: NumberedSample, index: number): void => {
        if (keep(sample)) {
          carried.push(carriesFrames(index));
        }
      });

      return carried;
    }

    test("the new rows: a stack's samples carry its frames until it is stored and settled, then its hash alone", async () => {
      // The same rows but for the frames.
      expect(written.new).toHaveLength(written.old.length);

      written.new.forEach((row: JSONObject, index: number): void => {
        expect({ ...row, stacktrace: null }).toEqual({
          ...written.old[index]!,
          stacktrace: null,
        });
      });

      // Every sample of the first two jobs: the stacks' writes had not settled.
      expect(
        whereSamples((sample: NumberedSample): boolean => {
          return sample.job <= 1 && sample.stack !== EMPTY;
        }).every(Boolean),
      ).toBe(true);

      // A stored stack's samples in the later jobs carry none.
      for (const stack of [
        HANDLE_ORDER,
        HANDLE_ORDER_LATER_LINE,
        MARSHAL,
        HANDLE_ORDER_AS_NATIVE,
        SYSCALL,
        LODASH,
      ]) {
        expect(
          whereSamples((sample: NumberedSample): boolean => {
            return (
              sample.stack === stack &&
              sample.job >= 2 &&
              !sample.service &&
              !sample.traceId
            );
          }),
        ).toEqual([false, false, false, false]);
      }

      // The "|" stack always carries its frames.
      expect(
        whereSamples((sample: NumberedSample): boolean => {
          return sample.stack === BITSET;
        }).every(Boolean),
      ).toBe(true);

      // First sampled by the third job: stored then, settled by the fifth.
      expect(
        whereSamples((sample: NumberedSample): boolean => {
          return sample.stack === NEW_STACK;
        }),
      ).toEqual([true, true, false]);
      expect(
        whereSamples((sample: NumberedSample): boolean => {
          return sample.stack === SEARCH;
        }),
      ).toEqual([true, true, false]);

      /*
       * Kept twice as long by the search service: stored again, for longer.
       * Its row already there outlives the new one's settling, so only the
       * job that stores it again keeps the frames.
       */
      expect(
        whereSamples((sample: NumberedSample): boolean => {
          return (
            sample.stack === HANDLE_ORDER && sample.service === searchService
          );
        }),
      ).toEqual([true, false, false]);

      // In the window, no generated stack's sample carries frames.
      const generated: Array<boolean> = whereSamples(
        (sample: NumberedSample): boolean => {
          return sample.profileId.startsWith("profile-gen-");
        },
      );

      expect(generated.length).toBeGreaterThan(GENERATED_STACKS);
      expect(generated.some(Boolean)).toBe(false);

      // As ClickHouse holds them.
      const frameless: Array<JSONObject> = await rowsIn(
        newRows!,
        `SELECT countIf(empty(stacktrace) AND stacktraceHash != '') AS frameless, count() AS samples FROM ${newRows!.name}.${AnalyticsTableName.ProfileSample} WHERE projectId = '${projectId.toString()}' AND time >= '${OneUptimeDate.toClickhouseDateTime(windowStart)}' AND time < '${OneUptimeDate.toClickhouseDateTime(windowEnd)}'`,
      );

      expect(Number(frameless[0]!["frameless"])).toBeGreaterThan(
        GENERATED_STACKS,
      );

      /*
       * One row a stored stack and project, the stack stored again for the
       * search service a row of its own, kept longer; the "|" stack and the
       * empty one are not stored.
       */
      const stored: Array<JSONObject> = await rowsIn(
        newRows!,
        `SELECT projectId, count() AS storedRows, uniqExact(stacktraceHash) AS stacks, countIf(stacktraceHash = '${stackHash(HANDLE_ORDER.frames)}') AS handleOrderRows, countIf(stacktraceHash IN ('${stackHash(BITSET.frames)}', '${stackHash([])}')) AS neverStored FROM ${newRows!.name}.${AnalyticsTableName.ProfileStack} GROUP BY projectId ORDER BY projectId`,
      );

      expect(stored).toHaveLength(2);

      const ours: JSONObject = stored.find((row: JSONObject): boolean => {
        return row["projectId"] === projectId.toString();
      })!;

      // Six named stacks are five hashes, and the new stack, the search service's and the generated.
      expect(Number(ours["stacks"])).toBe(5 + 1 + 1 + GENERATED_STACKS);
      expect(Number(ours["storedRows"])).toBe(5 + 1 + 1 + GENERATED_STACKS + 1);
      expect(Number(ours["handleOrderRows"])).toBe(2);
      expect(Number(ours["neverStored"])).toBe(0);

      const theirs: JSONObject = stored.find((row: JSONObject): boolean => {
        return row["projectId"] === otherProjectId.toString();
      })!;

      expect(Number(theirs["stacks"])).toBe(1);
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
      {
        name: "a profile of mixed rows",
        request: { profileId: "profile-named-1" },
      },
      {
        name: "a profile whose rows carry no frames",
        request: { profileId: "profile-gen-3" },
      },
      { name: "a trace, its stored spans only", request: { traceId } },
      {
        name: "a trace's span",
        request: { traceId, spanIds: [neverStoredSpan] },
      },
    ])(
      "a flame graph is the one read before #12234: $name",
      async (entry: { request: Partial<FlamegraphRequest> }) => {
        const request: FlamegraphRequest = {
          projectId,
          ...(entry.request.traceId ? {} : window),
          ...entry.request,
        };
        const read: () => Promise<FlamegraphResult> =
          (): Promise<FlamegraphResult> => {
            return ProfileAggregationService.getFlamegraph(request);
          };

        const before: FlamegraphResult = await readBefore(
          [stackQueryBefore(request, null)],
          read,
        );
        const now: Both<FlamegraphResult> = await readBoth(read);

        expect(before.flamegraph.totalValue).toBeGreaterThan(0);
        expect(now.before).toEqual(before);
        expect(now.after).toEqual(before);
      },
    );

    test("the window's flame graph is cut at the heaviest 10,000 stacks, as before", async () => {
      const both: Both<FlamegraphResult> = await readBoth(
        (): Promise<FlamegraphResult> => {
          return ProfileAggregationService.getFlamegraph({
            projectId,
            ...window,
          });
        },
      );
      const before: FlamegraphResult = both.before;
      const after: FlamegraphResult = both.after;

      expect(before.truncated).toBe(true);
      expect(after.truncated).toBe(true);

      // The stack rows themselves, frames and all.
      const rows: Both<Array<JSONObject>> = await readBoth(
        async (): Promise<Array<JSONObject>> => {
          const result: Results = await ProfileSampleService.executeQuery(
            groupedStackQuery({ projectId, ...window }),
          );

          return (
            ((await result.json()) as { data?: Array<JSONObject> }).data || []
          );
        },
      );

      expect(rows.before).toHaveLength(MAX_STACK_FETCH);
      expect(rows.after).toEqual(rows.before);

      // Every stack kept has its frames but the one sampled with none.
      expect(
        rows.after.filter((row: JSONObject): boolean => {
          return (row["stacktrace"] as Array<string>).length === 0;
        }),
      ).toHaveLength(1);
    });

    test.each([
      { sortBy: "selfValue" as const, limit: 50, request: {} },
      { sortBy: "totalValue" as const, limit: 500, request: {} },
      { sortBy: "ownValue" as const, limit: 200, request: {} },
      { sortBy: "sampleCount" as const, limit: 20, request: {} },
      {
        sortBy: "selfValue" as const,
        limit: 50,
        request: { serviceIds: [searchService] },
      },
      {
        sortBy: "totalValue" as const,
        limit: 50,
        request: { profileId: "profile-gen-3" },
      },
    ])(
      "a function list is the one over the old rows: by $sortBy, the first $limit",
      async (entry: {
        sortBy: "selfValue" | "totalValue" | "ownValue" | "sampleCount";
        limit: number;
        request: Partial<FlamegraphRequest>;
      }) => {
        const both: Both<FunctionListResult> = await readBoth(
          (): Promise<FunctionListResult> => {
            return ProfileAggregationService.getFunctionList({
              projectId,
              ...window,
              ...entry.request,
              sortBy: entry.sortBy,
              limit: entry.limit,
            });
          },
        );
        const before: FunctionListResult = both.before;
        const after: FunctionListResult = both.after;

        expect(before.functions.length).toBeGreaterThan(0);
        expect(after).toEqual(before);
      },
    );

    test.each([
      { functionName: "handleOrder", fileName: "/app/src/orders.go" },
      { functionName: "main", fileName: "/app/src/main.go" },
      { functionName: "do_syscall_64", fileName: "" },
      // Its window's samples all carry no frames.
      { functionName: "work12", fileName: "/app/src/gen/file12.go" },
      { functionName: "dispatch", fileName: "/app/src/gen/dispatch.go" },
      // Its samples always carry their frames.
      {
        functionName: "std::operator|",
        fileName: "/usr/include/c++/12/bitset",
      },
      { functionName: "nowhere", fileName: "/app/src/none.go" },
    ])(
      "a function's focus is the one read before #12234: $functionName",
      async (focus: { functionName: string; fileName: string }) => {
        const request: FlamegraphRequest = { projectId, ...window };
        const read: () => Promise<FunctionFocusResult> =
          (): Promise<FunctionFocusResult> => {
            return ProfileAggregationService.getFunctionFocus({
              ...request,
              ...focus,
            });
          };

        const before: FunctionFocusResult = await readBefore(
          [
            stackQueryBefore(
              request,
              functionFilterBefore(focus.functionName, focus.fileName),
            ),
          ],
          read,
        );
        const now: Both<FunctionFocusResult> = await readBoth(read);

        if (focus.functionName !== "nowhere") {
          expect(before.totalValue).toBeGreaterThan(0);
        }

        expect(now.before).toEqual(before);
        expect(now.after).toEqual(before);
      },
    );

    test("a diff of two hours is the one read before #12234", async () => {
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

      const before: DiffFlamegraphResult = await readBefore(
        [
          stackQueryBefore(
            { projectId, startTime: baselineStart, endTime: windowStart },
            null,
          ),
          stackQueryBefore({ projectId, ...window }, null),
        ],
        read,
      );
      const now: Both<DiffFlamegraphResult> = await readBoth(read);

      expect(now.before).toEqual(before);
      expect(now.after).toEqual(before);
    });

    test("the function comparison of two hours is the one over the old rows", async () => {
      const both: Both<FunctionComparisonResult> = await readBoth(
        (): Promise<FunctionComparisonResult> => {
          return ProfileAggregationService.getFunctionComparison({
            projectId,
            beforeStartTime: baselineStart,
            beforeEndTime: windowStart,
            afterStartTime: windowStart,
            afterEndTime: windowEnd,
            limit: 50,
          });
        },
      );
      const before: FunctionComparisonResult = both.before;
      const after: FunctionComparisonResult = both.after;

      expect(after).toEqual(before);
    });

    test("each service's hot spots are the ones over the old rows", async () => {
      const both: Both<Array<ServiceHotSpotsItem>> = await readBoth(
        (): Promise<Array<ServiceHotSpotsItem>> => {
          return ProfileAggregationService.getServiceHotSpots({
            projectId,
            ...window,
            serviceIds: [checkoutService, searchService],
          });
        },
      );
      const before: Array<ServiceHotSpotsItem> = both.before;
      const after: Array<ServiceHotSpotsItem> = both.after;

      expect(before).toHaveLength(2);
      expect(after).toEqual(before);
    });

    test.each([
      { frameText: "handleOrder", profileQuery: {} },
      // Any case.
      { frameText: "JSON.MARSHAL", profileQuery: {} },
      // Only ever in frames the samples carry.
      { frameText: "operator|", profileQuery: {} },
      { frameText: "do_syscall", profileQuery: {} },
      // Only in the stored stacks, in the window.
      { frameText: "dispatch.go", profileQuery: {} },
      { frameText: "work12@", profileQuery: { profileType: "cpu" } },
      {
        frameText: "handleOrder",
        profileQuery: { primaryEntityId: searchService },
      },
      { frameText: "nowhere", profileQuery: {} },
    ])(
      "a Profiles monitor's stack share is the one over the old rows: $frameText",
      async (entry: { frameText: string; profileQuery: Query<Profile> }) => {
        const both: Both<StackShareResult> = await readBoth(
          (): Promise<StackShareResult> => {
            return ProfileAggregationService.getStackShare({
              projectId,
              frameText: entry.frameText,
              profileQuery: entry.profileQuery,
              ...window,
            });
          },
        );
        const before: StackShareResult = both.before;
        const after: StackShareResult = both.after;

        expect(before.windowTotal).toBeGreaterThan(0);

        if (entry.frameText !== "nowhere") {
          expect(before.matchedValue).toBeGreaterThan(0);
        }

        expect(after).toEqual(before);
      },
    );

    test("the profile list is the one over the old rows", async () => {
      const both: Both<Array<JSONObject>> = await readBoth(
        async (): Promise<Array<JSONObject>> => {
          const profiles: Array<Profile> = await ProfileService.findBy({
            query: {
              projectId,
              startTime: new InBetween<Date>(
                earlyStart,
                new Date(windowEnd.getTime() + HOUR),
              ),
            },
            select: {
              profileId: true,
              primaryEntityId: true,
              primaryEntityType: true,
              profileType: true,
              traceId: true,
              startTime: true,
              durationNano: true,
              unit: true,
              sampleCount: true,
              attributes: true,
            },
            sort: { startTime: SortOrder.Descending },
            limit: 100,
            skip: 0,
            props: { isRoot: true },
          });

          return profiles.map((profile: Profile): JSONObject => {
            return profile.toJSON();
          });
        },
      );
      const before: Array<JSONObject> = both.before;
      const after: Array<JSONObject> = both.after;

      expect(before.length).toBeGreaterThan(40);
      expect(after).toEqual(before);
    });

    test.each([
      "profile-named-1",
      "profile-gen-3",
      "profile-trace",
      "profile-search",
    ])(
      "a profile's samples as the pprof export reads them are the ones over the old rows: %s",
      async (profileId: string) => {
        const both: Both<Array<JSONObject>> = await readBoth(
          async (): Promise<Array<JSONObject>> => {
            const sampleTime: ProfileSampleTime | null =
              await ProfileAggregationService.getProfileSampleTime({
                projectId,
                profileId,
              });

            const samples: Array<ProfileSample> =
              await ProfileSampleService.findBy({
                query: {
                  projectId,
                  profileId,
                  ...(sampleTime && {
                    time: new InBetween<Date>(
                      sampleTime.startTime,
                      sampleTime.endTime,
                    ),
                  }),
                },
                select: { stacktrace: true, value: true, labels: true },
                limit: 50000,
                skip: 0,
                sort: { value: SortOrder.Descending },
                props: { isRoot: true },
              });

            return samples.map((sample: ProfileSample): JSONObject => {
              return sample.toJSON();
            });
          },
        );
        const before: Array<JSONObject> = both.before;
        const after: Array<JSONObject> = both.after;

        expect(before.length).toBeGreaterThan(0);
        expect(after).toEqual(before);
      },
    );

    test("a page of samples as the REST API lists them is the one over the old rows", async () => {
      const both: Both<Array<JSONObject>> = await readBoth(
        async (): Promise<Array<JSONObject>> => {
          const samples: Array<ProfileSample> =
            await ProfileSampleService.findBy({
              query: {
                projectId,
                time: new InBetween<Date>(windowStart, windowEnd),
              },
              select: {
                time: true,
                profileId: true,
                primaryEntityId: true,
                stacktrace: true,
                frameTypes: true,
                value: true,
                labels: true,
              },
              sort: { time: SortOrder.Descending },
              limit: 1000,
              skip: 0,
              props: { isRoot: true },
            });

          return samples.map((sample: ProfileSample): JSONObject => {
            return sample.toJSON();
          });
        },
      );
      const before: Array<JSONObject> = both.before;
      const after: Array<JSONObject> = both.after;

      expect(before).toHaveLength(1000);
      expect(after).toEqual(before);
    });

    test("samples read with their hash and project keep them, and one sample read alone gets its frames too", async () => {
      const both: Both<Array<JSONObject>> = await readBoth(
        async (): Promise<Array<JSONObject>> => {
          const samples: Array<ProfileSample> =
            await ProfileSampleService.findBy({
              query: { projectId, profileId: "profile-gen-3" },
              select: {
                stacktrace: true,
                stacktraceHash: true,
                projectId: true,
                value: true,
              },
              sort: { value: SortOrder.Descending },
              limit: 100,
              skip: 0,
              props: { isRoot: true },
            });
          const one: ProfileSample | null =
            await ProfileSampleService.findOneBy({
              query: { projectId, profileId: "profile-gen-7" },
              select: { stacktrace: true, value: true },
              sort: { value: SortOrder.Ascending },
              props: { isRoot: true },
            });

          return [
            ...samples.map((sample: ProfileSample): JSONObject => {
              return sample.toJSON();
            }),
            one ? one.toJSON() : {},
          ];
        },
      );
      const before: Array<JSONObject> = both.before;
      const after: Array<JSONObject> = both.after;

      expect(before.length).toBeGreaterThan(100);
      expect(after).toEqual(before);

      // Asked for, the hash and the project are not taken off.
      expect(after[0]!["stacktraceHash"]).toBeTruthy();
      expect(after[0]!["projectId"]).toBeTruthy();
      expect((after[0]!["stacktrace"] as Array<string>).length).toBeGreaterThan(
        0,
      );
    });

    test("usage billing measures each sample with its frames, as before", async () => {
      for (const project of [projectId, otherProjectId]) {
        const usage: {
          projectId: ObjectID;
          timestampColumnName: string;
          startDate: Date;
          endDate: Date;
        } = {
          projectId: project,
          timestampColumnName: "time",
          startDate: new Date(earlyStart.getTime() - HOUR),
          endDate: new Date(windowEnd.getTime() + HOUR),
        };

        const both: Both<Array<UsageRow>> = await readBoth(
          (): Promise<Array<UsageRow>> => {
            return ProfileSampleService.groupTelemetryUsageByService(usage);
          },
        );
        const before: Array<UsageRow> = both.before;
        const after: Array<UsageRow> = both.after;

        expect(before.length).toBeGreaterThan(0);
        expect(sortedUsage(after)).toEqual(sortedUsage(before));

        // Measured as they are, the new rows are smaller: the frames left out are what is added.
        wire(newRows!);

        const measured: Array<UsageRow> = await (
          AnalyticsDatabaseService.prototype as unknown as {
            groupTelemetryUsageByService: (
              data: typeof usage,
            ) => Promise<Array<UsageRow>>;
          }
        ).groupTelemetryUsageByService.call(ProfileSampleService, usage);

        expect(bytesOf(measured)).toBeLessThan(bytesOf(before));
      }
    });
  },
);

/*
 * ------------------------------------------------------------------
 * A service profiled continuously: every profile samples the same stacks
 * (PROFILE_STACK_STORE_STACKS of them, 1,000 by default, 40 frames each),
 * one profile every 30 seconds (PROFILE_STACK_STORE_PROFILES, 40 by
 * default), generated in the server and hashed as the ingest hashes them.
 * The old rows carry their frames; the new ones carry none, as every
 * sample written once its stack has settled, and each stack is stored
 * once.
 * ------------------------------------------------------------------
 */

const SCALE_STACKS: number =
  Number(process.env["PROFILE_STACK_STORE_STACKS"]) || 1000;
const SCALE_PROFILES: number =
  Number(process.env["PROFILE_STACK_STORE_PROFILES"]) || 40;
const SCALE_FRAMES: number = 40;

// A Go service's frames: a module, a handler and a line, a stack's frames sharing most of their text.
const SCALE_FRAMES_EXPRESSION: string = `arrayMap(i -> concat('github.com/acme/shop/internal/module', toString(i % 23), '.(*Handler', toString((stackIndex + i) % 211), ').Serve', toString(i % 7), '@/src/internal/module', toString(i % 23), '/handler', toString((stackIndex + 3 * i) % 97), '.go:', toString(10 + (stackIndex * 31 + i * 17) % 900)), range({frames:UInt32}))`;

interface StoredBytes {
  rows: number;
  compressed: number;
  uncompressed: number;
  stacktraceCompressed: number;
}

interface QueryLogEntry {
  readRows: number;
  readBytes: number;
  memoryUsage: number;
  cpuMicroseconds: number;
  durationMs: number;
}

integration(
  "Each profile stack stored once: a service profiled continuously",
  () => {
    const scaleProject: ObjectID = new ObjectID(
      "6a1d2c3b-0000-4000-8000-000000032234",
    );
    const scaleEnd: Date = new Date(
      windowStart.getTime() + SCALE_PROFILES * 30 * 1000,
    );
    let oldRows: TestDatabase | undefined;
    let newRows: TestDatabase | undefined;
    const clusterInEnvironment: string | undefined =
      process.env["CLICKHOUSE_CLUSTER_NAME"];

    beforeAll(async (): Promise<void> => {
      if (clusterName) {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = clusterName;
      }

      oldRows = await connect(`profile_stack_store_scale_old_${run}`);
      newRows = await connect(`profile_stack_store_scale_new_${run}`);

      const keptUntil: Date = OneUptimeDate.addRemoveDays(
        new Date(),
        RETENTION_IN_DAYS,
      );

      for (const target of [oldRows, newRows]) {
        await createTables(target, [ProfileSample, ProfileStack]);

        await target.client.command({
          query: `INSERT INTO ${target.name}.${AnalyticsTableName.ProfileSample} (projectId, primaryEntityId, primaryEntityType, profileId, traceId, spanId, time, timeUnixNano, stacktrace, stacktraceHash, frameTypes, value, profileType, retentionDate)
          SELECT
            {project:String},
            {service:String},
            'Service',
            concat('profile-', toString(profileIndex)),
            '',
            '',
            toDateTime64({start:DateTime64(9)}, 9) + toIntervalSecond(30 * profileIndex),
            0,
            if({carriesFrames:UInt8} = 1, frames, CAST([] AS Array(String))),
            lower(hex(SHA256(arrayStringConcat(frames, '|')))),
            arrayMap(frame -> 'go', frames),
            toInt128(1000 + (stackIndex * 7919 + profileIndex * 31) % 100000),
            'cpu',
            {kept:Date}
          FROM (
            SELECT
              number % {stacks:UInt64} AS stackIndex,
              intDiv(number, {stacks:UInt64}) AS profileIndex,
              ${SCALE_FRAMES_EXPRESSION} AS frames
            FROM numbers({rows:UInt64})
          )`,
          query_params: {
            project: scaleProject.toString(),
            service: checkoutService.toString(),
            start: OneUptimeDate.toClickhouseDateTime64(windowStart),
            carriesFrames: target === oldRows ? 1 : 0,
            kept: dateOnly(keptUntil),
            stacks: SCALE_STACKS,
            frames: SCALE_FRAMES,
            rows: SCALE_STACKS * SCALE_PROFILES,
          },
          clickhouse_settings: INSERT_SETTINGS,
        });
      }

      // Each stack once, as ingest stores it.
      await newRows.client.command({
        query: `INSERT INTO ${newRows.name}.${AnalyticsTableName.ProfileStack} (projectId, stacktraceHash, stacktrace, retentionDate)
        SELECT
          {project:String},
          lower(hex(SHA256(arrayStringConcat(frames, '|')))),
          frames,
          {storedUntil:Date}
        FROM (
          SELECT number AS stackIndex, ${SCALE_FRAMES_EXPRESSION} AS frames
          FROM numbers({stacks:UInt64})
        )`,
        query_params: {
          project: scaleProject.toString(),
          storedUntil: dateOnly(
            ProfileStackServiceClass.getStoredUntil(keptUntil),
          ),
          stacks: SCALE_STACKS,
          frames: SCALE_FRAMES,
        },
        clickhouse_settings: INSERT_SETTINGS,
      });

      // As the tables settle: merged, each partition one part.
      for (const [target, tableName] of [
        [oldRows, AnalyticsTableName.ProfileSample],
        [newRows, AnalyticsTableName.ProfileSample],
        [newRows, AnalyticsTableName.ProfileStack],
      ] as Array<[TestDatabase, string]>) {
        await target.client.command({
          query: `OPTIMIZE TABLE ${target.name}.${storageTableOf(tableName)}${
            clusterName ? ` ON CLUSTER '${clusterName}'` : ""
          } FINAL`,
        });
      }
    });

    afterAll(async (): Promise<void> => {
      unwire();

      await drop(oldRows);
      await drop(newRows);

      if (clusterInEnvironment === undefined) {
        delete process.env["CLICKHOUSE_CLUSTER_NAME"];
      } else {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = clusterInEnvironment;
      }
    });

    async function storedBytes(
      target: TestDatabase,
      tableName: string,
    ): Promise<StoredBytes> {
      const from: (systemTable: string) => string = (
        systemTable: string,
      ): string => {
        // On a cluster, one replica of each shard.
        return `${
          clusterName
            ? `cluster('${clusterName}', system.${systemTable})`
            : `system.${systemTable}`
        } WHERE database = '${target.name}' AND table = '${storageTableOf(tableName)}' AND active`;
      };

      /*
       * A part's own sizes: a small part is compact, its columns in one file,
       * and system.parts_columns sizes no column of it.
       */
      const parts: Array<JSONObject> = await rowsIn(
        target,
        `SELECT sum(rows) AS rows, sum(data_compressed_bytes) AS compressed, sum(data_uncompressed_bytes) AS uncompressed FROM ${from("parts")}`,
      );
      const frames: Array<JSONObject> = await rowsIn(
        target,
        `SELECT sum(column_data_compressed_bytes) AS stacktraceCompressed FROM ${from("parts_columns")} AND column = 'stacktrace'`,
      );

      return {
        rows: Number(parts[0]!["rows"]),
        compressed: Number(parts[0]!["compressed"]),
        uncompressed: Number(parts[0]!["uncompressed"]),
        stacktraceCompressed: Number(frames[0]!["stacktraceCompressed"]),
      };
    }

    async function logOf(
      target: TestDatabase,
      queryId: string,
    ): Promise<QueryLogEntry> {
      await target.client.command({ query: "SYSTEM FLUSH LOGS" });

      const rows: Array<JSONObject> = await rowsIn(
        target,
        `SELECT read_rows AS readRows, read_bytes AS readBytes, memory_usage AS memoryUsage, ProfileEvents['OSCPUVirtualTimeMicroseconds'] AS cpuMicroseconds, query_duration_ms AS durationMs FROM system.query_log WHERE query_id = '${queryId}' AND type = 'QueryFinish' AND is_initial_query = 1 ORDER BY event_time_microseconds DESC LIMIT 1`,
      );
      const row: JSONObject = rows[0] || {};

      return {
        readRows: Number(row["readRows"]),
        readBytes: Number(row["readBytes"]),
        memoryUsage: Number(row["memoryUsage"]),
        cpuMicroseconds: Number(row["cpuMicroseconds"]),
        durationMs: Number(row["durationMs"]),
      };
    }

    test("a sample row takes a fraction of its bytes on disk, each stack stored once", async () => {
      const before: StoredBytes = await storedBytes(
        oldRows!,
        AnalyticsTableName.ProfileSample,
      );
      const after: StoredBytes = await storedBytes(
        newRows!,
        AnalyticsTableName.ProfileSample,
      );
      const stacks: StoredBytes = await storedBytes(
        newRows!,
        AnalyticsTableName.ProfileStack,
      );

      // eslint-disable-next-line no-console
      console.info(
        `${SCALE_STACKS} stacks of ${SCALE_FRAMES} frames in each of ${SCALE_PROFILES} profiles: with frames ${JSON.stringify(before)}, without ${JSON.stringify(after)}, the stacks stored once ${JSON.stringify(stacks)}; bytes a sample row ${(before.compressed / before.rows).toFixed(1)} against ${(after.compressed / after.rows).toFixed(1)}, ${((after.compressed + stacks.compressed) / after.rows).toFixed(1)} with the stacks`,
      );

      expect(after.rows).toBe(SCALE_STACKS * SCALE_PROFILES);
      expect(before.rows).toBe(after.rows);
      expect(stacks.rows).toBe(SCALE_STACKS);

      // The issue's bar: five times fewer bytes a sample row.
      expect(after.compressed * 5).toBeLessThan(before.compressed);
      // Still, with every stack's frames stored once on top of them.
      expect((after.compressed + stacks.compressed) * 3).toBeLessThan(
        before.compressed,
      );
    });

    test("the same flame graph, read with a fraction of the bytes", async () => {
      const request: FlamegraphRequest = {
        projectId: scaleProject,
        startTime: windowStart,
        endTime: scaleEnd,
      };
      const queryRun: string = `${process.pid}_${Date.now()}`;

      // Before #12234: the read as it was, over rows that carry their frames.
      wire(oldRows!);
      const beforeResult: Results = await ProfileSampleService.executeQuery(
        stackQueryBefore(request, null),
        { queryId: `profile_stack_store_before_${queryRun}` },
      );
      const before: Array<JSONObject> =
        ((await beforeResult.json()) as { data?: Array<JSONObject> }).data ||
        [];

      wire(newRows!);
      const afterResult: Results = await ProfileSampleService.executeQuery(
        groupedStackQuery(request),
        { queryId: `profile_stack_store_after_${queryRun}` },
      );
      const after: Array<JSONObject> =
        ((await afterResult.json()) as { data?: Array<JSONObject> }).data || [];

      expect(before).toHaveLength(SCALE_STACKS);
      expect(after).toEqual(before);

      const beforeLog: QueryLogEntry = await logOf(
        oldRows!,
        `profile_stack_store_before_${queryRun}`,
      );
      const afterLog: QueryLogEntry = await logOf(
        newRows!,
        `profile_stack_store_after_${queryRun}`,
      );

      // eslint-disable-next-line no-console
      console.info(
        `The flame graph's stack read: with frames on every row ${JSON.stringify(beforeLog)}, each stack stored once ${JSON.stringify(afterLog)}`,
      );

      expect(beforeLog.readBytes).toBeGreaterThan(0);
      expect(afterLog.readBytes * 3).toBeLessThan(beforeLog.readBytes);

      // And the flame graph built from them.
      wire(oldRows!);
      const oldGraph: FlamegraphResult =
        await ProfileAggregationService.getFlamegraph(request);
      wire(newRows!);
      const newGraph: FlamegraphResult =
        await ProfileAggregationService.getFlamegraph(request);

      expect(newGraph).toEqual(oldGraph);
    });
  },
);

describe("Profile stack store ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
