import ProfileAggregationService, {
  FlamegraphRequest,
  FUNCTION_LIST_OWN_CODE_LEADERS,
  FunctionListResult,
  ServiceHotSpotsItem,
  ServiceHotSpotsRequest,
} from "../../../Server/Services/ProfileAggregationService";
import ProfileSampleDatabaseService from "../../../Server/Services/ProfileSampleService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import {
  AGGREGATION_SCAN_MAX_THREADS,
  AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES,
  DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import { PROFILE_FUNCTIONS_MAX_BLOCK_SIZE } from "../../../Server/Utils/Profile/ProfileFunctionsStatement";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES } from "../../../Types/Telemetry/ProfileServiceHotSpotsApi";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { findAliasShadows } from "../../Helpers/ClickhouseAliasScan";
import { decodedQueryParams, echoStatement } from "../../Helpers/StatementEcho";
import {
  isProfileFunctionsStatement,
  profileFunctionRows,
} from "../../Helpers/ProfileFunctionRows";

/*
 * The Profiles overview's service hot spots, every service in one read
 * (#12259).
 *
 * With several services profiled and none picked, the overview's services
 * card says where each of the busiest services' own time goes. It sent one
 * function list read per service (up to six), each two statements over the
 * same window, each grouping all of its service's stacks to show one
 * function. getServiceHotSpots reads every service at once: each service's
 * heaviest stacks in one statement, ranked per service in the same two
 * passes as the function list's own read, and each service's window total
 * in another. Each service's answer must be what its own function list read
 * answered.
 *
 * Each service's stacks are counted into its functions in ClickHouse
 * (#12518): the read answers only each service's first function by self
 * time and its own-code leaders.
 *
 * These tests pin the two statements and the answers, the ClickHouse
 * boundary answering fixture rows (the functions as ClickHouse counts the
 * stacks: Helpers/ProfileFunctionRows). The App suites
 * ProfileServiceHotSpotsClickhouse and ProfileFunctionsClickhouse run them
 * against a real ClickHouse beside the reads per service.
 */

type BuildStatement = (request: FlamegraphRequest) => Statement;

function builder(name: string): BuildStatement {
  return (
    ProfileAggregationService as unknown as Record<string, BuildStatement>
  )[name]!.bind(ProfileAggregationService);
}

const buildServiceStacksSelect: BuildStatement = builder(
  "buildServiceStacksSelect",
);
const buildServiceHotSpotsQuery: BuildStatement = builder(
  "buildServiceHotSpotsQuery",
);
const buildServiceWindowTotalsQuery: BuildStatement = builder(
  "buildServiceWindowTotalsQuery",
);
const buildGroupedStackQuery: BuildStatement = builder(
  "buildGroupedStackQuery",
);
const buildWindowTotalQuery: BuildStatement = builder("buildWindowTotalQuery");

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012259",
);
const CHECKOUT: string = "6a1d2c3b-0000-4000-8000-0000000000c1";
const SEARCH: string = "6a1d2c3b-0000-4000-8000-0000000000c2";
const BILLING: string = "6a1d2c3b-0000-4000-8000-0000000000c3";

const window: { startTime: Date; endTime: Date } = {
  startTime: new Date("2026-12-03T10:00:00.000Z"),
  endTime: new Date("2026-12-03T11:00:00.000Z"),
};

function ids(...values: Array<string>): Array<ObjectID> {
  return values.map((value: string): ObjectID => {
    return new ObjectID(value);
  });
}

