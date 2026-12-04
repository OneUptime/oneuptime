import "../TestingUtils/Init";
import ProfileSample from "../../../Models/AnalyticsModels/ProfileSample";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import ProfileSampleService from "../../../Server/Services/ProfileSampleService";
import ProfileStackService, {
  MAX_STACKS_PER_LOOKUP,
} from "../../../Server/Services/ProfileStackService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  echoStatement,
  readStatementValues,
} from "../../Helpers/StatementEcho";

/*
 * A SAMPLE'S FRAMES, WHEREVER THEY ARE KEPT (#12234).
 *
 * Ingest writes a sample without its frames once its stack is stored in
 * ProfileStackV1. The profile reads join the stored stacks into their own
 * statements (ProfileHeaviestStacksStatement.test.ts); these tests pin the
 * rest:
 *
 *   - a generic read of samples that selects their frames - the REST API's
 *     list and item, the pprof export - gives each sample read without
 *     frames its stack's, looked up once a stack, and answers with the
 *     columns it was asked for, no more;
 *   - the lookup: a project's stacks by hash, 1,000 a query;
 *   - usage billing counts the frames a sample was written without as
 *     bytes of the sample, as when it carried them.
 *
 * ClickHouse is replaced here; App's ProfileStackStoreClickhouse suite runs
 * the same reads against a real server, over samples written either way.
 */

const PROJECT: ObjectID = new ObjectID("12234000-0000-4000-8000-0000000000b1");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "12234000-0000-4000-8000-0000000000b2",
);
const CHECKOUT: string = "12234000-0000-4000-8000-0000000000c1";
const SEARCH: string = "12234000-0000-4000-8000-0000000000c2";

const HANDLE_ORDER: Array<string> = [
  "handleOrder@/app/src/orders.go:42",
  "main@/app/src/main.go:10",
];
const MARSHAL: Array<string> = [
  "json.Marshal@/usr/local/go/src/encoding/json/encode.go:160",
  "main@/app/src/main.go:10",
];

