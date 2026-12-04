import ProfileAggregationService, {
  FlamegraphRequest,
} from "../../../Server/Services/ProfileAggregationService";
import ProfileSampleDatabaseService from "../../../Server/Services/ProfileSampleService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { decodedQueryParams, echoStatement } from "../../Helpers/StatementEcho";
import {
  isProfileFunctionsStatement,
  profileFunctionRows,
} from "../../Helpers/ProfileFunctionRows";

/*
 * The heaviest stacks of a window are ranked by their hash before any
 * stack's frames are grouped (#12258), and a stack's frames are read from
 * its samples or, for samples written without them, from the stacks stored
 * once a project (#12234).
 *
 * Every flame graph, function list, function focus and comparison reads the
 * window's samples grouped by stack, keeping the heaviest 10,000 stacks.
 * They were grouped by the frames themselves, (stacktrace, frameTypes), so
 * ClickHouse hashed two string arrays for every sample and held every unique
 * stack's frames until the cut. Now a first pass ranks the stacks by
 * stacktraceHash and keeps the heaviest 10,000 hashes, as one array. A
 * second pass groups only those stacks' samples, taking each stack's frames
 * from any one sample that carries them, or else from ProfileStackV1, read
 * for the same array's hashes.
 *
 * These tests pin that statement: the two passes, the same samples in both,
 * a function's filter in the first, the stored stacks read for the kept
 * hashes, the one sort and cut, and the settings. The App suites
 * ProfileHeaviestStacksClickhouse and ProfileStackStoreClickhouse run it
 * against a real ClickHouse beside the statement as it was, and show the
 * rows are the same, whether the samples carry their frames or not.
 */

type BuildStackQuery = (request: FlamegraphRequest) => Statement;
type BuildFunctionStackQuery = (
  request: FlamegraphRequest,
  functionName: string,
  fileName: string,
) => Statement;

const buildGroupedStackQuery: BuildStackQuery = (
  ProfileAggregationService as unknown as {
    buildGroupedStackQuery: BuildStackQuery;
  }
).buildGroupedStackQuery.bind(ProfileAggregationService);

const buildFunctionStackQuery: BuildFunctionStackQuery = (
  ProfileAggregationService as unknown as {
    buildFunctionStackQuery: BuildFunctionStackQuery;
  }
).buildFunctionStackQuery.bind(ProfileAggregationService);

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012258",
);
const window: { startTime: Date; endTime: Date } = {
  startTime: new Date("2026-12-03T10:00:00.000Z"),
  endTime: new Date("2026-12-03T11:00:00.000Z"),
};