// The statement with its parameters written in, on one line.
function echoed(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

interface Passes {
  // The first pass's WHERE, before its GROUP BY.
  firstWhere: string;
  // The first pass's ranking and cut, and the array's name.
  ranking: string;
  // The SELECT around the second pass.
  outer: string;
  // The second pass's WHERE, before the (service, hash) filter.
  secondWhere: string;
  // The read of the stored stacks (#12234).
  stored: string;
  // The one sort and cut of each service's stacks.
  tail: string;
}

/*
 * The statement in its parts. The pattern pins the text around each part,
 * so a change in the shape fails here.
 */
function passesOf(statement: Statement): Passes {
  const text: string = echoed(statement);
  const shape: RegExpMatchArray | null = text.match(
    /^WITH \( SELECT groupArray\(\(primaryEntityId, stacktraceHash\)\) FROM \( SELECT primaryEntityId, stacktraceHash FROM ProfileSampleItemV3 WHERE (.+?) (GROUP BY primaryEntityId, stacktraceHash ORDER BY toFloat64\(sum\(value\)\) DESC, stacktraceHash ASC LIMIT _CAST\(10000, 'Int32'\) BY primaryEntityId \) \) AS heaviestServiceStacks) (SELECT .+?) FROM \( SELECT primaryEntityId AS serviceId, stacktraceHash, anyIf\(stacktrace, notEmpty\(stacktrace\)\) AS stackFrames, frameTypes, toFloat64\(sum\(value\)\) AS totalValue, count\(\) AS sampleCount FROM ProfileSampleItemV3 WHERE (.+) AND \(primaryEntityId, stacktraceHash\) GLOBAL IN \(SELECT tupleElement\(heaviestServiceStack, 1\), tupleElement\(heaviestServiceStack, 2\) FROM \(SELECT arrayJoin\(heaviestServiceStacks\) AS heaviestServiceStack\)\) GROUP BY primaryEntityId, stacktraceHash, frameTypes \) AS sampleStacks LEFT JOIN \((SELECT stacktraceHash, any\(stacktrace\) AS storedFrames FROM ProfileStackV1 WHERE .+? GROUP BY stacktraceHash)\) AS storedStacks USING \(stacktraceHash\) (ORDER BY .*)$/,
  );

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

// The WHERE of a statement that reads one table once.
function whereOf(statement: Statement): string {
  const text: string = echoed(statement);
  const match: RegExpMatchArray | null = text.match(
    /FROM ProfileSampleItemV3 WHERE (.+?) (?:GROUP BY .*)?SETTINGS /,
  );

  expect(match).not.toBeNull();
  return match![1]!.trim();
}

function settingsText(): string {
  return getQuerySettings({
    ...INTERACTIVE_READ_TIME_LIMIT,
    tier: "interactive",
    boundScanMemory: true,
  })
    .replace(/\s+/g, " ")
    .trim();
}

// A read that counts stacks into functions: smaller blocks (#12518).
function functionsSettingsText(): string {
  return getQuerySettings({
    ...INTERACTIVE_READ_TIME_LIMIT,
    tier: "interactive",
    additionalSettings: {
      max_block_size: PROFILE_FUNCTIONS_MAX_BLOCK_SIZE,
      preferred_block_size_bytes:
        AGGREGATION_SCAN_PREFERRED_BLOCK_SIZE_IN_BYTES,
      max_threads: AGGREGATION_SCAN_MAX_THREADS,
    },
  })
    .replace(/\s+/g, " ")
    .trim();
}

const filters: Array<{ name: string; request: FlamegraphRequest }> = [
  {
    name: "two services",
    request: { projectId, ...window, serviceIds: ids(CHECKOUT, SEARCH) },
  },
  {
    name: "six services",
    request: {
      projectId,
      ...window,
      serviceIds: ids(
        CHECKOUT,
        SEARCH,
        BILLING,
        "6a1d2c3b-0000-4000-8000-0000000000c4",
        "6a1d2c3b-0000-4000-8000-0000000000c5",
        "6a1d2c3b-0000-4000-8000-0000000000c6",
      ),
    },
  },
  {
    name: "services, one the reader may not read left out",
    request: {
      projectId,
      ...window,
      serviceIds: ids(CHECKOUT, SEARCH),
      excludedServiceIds: ids(BILLING),
    },
  },
  {
    name: "one profile type",
    request: {
      projectId,
      ...window,
      serviceIds: ids(CHECKOUT, SEARCH),
      profileType: "cpu",
    },
  },
  {
    name: "a category's profile types",
    request: {
      projectId,
      ...window,
      serviceIds: ids(CHECKOUT, SEARCH),
      profileTypes: ["cpu", "samples"],
    },
  },
];

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the services' stacks statement", () => {
  test("ranks each service's stacks by hash and keeps each service's heaviest 10,000", () => {
    const passes: Passes = passesOf(
      buildServiceStacksSelect(filters[0]!.request),
    );

    expect(passes.outer).toBe(
      "SELECT serviceId, if(empty(sampleStacks.stackFrames), storedStacks.storedFrames, sampleStacks.stackFrames) AS stacktrace, frameTypes, totalValue, sampleCount, stacktraceHash",
    );
    // Stacks of the same value kept, and met, by their hash, then their frame types.
    expect(passes.ranking).toBe(
      "GROUP BY primaryEntityId, stacktraceHash ORDER BY toFloat64(sum(value)) DESC, stacktraceHash ASC LIMIT _CAST(10000, 'Int32') BY primaryEntityId ) ) AS heaviestServiceStacks",
    );
    expect(passes.tail).toBe(
      "ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC LIMIT _CAST(10000, 'Int32') BY serviceId",
    );
    // Ranked once: the second pass and the stored stacks read the same array.
    expect(
      echoed(buildServiceStacksSelect(filters[0]!.request)).match(
        / AS heaviestServiceStacks\b/g,
      ),
    ).toHaveLength(1);
  });

  test("a stack's frames are any of its samples' that carry them, else the frames stored for it (#12234)", () => {
    const passes: Passes = passesOf(
      buildServiceStacksSelect(filters[0]!.request),
    );

    // Only the project's stored stacks, and only the stacks the read keeps, of every service.
    expect(passes.stored).toBe(
      `SELECT stacktraceHash, any(stacktrace) AS storedFrames FROM ProfileStackV1 WHERE projectId = '${projectId.toString()}' AND stacktraceHash GLOBAL IN (SELECT tupleElement(arrayJoin(heaviestServiceStacks), 2)) GROUP BY stacktraceHash`,
    );
    expect(passes.stored).not.toContain("retentionDate");
  });

  test("is counted into each service's functions, its stacks apart from every other service's", () => {
    const request: FlamegraphRequest = filters[0]!.request;
    const text: string = echoed(buildServiceHotSpotsQuery(request));

    // The services' stacks, read as they are read for nothing else.
    expect(text).toContain(
      ` FROM ( ${echoed(buildServiceStacksSelect(request))})`,
    );
    // Each service's stacks ranked, and its functions grouped and sorted, apart.
    expect(text).toContain(
      "row_number() OVER (PARTITION BY serviceId ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC) AS stackRank, count() OVER (PARTITION BY serviceId) AS stackCount",
    );
    expect(text).toContain("GROUP BY serviceId, functionKey");
    expect(text).toContain(
      "row_number() OVER (PARTITION BY serviceId ORDER BY selfValue DESC, firstSeen ASC) AS sortRank",
    );
    // Each service's first function by self time, and its ten own-code leaders.
    expect(text).toContain(
      "WHERE sortRank <= _CAST(1, 'Int32') OR (ownValue > 0 AND ownRank <= _CAST(10, 'Int32')) ORDER BY serviceId, sortRank SETTINGS ",
    );
    expect(text.endsWith(functionsSettingsText())).toBe(true);
    expect(text.match(/ SETTINGS /g)).toHaveLength(1);
    expect(findAliasShadows(buildServiceHotSpotsQuery(request).query)).toEqual(
      [],
    );
  });

  test("no pass groups the samples by their frames, and both passes group by service", () => {
    const text: string = echoed(buildServiceStacksSelect(filters[0]!.request));

    expect(text).not.toMatch(/GROUP BY[^)]*\bstacktrace\b/);
    // The two passes, and the stored stacks by their hash.
    expect(text.match(/GROUP BY /g)).toHaveLength(3);
    expect(text).toContain(
      "GROUP BY primaryEntityId, stacktraceHash ORDER BY toFloat64(sum(value)) DESC",
    );
    expect(text).toContain(
      "GROUP BY primaryEntityId, stacktraceHash, frameTypes )",
    );
  });

  test.each(filters)(
    "both passes read the samples each service's own function list reads: $name",
    ({ request }: { request: FlamegraphRequest }) => {
      const passes: Passes = passesOf(buildServiceStacksSelect(request));

      expect(passes.firstWhere).toBe(passes.secondWhere);
      // The function list's own read of the same services, filter for filter.
      expect(passes.firstWhere).toBe(
        passesOfGroupedStacks(buildGroupedStackQuery(request)),
      );
      expect(passes.firstWhere).toMatch(
        new RegExp(`^projectId = '${projectId.toString()}'`),
      );
      expect(passes.firstWhere).toContain("retentionDate >= now()");
    },
  );

  test("both passes keep to the services asked for", () => {
    const statement: Statement = buildServiceStacksSelect(filters[2]!.request);
    const passes: Passes = passesOf(statement);

    for (const where of [passes.firstWhere, passes.secondWhere]) {
      expect(where).toContain(
        `AND primaryEntityId IN (_CAST(['${CHECKOUT}', '${SEARCH}'], 'Array(String)'))`,
      );
      expect(where).toContain(
        `AND primaryEntityId NOT IN (_CAST(['${BILLING}'], 'Array(String)'))`,
      );
    }
  });

  test("names the service by a name no column has, and reads no alias in place of a column", () => {
    const statement: Statement = buildServiceStacksSelect(filters[0]!.request);
    const text: string = echoed(statement);

    expect(findAliasShadows(statement.query)).toEqual([]);
    // The frames are named stacktrace only outside the queries that read the column.
    const passes: Passes = passesOf(statement);

    expect(text.match(/AS stacktrace\b/g)).toHaveLength(1);
    expect(passes.outer).toMatch(/AS stacktrace\b/);
    for (const inner of [
      passes.firstWhere,
      passes.secondWhere,
      passes.stored,
    ]) {
      expect(inner).not.toMatch(/AS stacktrace\b/);
    }
    expect(text.match(/AS serviceId\b/g)).toHaveLength(1);
  });

  test("reads the project's own samples table, in both passes, and its own stored stacks", () => {
    const statement: Statement = buildServiceStacksSelect(filters[0]!.request);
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
    expect(
      values.filter((value: unknown) => {
        return value === 10000;
      }),
    ).toHaveLength(2);
  });
});