function echoed(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

function resultOf(rows: Array<JSONObject>): Results {
  return {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;
}

// The project's stored stacks, as the lookups find them.
const STORED: Record<string, Record<string, Array<string>>> = {
  [PROJECT.toString()]: {
    "hash-handle-order": HANDLE_ORDER,
    "hash-marshal": MARSHAL,
  },
  [OTHER_PROJECT.toString()]: {
    "hash-handle-order": ["other@/other.go:1"],
  },
};

interface Lookup {
  projectId: string;
  hashes: Array<string>;
}

// Answers each lookup from STORED, and keeps what each asked.
function stubStoredStacks(): Array<Lookup> {
  const lookups: Array<Lookup> = [];

  jest.spyOn(ProfileStackService, "executeQuery").mockImplementation((async (
    statement: Statement,
  ): Promise<Results> => {
    const values: Array<unknown> = readStatementValues(statement);
    const projectId: string = values.find((value: unknown): boolean => {
      return typeof value === "string" && Boolean(STORED[value]);
    }) as string;
    const hashes: Array<string> = values.find(Array.isArray) as Array<string>;

    lookups.push({ projectId, hashes });

    return resultOf(
      hashes
        .filter((hash: string): boolean => {
          return Boolean(STORED[projectId]?.[hash]);
        })
        .map((hash: string): JSONObject => {
          return {
            stacktraceHash: hash,
            storedFrames: STORED[projectId]![hash]!,
          };
        }),
    );
  }) as never);

  return lookups;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("The lookup of a project's stored stacks", () => {
  test("reads the project's rows of the hashes named, any one of a hash's rows", () => {
    expect(
      echoed(
        ProfileStackService.toFindFramesStatement({
          projectId: PROJECT.toString(),
          stacktraceHashes: ["hash-handle-order", "hash-marshal"],
        }),
      ),
    ).toBe(
      `SELECT stacktraceHash, any(stacktrace) AS storedFrames FROM oneuptime.ProfileStackV1 WHERE projectId = '${PROJECT.toString()}' AND stacktraceHash IN (_CAST(['hash-handle-order', 'hash-marshal'], 'Array(String)')) GROUP BY stacktraceHash SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw', max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736`,
    );
  });

  test(`names each stack once, ${MAX_STACKS_PER_LOOKUP} a query, and leaves out a stack not stored`, async () => {
    const lookups: Array<Lookup> = stubStoredStacks();
    const hashes: Array<string> = [];

    for (let index: number = 0; index < 2500; index++) {
      hashes.push(`hash-${index}`);
    }

    const frames: Map<
      string,
      Array<string>
    > = await ProfileStackService.findFramesOfStacks({
      projectId: PROJECT.toString(),
      stacktraceHashes: [
        "hash-handle-order",
        ...hashes,
        "hash-handle-order",
        "",
        "hash-marshal",
      ],
    });

    expect(
      lookups.map((lookup: Lookup): number => {
        return lookup.hashes.length;
      }),
    ).toEqual([1000, 1000, 502]);
    expect(
      new Set(
        lookups.flatMap((lookup: Lookup): Array<string> => {
          return lookup.hashes;
        }),
      ).size,
    ).toBe(2502);
    expect(Array.from(frames.entries())).toEqual([
      ["hash-handle-order", HANDLE_ORDER],
      ["hash-marshal", MARSHAL],
    ]);
  });

  test("of no stack asks nothing", async () => {
    const lookups: Array<Lookup> = stubStoredStacks();

    expect(
      (
        await ProfileStackService.findFramesOfStacks({
          projectId: PROJECT.toString(),
          stacktraceHashes: [],
        })
      ).size,
    ).toBe(0);
    expect(lookups).toHaveLength(0);
  });
});

describe("A generic read of samples that selects their frames", () => {
  // The samples table's answer: two samples of one stack without frames, one with its own, one of a stack not stored.
  function stubSamples(rows: Array<JSONObject>): Array<Statement> {
    const sent: Array<Statement> = [];

    jest.spyOn(ProfileSampleService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ): Promise<Results> => {
      sent.push(statement);
      return resultOf(rows);
    }) as never);

    return sent;
  }

  function sampleRow(data: {
    frames: Array<string>;
    hash: string;
    value: number;
    projectId?: ObjectID | undefined;
  }): JSONObject {
    return {
      projectId: (data.projectId || PROJECT).toString(),
      stacktraceHash: data.hash,
      stacktrace: data.frames,
      value: data.value,
    };
  }

  test("gives each sample read without frames its stack's, looked up once a stack, and answers with the columns asked for", async () => {
    const sent: Array<Statement> = stubSamples([
      sampleRow({ frames: [], hash: "hash-handle-order", value: 5 }),
      sampleRow({ frames: [], hash: "hash-handle-order", value: 4 }),
      sampleRow({ frames: MARSHAL, hash: "hash-marshal", value: 3 }),
      sampleRow({ frames: [], hash: "hash-gone", value: 2 }),
      sampleRow({
        frames: [],
        hash: "hash-handle-order",
        value: 1,
        projectId: OTHER_PROJECT,
      }),
    ]);
    const lookups: Array<Lookup> = stubStoredStacks();

    const samples: Array<ProfileSample> = await ProfileSampleService.findBy({
      query: { projectId: PROJECT },
      select: { stacktrace: true, value: true },
      sort: { value: SortOrder.Descending },
      limit: 50,
      skip: 0,
      props: { isRoot: true },
    });

    // The statement selects what the frames are looked up by.
    expect(echoed(sent[0]!)).toMatch(/^SELECT .*\bstacktraceHash\b.* FROM /);
    expect(echoed(sent[0]!)).toMatch(/^SELECT .*\bprojectId\b.* FROM /);

    expect(
      samples.map((sample: ProfileSample): unknown => {
        return [sample.stacktrace, Number(sample.value)];
      }),
    ).toEqual([
      [HANDLE_ORDER, 5],
      [HANDLE_ORDER, 4],
      [MARSHAL, 3],
      // A stack not stored: no frames, as a sample written with none.
      [[], 2],
      // Each project's own stacks.
      [["other@/other.go:1"], 1],
    ]);

    // One lookup a project, each of its frameless stacks named once.
    expect(lookups).toEqual([
      {
        projectId: PROJECT.toString(),
        hashes: ["hash-handle-order", "hash-gone"],
      },
      {
        projectId: OTHER_PROJECT.toString(),
        hashes: ["hash-handle-order"],
      },
    ]);

    // The columns it added are not in the answer.
    for (const sample of samples) {
      expect(sample.stacktraceHash).toBeUndefined();
      expect(sample.projectId).toBeUndefined();
      expect(Object.keys(sample.toJSON()).sort()).toEqual([
        "stacktrace",
        "value",
      ]);
    }
  });

  test("keeps the hash and project when the read asked for them", async () => {
    stubSamples([sampleRow({ frames: [], hash: "hash-marshal", value: 1 })]);
    stubStoredStacks();

    const samples: Array<ProfileSample> = await ProfileSampleService.findBy({
      query: { projectId: PROJECT },
      select: { stacktrace: true, stacktraceHash: true, projectId: true },
      limit: 50,
      skip: 0,
      props: { isRoot: true },
    });

    expect(samples[0]!.stacktrace).toEqual(MARSHAL);
    expect(samples[0]!.stacktraceHash).toBe("hash-marshal");
    expect(samples[0]!.projectId?.toString()).toBe(PROJECT.toString());
  });

  test("looks nothing up when every sample carries its frames, or the read selects none", async () => {
    stubSamples([
      sampleRow({ frames: HANDLE_ORDER, hash: "hash-handle-order", value: 1 }),
    ]);
    const lookups: Array<Lookup> = stubStoredStacks();

    const withFrames: Array<ProfileSample> = await ProfileSampleService.findBy({
      query: { projectId: PROJECT },
      select: { stacktrace: true },
      limit: 50,
      skip: 0,
      props: { isRoot: true },
    });

    expect(withFrames[0]!.stacktrace).toEqual(HANDLE_ORDER);

    const sent: Array<Statement> = stubSamples([{ value: 1 }]);

    await ProfileSampleService.findBy({
      query: { projectId: PROJECT },
      select: { value: true },
      limit: 50,
      skip: 0,
      props: { isRoot: true },
    });

    expect(lookups).toHaveLength(0);
    // A read that selects no frames is sent as it always was.
    expect(echoed(sent[0]!)).not.toContain("stacktraceHash");
  });
});

describe("Usage billing counts the frames a sample was written without", () => {
  interface UsageStub {
    sent: Array<Statement>;
  }

  function stubUsage(
    usageRows: Array<JSONObject>,
    leftOutRows: Array<JSONObject>,
  ): UsageStub {
    const stub: UsageStub = { sent: [] };

    jest.spyOn(ProfileSampleService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ): Promise<Results> => {
      stub.sent.push(statement);

      return resultOf(
        statement.query.includes("leftOutBytes") ? leftOutRows : usageRows,
      );
    }) as never);

    return stub;
  }

  const window: {
    projectId: ObjectID;
    timestampColumnName: string;
    startDate: Date;
    endDate: Date;
  } = {
    projectId: PROJECT,
    timestampColumnName: "time",
    startDate: new Date("2026-12-03T00:00:00.000Z"),
    endDate: new Date("2026-12-03T23:59:59.999Z"),
  };

  test("adds each service's left-out frames to its measured bytes", async () => {
    const stub: UsageStub = stubUsage(
      [
        {
          primaryEntityId: CHECKOUT,
          primaryEntityType: "Service",
          rowCount: "10",
          estimatedBytes: "1000",
        },
        {
          primaryEntityId: SEARCH,
          primaryEntityType: "",
          rowCount: "4",
          estimatedBytes: "400",
        },
      ],
      [
        {
          primaryEntityId: CHECKOUT,
          primaryEntityType: "Service",
          leftOutBytes: "2420",
        },
        // The same service under no type: its own row.
        { primaryEntityId: SEARCH, primaryEntityType: "", leftOutBytes: "88" },
        // A service the day has no row of: nothing to add it to.
        {
          primaryEntityId: "12234000-0000-4000-8000-0000000000c9",
          primaryEntityType: "Service",
          leftOutBytes: "999",
        },
      ],
    );

    expect(
      await ProfileSampleService.groupTelemetryUsageByService(window),
    ).toEqual([
      {
        primaryEntityId: CHECKOUT,
        primaryEntityType: "Service",
        rowCount: 10,
        estimatedBytes: 3420,
      },
      {
        primaryEntityId: SEARCH,
        primaryEntityType: null,
        rowCount: 4,
        estimatedBytes: 488,
      },
    ]);

    expect(stub.sent).toHaveLength(2);
    expect(echoed(stub.sent[1]!)).toBe(
      `SELECT primaryEntityId AS primaryEntityId, primaryEntityType AS primaryEntityType, sum(framelessSamples.framelessCount * storedStacks.framesBytes) AS leftOutBytes FROM (SELECT primaryEntityId, primaryEntityType, stacktraceHash, count() AS framelessCount FROM oneuptime.ProfileSampleItemV3 WHERE projectId = '${PROJECT.toString()}' AND time >= _CAST('2026-12-03 00:00:00.000000000', 'DateTime64(9)') AND time <= _CAST('2026-12-03 23:59:59.999000000', 'DateTime64(9)') AND empty(stacktrace) AND stacktraceHash != '' GROUP BY primaryEntityId, primaryEntityType, stacktraceHash) AS framelessSamples INNER JOIN (SELECT stacktraceHash, byteSize(any(stacktrace)) - byteSize(CAST([] AS Array(String))) AS framesBytes FROM oneuptime.ProfileStackV1 WHERE projectId = '${PROJECT.toString()}' AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM oneuptime.ProfileSampleItemV3 WHERE projectId = '${PROJECT.toString()}' AND time >= _CAST('2026-12-03 00:00:00.000000000', 'DateTime64(9)') AND time <= _CAST('2026-12-03 23:59:59.999000000', 'DateTime64(9)') AND empty(stacktrace) AND stacktraceHash != '' GROUP BY stacktraceHash) GROUP BY stacktraceHash) AS storedStacks USING (stacktraceHash) GROUP BY primaryEntityId, primaryEntityType SETTINGS max_execution_time = 120, max_memory_usage = 3221225472, max_bytes_before_external_group_by = 1610612736, max_bytes_before_external_sort = 1610612736`,
    );
    // The day's samples as the usage scan reads them, no break on overflow.
    expect(echoed(stub.sent[1]!)).not.toContain("timeout_overflow_mode");
  });

  test("leaves estimated usage alone: rows not measured are billed at an average row's size", async () => {
    const stub: UsageStub = stubUsage(
      [
        {
          primaryEntityId: CHECKOUT,
          primaryEntityType: "Service",
          rowCount: "10",
          estimatedBytes: "0",
        },
      ],
      [
        {
          primaryEntityId: CHECKOUT,
          primaryEntityType: "Service",
          leftOutBytes: "2420",
        },
      ],
    );

    expect(
      await ProfileSampleService.groupTelemetryUsageByService(window),
    ).toEqual([
      {
        primaryEntityId: CHECKOUT,
        primaryEntityType: "Service",
        rowCount: 10,
        estimatedBytes: 0,
      },
    ]);
    expect(stub.sent).toHaveLength(1);
  });

  test("a failed read of the left-out frames fails the usage read, for the day to be staged again", async () => {
    jest.spyOn(ProfileSampleService, "executeQuery").mockImplementation((async (
      statement: Statement,
    ): Promise<Results> => {
      if (statement.query.includes("leftOutBytes")) {
        throw new Error("Code: 159. TIMEOUT_EXCEEDED");
      }

      return resultOf([
        {
          primaryEntityId: CHECKOUT,
          primaryEntityType: "Service",
          rowCount: "1",
          estimatedBytes: "100",
        },
      ]);
    }) as never);

    await expect(
      ProfileSampleService.groupTelemetryUsageByService(window),
    ).rejects.toThrow("TIMEOUT_EXCEEDED");
  });
});