// The statement with its parameters written in, on one line.
function echoed(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

interface Passes {
  // The first pass's WHERE, before its GROUP BY: the samples it ranks.
  firstWhere: string;
  // The first pass's ranking and cut, and the array's name.
  ranking: string;
  // The SELECT around the second pass: the frames and the counts.
  outer: string;
  // The second pass's WHERE, before the kept hashes.
  secondWhere: string;
  // The read of the stored stacks.
  stored: string;
  // What follows the stored stacks: the one sort and cut, and the settings.
  tail: string;
}

const SHAPE: RegExp =
  /^WITH \( SELECT groupArray\(stacktraceHash\) FROM \( SELECT stacktraceHash FROM ProfileSampleItemV3 WHERE (.+?) (GROUP BY stacktraceHash ORDER BY toFloat64\(sum\(value\)\) DESC, stacktraceHash ASC LIMIT _CAST\(10000, 'Int32'\) \) \) AS heaviestStackHashes) (SELECT .+?) FROM \( SELECT stacktraceHash, anyIf\(stacktrace, notEmpty\(stacktrace\)\) AS stackFrames, frameTypes, toFloat64\(sum\(value\)\) AS totalValue, count\(\) AS sampleCount FROM ProfileSampleItemV3 WHERE (.+) AND stacktraceHash GLOBAL IN \(SELECT arrayJoin\(heaviestStackHashes\)\) GROUP BY stacktraceHash, frameTypes \) AS sampleStacks LEFT JOIN \((SELECT stacktraceHash, any\(stacktrace\) AS storedFrames FROM ProfileStackV1 WHERE .+? GROUP BY stacktraceHash)\) AS storedStacks USING \(stacktraceHash\) (ORDER BY .*)$/;

/*
 * The statement in its parts. The pattern pins the text around each part,
 * so a change in the shape fails here.
 */
function passesOf(statement: Statement): Passes {
  const shape: RegExpMatchArray | null = echoed(statement).match(SHAPE);

  expect(shape).not.toBeNull();

  return {
    firstWhere: shape![1]!,
    ranking: shape![2]!,
    outer: shape![3]!,
    secondWhere: shape![4]!,
    stored: shape![5]!,
    tail: shape![6]!,
  };
}

// The outer SELECT: a stack's frames are its samples', or else its stored ones.
const OUTER: string =
  "SELECT if(empty(sampleStacks.stackFrames), storedStacks.storedFrames, sampleStacks.stackFrames) AS stacktrace, frameTypes, totalValue, sampleCount";

const settings: string = getQuerySettings({
  ...INTERACTIVE_READ_TIME_LIMIT,
  tier: "interactive",
  boundScanMemory: true,
  additionalSettings: { output_format_parallel_formatting: 0 },
})
  .replace(/\s+/g, " ")
  .trim();

const requests: Array<{ name: string; request: FlamegraphRequest }> = [
  { name: "a project, all time", request: { projectId } },
  { name: "a window", request: { projectId, ...window } },
  {
    name: "a window of two services",
    request: {
      projectId,
      ...window,
      serviceIds: [
        new ObjectID("6a1d2c3b-0000-4000-8000-0000000000c1"),
        new ObjectID("6a1d2c3b-0000-4000-8000-0000000000c2"),
      ],
    },
  },
  {
    name: "every service but one",
    request: {
      projectId,
      ...window,
      excludedServiceIds: [
        new ObjectID("6a1d2c3b-0000-4000-8000-0000000000c2"),
      ],
    },
  },
  {
    name: "one profile type",
    request: { projectId, ...window, profileType: "cpu" },
  },
  {
    name: "a category's profile types",
    request: { projectId, ...window, profileTypes: ["cpu", "samples"] },
  },
  {
    name: "one profile",
    request: { projectId, profileId: "profile-abc-123" },
  },
  {
    name: "a trace's stored spans",
    request: { projectId, traceId: "0af7651916cd43dd8448eb211c80319c" },
  },
  {
    name: "a trace's spans, named",
    request: {
      projectId,
      traceId: "0af7651916cd43dd8448eb211c80319c",
      spanIds: ["b7ad6b7169203331", "53995c3f42cd8ad8"],
    },
  },
];

describe("The heaviest stacks are ranked by their hash first", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the first pass ranks the stacks by hash and keeps the heaviest 10,000 hashes, once, as an array", () => {
    const statement: Statement = buildGroupedStackQuery({
      projectId,
      ...window,
    });
    const passes: Passes = passesOf(statement);

    expect(passes.ranking).toBe(
      "GROUP BY stacktraceHash ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC LIMIT _CAST(10000, 'Int32') ) ) AS heaviestStackHashes",
    );
    // Ranked once: the second pass and the stored stacks read the same array.
    expect(echoed(statement).match(/ AS heaviestStackHashes\b/g)).toHaveLength(
      1,
    );
    expect(
      echoed(statement).match(
        /GLOBAL IN \(SELECT arrayJoin\(heaviestStackHashes\)\)/g,
      ),
    ).toHaveLength(2);
    expect(passes.tail).toBe(
      `ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC LIMIT _CAST(10000, 'Int32') ${settings}`,
    );
  });

  /*
   * A busy service's stacks share a few values, so many tie at the cut. The
   * stacks kept, and the order the function list meets them in, must not
   * change from one read to the next: the function list counted in
   * ClickHouse meets them in this order too (#12518).
   */
  test("stacks of the same value are kept, and met, by their hash, then their frame types", () => {
    const passes: Passes = passesOf(
      buildGroupedStackQuery({ projectId, ...window }),
    );

    expect(passes.ranking).toContain(
      "ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC LIMIT",
    );
    expect(passes.tail).toContain(
      "ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC LIMIT",
    );
    // The flame graph and a function's focus read no hash: only the frames.
    expect(passes.outer).toBe(OUTER);
  });

  test("a stack's frames are any of its samples' that carry them, else the frames stored for it (#12234)", () => {
    const passes: Passes = passesOf(
      buildGroupedStackQuery({ projectId, ...window }),
    );

    expect(passes.outer).toBe(OUTER);
    // Only the project's stored stacks, and only the stacks the read keeps.
    expect(passes.stored).toBe(
      `SELECT stacktraceHash, any(stacktrace) AS storedFrames FROM ProfileStackV1 WHERE projectId = '${projectId.toString()}' AND stacktraceHash GLOBAL IN (SELECT arrayJoin(heaviestStackHashes)) GROUP BY stacktraceHash`,
    );
    // A stored stack is read whatever its own retention: the samples' decides.
    expect(passes.stored).not.toContain("retentionDate");
  });

  test("no pass groups the samples by their frames", () => {
    for (const [statement, groupings] of [
      [buildGroupedStackQuery({ projectId, ...window }), 3],
      [
        buildFunctionStackQuery(
          { projectId, ...window },
          "handleOrder",
          "/app/src/orders.go",
        ),
        5,
      ],
      [
        buildFunctionStackQuery({ projectId, ...window }, "do_syscall_64", ""),
        5,
      ],
    ] as Array<[Statement, number]>) {
      const text: string = echoed(statement);

      expect(text).not.toMatch(/GROUP BY[^)]*\bstacktrace\b/);
      // The two passes, the stored stacks, and a function's stored matches.
      expect(text.match(/GROUP BY /g)).toHaveLength(groupings);
      expect(text).toContain("GROUP BY stacktraceHash ORDER BY");
      expect(text).toContain("GROUP BY stacktraceHash, frameTypes )");
    }
  });

  test("the frames are named stacktrace only by the SELECT that reads no column of that name", () => {
    const statement: Statement = buildFunctionStackQuery(
      { projectId, ...window },
      "handleOrder",
      "/app/src/orders.go",
    );
    const text: string = echoed(statement);
    const passes: Passes = passesOf(statement);

    expect(passes.outer).toBe(OUTER);
    // Inside, the column is read in WHERE, anyIf() and any(): no alias may shadow it.
    expect(text.match(/AS stacktrace\b/g)).toHaveLength(1);
    // The outer SELECT gives the name and reads no column of it.
    expect(passes.outer.replace(" AS stacktrace,", ",")).not.toMatch(
      /\bstacktrace\b/,
    );
    expect(passes.firstWhere).not.toMatch(/AS stacktrace\b/);
    expect(passes.secondWhere).not.toMatch(/AS stacktrace\b/);
    expect(passes.stored).not.toMatch(/AS stacktrace\b/);
  });

  test("the heaviest first, cut once at 10,000 stacks", () => {
    const statement: Statement = buildGroupedStackQuery({
      projectId,
      ...window,
    });
    const text: string = echoed(statement);

    // One sort and cut of the kept stacks, outside the second pass.
    expect(text.match(/ORDER BY totalValue DESC/g)).toHaveLength(1);
    expect(text).toMatch(
      /\) AS storedStacks USING \(stacktraceHash\) ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC LIMIT _CAST\(10000, 'Int32'\) SETTINGS /,
    );

    const limits: Array<unknown> = Object.values(
      decodedQueryParams(statement),
    ).filter((value: unknown) => {
      return value === 10000;
    });
    expect(limits).toHaveLength(2);
  });

  test("both passes read the project's own samples table, and the stored stacks the project's own", () => {
    const statement: Statement = buildGroupedStackQuery({
      projectId,
      ...window,
    });

    expect(statement.query).toMatch(
      /FROM \{p\d+:Identifier\}\s*WHERE projectId = \{p\d+:String\}[\s\S]*FROM \{p\d+:Identifier\}\s*WHERE projectId = \{p\d+:String\}[\s\S]*stacktraceHash GLOBAL IN \(SELECT arrayJoin\(heaviestStackHashes\)\)[\s\S]*FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND stacktraceHash GLOBAL IN \(SELECT arrayJoin\(heaviestStackHashes\)\)/,
    );

    const values: Array<unknown> = Object.values(decodedQueryParams(statement));

    expect(
      values.filter((value: unknown) => {
        return value === "ProfileSampleItemV3";
      }),
    ).toHaveLength(2);
    expect(
      values.filter((value: unknown) => {
        return value === "ProfileStackV1";
      }),
    ).toHaveLength(1);
    expect(
      values.filter((value: unknown) => {
        return value === projectId.toString();
      }),
    ).toHaveLength(3);
  });

  test.each(requests)(
    "both passes read the same samples: $name",
    ({ request }: { request: FlamegraphRequest }) => {
      const passes: Passes = passesOf(buildGroupedStackQuery(request));

      expect(passes.firstWhere).toBe(passes.secondWhere);
      expect(passes.firstWhere).toMatch(
        new RegExp(`^projectId = '${projectId.toString()}'`),
      );
      expect(passes.firstWhere).toContain("retentionDate >= now()");
    },
  );

  test("a trace read's default window is read off the clock once, for both passes", () => {
    let seconds: number = 0;

    // A clock that moves on a second each time it is read.
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
      seconds += 1;
      return new Date(Date.UTC(2026, 11, 3, 10, 0, seconds));
    });

    const passes: Passes = passesOf(
      buildGroupedStackQuery({
        projectId,
        traceId: "0af7651916cd43dd8448eb211c80319c",
      }),
    );

    expect(passes.firstWhere).toContain(
      "AND time <= _CAST('2026-12-03 10:05:01', 'DateTime')",
    );
    expect(passes.firstWhere).toBe(passes.secondWhere);
  });

  test("a trace's stored spans are looked up in both passes", () => {
    const passes: Passes = passesOf(
      buildGroupedStackQuery({
        projectId,
        traceId: "0af7651916cd43dd8448eb211c80319c",
      }),
    );

    for (const where of [passes.firstWhere, passes.secondWhere]) {
      expect(where).toContain(
        "AND traceId = '0af7651916cd43dd8448eb211c80319c'",
      );
      expect(where).toContain(
        "AND spanId GLOBAL IN (SELECT spanId FROM SpanItemV3 WHERE projectId = ",
      );
    }
  });

  test.each([
    {
      name: "in a file",
      functionName: "handleOrder",
      fileName: "/app/src/orders.go",
      predicate:
        "arrayExists(x -> (x = 'handleOrder@/app/src/orders.go' OR startsWith(x, 'handleOrder@/app/src/orders.go:')), stacktrace)",
    },
    {
      name: "with no file",
      functionName: "do_syscall_64",
      fileName: "",
      predicate: "has(stacktrace, 'do_syscall_64')",
    },
  ])(
    "a function's stacks are ranked among the stacks through it, by their own frames or their stored ones, $name",
    ({
      functionName,
      fileName,
      predicate,
    }: {
      functionName: string;
      fileName: string;
      predicate: string;
    }) => {
      const request: FlamegraphRequest = {
        projectId,
        ...window,
        serviceIds: [new ObjectID("6a1d2c3b-0000-4000-8000-0000000000c1")],
      };
      const passes: Passes = passesOf(
        buildFunctionStackQuery(request, functionName, fileName),
      );
      const windowWhere: string = passesOf(
        buildGroupedStackQuery(request),
      ).firstWhere;

      /*
       * The first pass: the window's samples whose frames hold the function,
       * or whose stack's stored frames do, those looked up only for the
       * stacks of the window's samples that carry no frames.
       */
      expect(passes.firstWhere).toBe(
        `${windowWhere} AND (${predicate} OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ProfileStackV1 WHERE projectId = '${projectId.toString()}' AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ProfileSampleItemV3 WHERE ${windowWhere} AND empty(stacktrace) GROUP BY stacktraceHash) AND ${predicate} GROUP BY stacktraceHash)))`,
      );

      // The second pass reads the kept stacks' samples, frames or none.
      expect(passes.secondWhere).toBe(windowWhere);
      expect(passes.secondWhere).not.toContain(predicate);
    },
  );

  test("the read keeps the interactive limits and formats its answer in one thread", () => {
    for (const statement of [
      buildGroupedStackQuery({ projectId, ...window }),
      buildFunctionStackQuery({ projectId, ...window }, "main", ""),
    ]) {
      const text: string = echoed(statement);

      expect(text.endsWith(settings)).toBe(true);
      expect(text).toContain("max_execution_time = 45");
      expect(text).toContain("timeout_overflow_mode = 'throw'");
      expect(text).toContain("max_threads = 4");
      expect(text).toContain("output_format_parallel_formatting = 0");
      expect(text.match(/ SETTINGS /g)).toHaveLength(1);
    }
  });
});