// The WHERE of the function list's grouped read, both of its passes alike.
function passesOfGroupedStacks(statement: Statement): string {
  const text: string = echoed(statement);
  const shape: RegExpMatchArray | null = text.match(
    /^WITH \( SELECT groupArray\(stacktraceHash\) FROM \( SELECT stacktraceHash FROM ProfileSampleItemV3 WHERE (.+?) GROUP BY stacktraceHash ORDER BY .+ FROM ProfileSampleItemV3 WHERE (.+) AND stacktraceHash GLOBAL IN \(SELECT arrayJoin\(heaviestStackHashes\)\) GROUP BY stacktraceHash, frameTypes \) /,
  );

  expect(shape).not.toBeNull();
  expect(shape![1]).toBe(shape![2]);
  return shape![1]!;
}

describe("the services' window totals statement", () => {
  test.each(filters)(
    "totals each service over the samples its function list totals: $name",
    ({ request }: { request: FlamegraphRequest }) => {
      const statement: Statement = buildServiceWindowTotalsQuery(request);
      const text: string = echoed(statement);

      expect(text).toMatch(
        /^SELECT primaryEntityId AS serviceId, toFloat64\(sum\(value\)\) AS windowTotal, count\(\) AS windowSampleCount FROM ProfileSampleItemV3 WHERE .+ GROUP BY primaryEntityId SETTINGS /,
      );
      expect(whereOf(statement)).toBe(
        whereOf(buildWindowTotalQuery(request)).trim(),
      );
      expect(text.endsWith(settingsText())).toBe(true);
      expect(findAliasShadows(statement.query)).toEqual([]);
    },
  );
});

/*
 * ------------------------------------------------------------------
 * The read, its ClickHouse boundary answering fixture rows.
 * ------------------------------------------------------------------
 */

interface ServiceFixture {
  // The service's grouped stacks, heaviest first.
  stacks: Array<JSONObject>;
  windowTotal: number;
  windowSampleCount: number;
}

function stack(
  frames: Array<string>,
  totalValue: number,
  sampleCount: number,
  frameTypes: Array<string> = [],
): JSONObject {
  return {
    stacktrace: frames,
    frameTypes,
    // As ClickHouse writes them: a Float64 a number, a UInt64 a string.
    totalValue,
    sampleCount: String(sampleCount),
  };
}

/*
 * checkout's time goes to JSON.parse, under its own order parser: the
 * runtime leads by self time, and the parser leads its own code. search's
 * own function leads outright. billing sent nothing in the window.
 */
const SERVICES: Record<string, ServiceFixture> = {
  [CHECKOUT]: {
    stacks: [
      stack(
        [
          "JSON.parse@node:internal/json:1",
          "parseOrder@src/orders/parse.ts:88",
          "handleCheckout@src/routes/checkout.ts:40",
          "main@src/server.ts:12",
        ],
        600,
        60,
      ),
      stack(
        [
          "Socket.write@node:net:900",
          "Pool.query@node_modules/pg/lib/pool.js:210",
          "handleCheckout@src/routes/checkout.ts:40",
          "main@src/server.ts:12",
        ],
        300,
        30,
      ),
      // The parser at another line: one function, at its heaviest stack's line.
      stack(
        ["parseOrder@src/orders/parse.ts:97", "main@src/server.ts:12"],
        120,
        12,
      ),
      stack(
        ["validateCart@src/cart/validate.ts:31", "main@src/server.ts:12"],
        100,
        10,
      ),
    ],
    windowTotal: 1200,
    windowSampleCount: 120,
  },
  [SEARCH]: {
    stacks: [
      stack(
        ["search@/app/src/search.go:9", "main@/app/src/main.go:10"],
        500,
        50,
        ["go", "go"],
      ),
      stack(
        [
          "runtime.mallocgc@/usr/local/go/src/runtime/malloc.go:1",
          "search@/app/src/search.go:9",
          "main@/app/src/main.go:10",
        ],
        450,
        45,
        ["go", "go", "go"],
      ),
      stack(["do_syscall_64", "search@/app/src/search.go:9"], 50, 5, [
        "kernel",
        "go",
      ]),
    ],
    windowTotal: 1000,
    windowSampleCount: 100,
  },
  [BILLING]: { stacks: [], windowTotal: 0, windowSampleCount: 0 },
};

// Every service's stacks as the one read writes them: heaviest first.
function interleaved(services: Array<string>): Array<JSONObject> {
  return services
    .flatMap((serviceId: string): Array<JSONObject> => {
      return (SERVICES[serviceId]?.stacks || []).map(
        (row: JSONObject): JSONObject => {
          return { serviceId, ...row };
        },
      );
    })
    .sort((a: JSONObject, b: JSONObject): number => {
      return Number(b["totalValue"]) - Number(a["totalValue"]);
    });
}

function resultOf(rows: Array<JSONObject>): Results {
  return {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;
}

interface Sent {
  functions: Array<Statement>;
  totals: Array<Statement>;
}

/*
 * The one read's boundary: every service's stacks, counted into each
 * service's functions as ClickHouse counts them, and the totals.
 */
function stubOneRead(rows: Array<JSONObject>, totals: Array<JSONObject>): Sent {
  const sent: Sent = { functions: [], totals: [] };

  jest
    .spyOn(ProfileSampleDatabaseService, "executeQuery")
    .mockImplementation((async (statement: Statement): Promise<Results> => {
      if (isProfileFunctionsStatement(statement)) {
        sent.functions.push(statement);
        return resultOf(profileFunctionRows(statement, rows));
      }

      sent.totals.push(statement);
      return resultOf(totals);
    }) as never);

  return sent;
}

function totalsOf(services: Array<string>): Array<JSONObject> {
  return services
    .filter((serviceId: string): boolean => {
      return (SERVICES[serviceId]?.windowSampleCount || 0) > 0;
    })
    .map((serviceId: string): JSONObject => {
      return {
        serviceId,
        windowTotal: SERVICES[serviceId]!.windowTotal,
        windowSampleCount: String(SERVICES[serviceId]!.windowSampleCount),
      };
    });
}

/*
 * What the overview read before: each service's own function list, sorted
 * by self time and limited to one function, its reads answered with that
 * service's rows alone.
 */
async function functionListOf(serviceId: string): Promise<FunctionListResult> {
  const fixture: ServiceFixture = SERVICES[serviceId]!;

  const spy: SpyInstance<typeof ProfileSampleDatabaseService.executeQuery> =
    jest
      .spyOn(ProfileSampleDatabaseService, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        const values: Array<unknown> = Object.values(
          decodedQueryParams(statement),
        );

        // Each read is of this one service.
        expect(values).toContainEqual([serviceId]);

        if (statement.query.includes("AS windowTotal")) {
          return resultOf([
            {
              windowTotal: fixture.windowTotal,
              windowSampleCount: String(fixture.windowSampleCount),
            },
          ]);
        }

        return resultOf(profileFunctionRows(statement, fixture.stacks));
      }) as never);

  try {
    return await ProfileAggregationService.getFunctionList({
      projectId,
      ...window,
      serviceIds: ids(serviceId),
      sortBy: "selfValue",
      limit: 1,
    });
  } finally {
    spy.mockRestore();
  }
}

function request(
  services: Array<string>,
  overrides: Partial<ServiceHotSpotsRequest> = {},
): ServiceHotSpotsRequest {
  return { projectId, ...window, serviceIds: ids(...services), ...overrides };
}

describe("ProfileAggregationService.getServiceHotSpots", () => {
  test("answers each service as its own function list did, sorted by self time and limited to one function", async () => {
    const services: Array<string> = [CHECKOUT, SEARCH, BILLING];
    const expected: Array<ServiceHotSpotsItem> = [];

    for (const serviceId of services) {
      expected.push({ serviceId, ...(await functionListOf(serviceId)) });
    }

    stubOneRead(interleaved(services), totalsOf(services));

    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(request(services));

    expect(answers).toEqual(expected);

    // What each answer says, so the fixture is the one the comment tells.
    const checkout: ServiceHotSpotsItem = answers[0]!;
    expect(checkout.functions[0]!.functionName).toBe("JSON.parse");
    expect(
      checkout.functions.slice(1).map((item: { functionName: string }) => {
        return item.functionName;
      }),
    ).toEqual(["parseOrder", "handleCheckout", "validateCart"]);
    // The parser at the line of its heaviest stack, with both stacks' time.
    expect(checkout.functions[1]!.lineNumber).toBe(88);
    expect(checkout.functions[1]!.ownValue).toBe(720);
    expect(checkout.windowTotal).toBe(1200);
    expect(checkout.windowSampleCount).toBe(120);

    expect(answers[1]!.functions[0]!.functionName).toBe("search");
    expect(answers[1]!.functions[0]!.selfValue).toBe(500);

    expect(answers[2]).toEqual({
      serviceId: BILLING,
      functions: [],
      windowTotal: 0,
      windowSampleCount: 0,
      truncated: false,
    });
  });

  test.each([1, 2, PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES])(
    "%i service(s): two statements, the functions counted in ClickHouse and the totals",
    async (count: number) => {
      const services: Array<string> = [
        CHECKOUT,
        SEARCH,
        BILLING,
        "6a1d2c3b-0000-4000-8000-0000000000c4",
        "6a1d2c3b-0000-4000-8000-0000000000c5",
        "6a1d2c3b-0000-4000-8000-0000000000c6",
      ].slice(0, count);

      const sent: Sent = stubOneRead(interleaved(services), totalsOf(services));

      const answers: Array<ServiceHotSpotsItem> =
        await ProfileAggregationService.getServiceHotSpots(request(services));

      expect(sent.functions).toHaveLength(1);
      expect(sent.totals).toHaveLength(1);
      expect(sent.functions[0]!.query).toContain(
        "(primaryEntityId, stacktraceHash) GLOBAL IN",
      );
      expect(sent.functions[0]!.query).toContain(
        "GROUP BY serviceId, functionKey",
      );
      expect(sent.totals[0]!.query).toContain("AS windowTotal");
      expect(
        answers.map((answer: ServiceHotSpotsItem): string => {
          return answer.serviceId;
        }),
      ).toEqual(services);

      // Both statements keep to the services asked for.
      for (const statement of [sent.functions[0]!, sent.totals[0]!]) {
        expect(Object.values(decodedQueryParams(statement))).toContainEqual(
          services,
        );
      }
    },
  );

  test("reads the window, the types and the scope it is given, in both statements", async () => {
    const sent: Sent = stubOneRead([], []);

    await ProfileAggregationService.getServiceHotSpots(
      request([CHECKOUT, SEARCH], {
        excludedServiceIds: ids(BILLING),
        profileTypes: ["cpu", "samples"],
      }),
    );

    for (const statement of [sent.functions[0]!, sent.totals[0]!]) {
      const text: string = echoed(statement);

      expect(text).toContain(
        "AND time >= _CAST('2026-12-03 10:00:00', 'DateTime')",
      );
      expect(text).toContain(
        "AND time <= _CAST('2026-12-03 11:00:00', 'DateTime')",
      );
      expect(text).toContain(
        `AND primaryEntityId NOT IN (_CAST(['${BILLING}'], 'Array(String)'))`,
      );
      expect(text).toContain(
        "AND profileType IN (_CAST(['cpu', 'samples'], 'Array(String)'))",
      );
    }
  });

  test("a service whose stacks reach the read's cut is answered as truncated, as its function list was", async () => {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < 10000; index++) {
      rows.push({
        serviceId: CHECKOUT,
        ...stack([`work${index}@/app/src/work.go:1`], 20000 - index, 1),
      });
    }
    rows.push({
      serviceId: SEARCH,
      ...stack(["search@/app/src/search.go:9"], 5, 1),
    });

    stubOneRead(rows, []);

    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(
        request([CHECKOUT, SEARCH]),
      );

    expect(answers[0]!.truncated).toBe(true);
    expect(answers[0]!.functions[0]!.functionName).toBe("work0");
    expect(answers[1]!.truncated).toBe(false);
  });

  test("more services than one read answers is refused before anything is read", async () => {
    const sent: Sent = stubOneRead([], []);
    const services: Array<string> = [];

    for (
      let index: number = 0;
      index <= PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES;
      index++
    ) {
      services.push(ObjectID.generate().toString());
    }

    await expect(
      ProfileAggregationService.getServiceHotSpots(request(services)),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(sent.functions).toHaveLength(0);
    expect(sent.totals).toHaveLength(0);
  });

  test("no service: no answer, and nothing read", async () => {
    const sent: Sent = stubOneRead([], []);

    expect(
      await ProfileAggregationService.getServiceHotSpots(request([])),
    ).toEqual([]);
    expect(sent.functions).toHaveLength(0);
    expect(sent.totals).toHaveLength(0);
  });

  test("a service asked for twice is read and answered once", async () => {
    const sent: Sent = stubOneRead(interleaved([SEARCH]), totalsOf([SEARCH]));

    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(
        request([SEARCH, SEARCH]),
      );

    expect(answers).toHaveLength(1);
    expect(answers[0]!.functions[0]!.selfValue).toBe(500);
    expect(
      Object.values(decodedQueryParams(sent.functions[0]!)),
    ).toContainEqual([SEARCH]);
  });

  test("a row of a service not asked for counts toward none", async () => {
    stubOneRead(
      [
        ...interleaved([SEARCH]),
        { serviceId: CHECKOUT, ...stack(["intruder@/app/x.go:1"], 9e9, 1) },
      ],
      totalsOf([SEARCH]),
    );

    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(request([SEARCH]));

    expect(answers).toHaveLength(1);
    expect(
      answers[0]!.functions.some((item: { functionName: string }) => {
        return item.functionName === "intruder";
      }),
    ).toBe(false);
  });

  test("a functions read that fails fails the read", async () => {
    jest
      .spyOn(ProfileSampleDatabaseService, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        if (isProfileFunctionsStatement(statement)) {
          throw new Error("Code: 159. TIMEOUT_EXCEEDED");
        }

        return resultOf([]);
      }) as never);

    await expect(
      ProfileAggregationService.getServiceHotSpots(request([CHECKOUT])),
    ).rejects.toThrow("TIMEOUT_EXCEEDED");
  });

  /*
   * The most rows the read returns - each service's first function and its
   * ten own-code leaders - stay far under what an interactive read may
   * return, however many stacks each service keeps (10,000).
   */
  test("the most services it answers return at most each one's first function and ten leaders", () => {
    const passes: Passes = passesOf(
      buildServiceStacksSelect(filters[1]!.request),
    );
    const cut: number = Number(
      passes.tail.match(/LIMIT _CAST\((\d+), 'Int32'\) BY serviceId/)![1],
    );
    const text: string = echoed(buildServiceHotSpotsQuery(filters[1]!.request));

    expect(cut).toBe(10000);
    expect(text).toContain(
      "WHERE sortRank <= _CAST(1, 'Int32') OR (ownValue > 0 AND ownRank <= _CAST(10, 'Int32'))",
    );
    expect(
      PROFILE_SERVICE_HOT_SPOTS_MAX_SERVICES *
        (1 + FUNCTION_LIST_OWN_CODE_LEADERS),
    ).toBeLessThanOrEqual(DEFAULT_INTERACTIVE_MAX_RESULT_ROWS);
  });

  test("each service's rows are read whatever order they come in, and its truncation from the stacks it kept", async () => {
    jest
      .spyOn(ProfileSampleDatabaseService, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        if (!isProfileFunctionsStatement(statement)) {
          return resultOf(totalsOf([CHECKOUT, SEARCH]));
        }

        // A leader before the first function, and the services interleaved.
        return resultOf([
          {
            serviceId: SEARCH,
            functionName: "leader",
            fileName: "/app/src/leader.go",
            lineNumber: 4,
            frameType: "go",
            selfValue: 1,
            totalValue: 9,
            sampleCount: "3",
            ownValue: 9,
            sortRank: "7",
            ownRank: "1",
            keptStacks: "10000",
          },
          {
            serviceId: CHECKOUT,
            functionName: "first",
            fileName: "",
            lineNumber: 0,
            frameType: "native",
            selfValue: 50,
            totalValue: 50,
            sampleCount: "5",
            ownValue: 0,
            sortRank: "1",
            ownRank: "2",
            keptStacks: "12",
          },
          {
            serviceId: SEARCH,
            functionName: "busiest",
            fileName: "/app/src/busiest.go",
            lineNumber: 8,
            frameType: "go",
            selfValue: 20,
            totalValue: 20,
            sampleCount: "2",
            ownValue: 0,
            sortRank: "1",
            ownRank: "3",
            keptStacks: "10000",
          },
        ]);
      }) as never);

    const answers: Array<ServiceHotSpotsItem> =
      await ProfileAggregationService.getServiceHotSpots(
        request([CHECKOUT, SEARCH]),
      );

    expect(answers[0]).toEqual({
      serviceId: CHECKOUT,
      functions: [
        {
          functionName: "first",
          fileName: "",
          lineNumber: 0,
          frameType: "native",
          selfValue: 50,
          totalValue: 50,
          sampleCount: 5,
          ownValue: 0,
        },
      ],
      windowTotal: 1200,
      windowSampleCount: 120,
      truncated: false,
    });
    expect(
      answers[1]!.functions.map((item: { functionName: string }) => {
        return item.functionName;
      }),
    ).toEqual(["busiest", "leader"]);
    expect(answers[1]!.truncated).toBe(true);
  });
});