describe("The public reads send the hash-ranked statement", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function captureStatements(): Array<Statement> {
    const captured: Array<Statement> = [];

    jest
      .spyOn(ProfileSampleDatabaseService, "executeQuery")
      .mockImplementation((statement: Statement | string): Promise<Results> => {
        captured.push(statement as Statement);

        const stacks: Array<JSONObject> = [
          {
            stacktrace: ["work@main.go:22", "main@main.go:10"],
            frameTypes: ["go", "go"],
            totalValue: 10,
            sampleCount: 1,
          },
        ];
        let rows: Array<JSONObject> = stacks;

        if ((statement as Statement).query.includes("windowTotal")) {
          rows = [{ windowTotal: 10, windowSampleCount: 1 }];
        } else if (isProfileFunctionsStatement(statement as Statement)) {
          // A function list counts the stacks in ClickHouse (#12518).
          rows = profileFunctionRows(statement as Statement, stacks);
        }

        return Promise.resolve({
          json: () => {
            return Promise.resolve({ data: rows });
          },
        } as unknown as Results);
      });

    return captured;
  }

  function stackStatements(captured: Array<Statement>): Array<Statement> {
    return captured.filter((statement: Statement) => {
      return statement.query.includes(
        "stacktraceHash GLOBAL IN (SELECT arrayJoin(heaviestStackHashes))",
      );
    });
  }

  test("a flame graph", async () => {
    const captured: Array<Statement> = captureStatements();

    const result: Awaited<
      ReturnType<typeof ProfileAggregationService.getFlamegraph>
    > = await ProfileAggregationService.getFlamegraph({ projectId, ...window });

    expect(captured).toHaveLength(1);
    expect(stackStatements(captured)).toHaveLength(1);
    // The rows are read by the name the outer SELECT gives the frames.
    expect(result.flamegraph.totalValue).toBe(10);
    expect(result.flamegraph.children[0]!.functionName).toBe("main");
  });

  test("a function list", async () => {
    const captured: Array<Statement> = captureStatements();

    const result: Awaited<
      ReturnType<typeof ProfileAggregationService.getFunctionList>
    > = await ProfileAggregationService.getFunctionList({
      projectId,
      ...window,
      limit: 1,
    });

    expect(captured).toHaveLength(2);
    expect(stackStatements(captured)).toHaveLength(1);
    // The stacks are counted into functions around the same stack read.
    expect(isProfileFunctionsStatement(stackStatements(captured)[0]!)).toBe(
      true,
    );
    expect(echoed(stackStatements(captured)[0]!)).toContain(
      echoed(
        (
          ProfileAggregationService as unknown as {
            buildHeaviestStacksSelect: (data: {
              request: FlamegraphRequest;
              framesFilter: Statement | null;
              withHash: boolean;
            }) => Statement;
          }
        ).buildHeaviestStacksSelect({
          request: { projectId, ...window },
          framesFilter: null,
          withHash: true,
        }),
      ),
    );
    // The first by self time; the own-code leader is the same function.
    expect(
      result.functions.map((item: { functionName: string }) => {
        return item.functionName;
      }),
    ).toEqual(["work"]);
  });

  test("a function's focus", async () => {
    const captured: Array<Statement> = captureStatements();

    await ProfileAggregationService.getFunctionFocus({
      projectId,
      ...window,
      functionName: "main",
      fileName: "main.go",
    });

    expect(captured).toHaveLength(2);
    expect(stackStatements(captured)).toHaveLength(1);
    expect(echoed(stackStatements(captured)[0]!)).toContain(
      "startsWith(x, 'main@main.go:')), stacktrace) OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ProfileStackV1 WHERE",
    );
  });

  test("a comparison of two windows", async () => {
    const captured: Array<Statement> = captureStatements();

    await ProfileAggregationService.getDiffFlamegraph({
      projectId,
      baselineStartTime: new Date("2026-12-03T09:00:00.000Z"),
      baselineEndTime: window.startTime,
      comparisonStartTime: window.startTime,
      comparisonEndTime: window.endTime,
    });

    expect(captured).toHaveLength(2);
    expect(stackStatements(captured)).toHaveLength(2);
  });
});
