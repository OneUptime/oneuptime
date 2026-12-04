import ProfileAggregationService, {
  FlamegraphRequest,
  ProfileSampleTime,
  ProfileSampleTimeRequest,
} from "../../../Server/Services/ProfileAggregationService";
import ProfileSampleDatabaseService from "../../../Server/Services/ProfileSampleService";
import ProfileDatabaseService from "../../../Server/Services/ProfileService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { echoStatement } from "../../Helpers/StatementEcho";

/*
 * A read of one profile reads only when the profile ran (#12260).
 *
 * The profile page reads one profile's samples by its id: the flame graph,
 * the function list, a function's callers and callees, the pprof download.
 * ProfileSample is partitioned by the day and sorted by project and time,
 * and its profileId has only a bloom filter, so a read by the id alone
 * opened every day of the retention and tested the filter of each of the
 * project's granules in all of them. Now the read first looks up the
 * profile's own time in Profile (getProfileSampleTime) - the first start
 * to the last end of its rows, ten minutes either side - and reads the
 * samples of that time only.
 *
 * These tests pin the lookup, the bound each statement gets, and that
 * nothing else of any statement changes: a read whose profile is not
 * found, or that has its own window, is the statement it always was. The
 * App suite ProfileSampleTimeClickhouse reads a fortnight of profiles on a
 * real ClickHouse both ways.
 */

type BuildStatement = (request: FlamegraphRequest) => Statement;

function builder(name: string): BuildStatement {
  return (
    ProfileAggregationService as unknown as Record<string, BuildStatement>
  )[name]!.bind(ProfileAggregationService);
}

const buildGroupedStackQuery: BuildStatement = builder(
  "buildGroupedStackQuery",
);
const buildWindowTotalQuery: BuildStatement = builder("buildWindowTotalQuery");
// The function list's statement: its stacks counted in ClickHouse (#12518).
const buildFunctionListQuery: (
  request: FlamegraphRequest,
  sortBy: string,
  shown: number,
) => Statement = (
  ProfileAggregationService as unknown as Record<
    string,
    (request: FlamegraphRequest, sortBy: string, shown: number) => Statement
  >
)["buildFunctionListQuery"]!.bind(ProfileAggregationService);
const buildProfileSampleTimeQuery: (
  request: ProfileSampleTimeRequest,
) => Statement = (
  ProfileAggregationService as unknown as Record<
    string,
    (request: ProfileSampleTimeRequest) => Statement
  >
)["buildProfileSampleTimeQuery"]!.bind(ProfileAggregationService);
const buildFunctionStackQuery: (
  request: FlamegraphRequest,
  functionName: string,
  fileName: string,
) => Statement = (
  ProfileAggregationService as unknown as Record<
    string,
    (
      request: FlamegraphRequest,
      functionName: string,
      fileName: string,
    ) => Statement
  >
)["buildFunctionStackQuery"]!.bind(ProfileAggregationService);

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012260",
);
const PROFILE_ID: string = "4f2c6a7d0e9b41c3a5d8e7f6b1c2d3e4";
const CHECKOUT: string = "6a1d2c3b-0000-4000-8000-0000000000c1";
const SEARCH: string = "6a1d2c3b-0000-4000-8000-0000000000c2";

// The profile's rows: the earliest of their starts and ends, the latest.
const FIRST: Date = new Date("2026-11-23T11:20:00.250Z");
const LAST: Date = new Date("2026-11-23T11:20:45.750Z");

/*
 * What every statement of a read of it gets: ten minutes before the first,
 * ten after the last, sent to the second as every sample read's times are.
 */
const TIME_CLAUSE: string =
  " AND time >= _CAST('2026-11-23 11:10:00', 'DateTime') AND time <= _CAST('2026-11-23 11:30:45', 'DateTime')";

function ids(...values: Array<string>): Array<ObjectID> {
  return values.map((value: string): ObjectID => {
    return new ObjectID(value);
  });
}

// The statement with its parameters written in, on one line.
function echoed(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

function occurrences(text: string, part: string): number {
  return text.split(part).length - 1;
}

function resultOf(rows: Array<JSONObject>): Results {
  return {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;
}

// The Profile table's answer for a profile with rows from `first` to `last`.
function profileRows(first: Date, last: Date, rows: number = 1): JSONObject {
  return {
    profileRows: String(rows),
    firstMs: String(first.getTime()),
    lastMs: String(last.getTime()),
  };
}

const FOUND: Array<JSONObject> = [profileRows(FIRST, LAST)];
const NOT_FOUND: Array<JSONObject> = [
  { profileRows: "0", firstMs: "0", lastMs: "0" },
];

interface Sent {
  profile: Array<Statement>;
  samples: Array<Statement>;
}

// Both tables' boundaries: the profile's rows as given, no samples.
function stubTables(profileAnswer: Array<JSONObject>): Sent {
  const sent: Sent = { profile: [], samples: [] };

  jest.spyOn(ProfileDatabaseService, "executeQuery").mockImplementation((async (
    statement: Statement,
  ): Promise<Results> => {
    sent.profile.push(statement);
    return resultOf(profileAnswer);
  }) as never);

  jest
    .spyOn(ProfileSampleDatabaseService, "executeQuery")
    .mockImplementation((async (statement: Statement): Promise<Results> => {
      sent.samples.push(statement);
      return resultOf(
        statement.query.includes("AS windowTotal")
          ? [{ windowTotal: 0, windowSampleCount: "0" }]
          : [],
      );
    }) as never);

  return sent;
}

const settings: string = getQuerySettings({
  ...INTERACTIVE_READ_TIME_LIMIT,
  tier: "interactive",
  boundScanMemory: true,
})
  .replace(/\s+/g, " ")
  .trim();

// The function a focus read asks about.
const FOCUS: { functionName: string; fileName: string } = {
  functionName: "parseOrder",
  fileName: "/app/src/orders/parse.ts",
};

/*
 * Each read of one profile, and the statements it sent before #12260: the
 * same builders, given the same request, with no profile time.
 */
interface ProfileRead {
  name: string;
  read: (request: FlamegraphRequest) => Promise<unknown>;
  statementsBefore: (request: FlamegraphRequest) => Array<Statement>;
}

const READS: Array<ProfileRead> = [
  {
    name: "the flame graph",
    read: async (request: FlamegraphRequest): Promise<unknown> => {
      return await ProfileAggregationService.getFlamegraph(request);
    },
    statementsBefore: (request: FlamegraphRequest): Array<Statement> => {
      return [buildGroupedStackQuery(request)];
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
    statementsBefore: (request: FlamegraphRequest): Array<Statement> => {
      return [
        buildFunctionListQuery(request, "selfValue", 50),
        buildWindowTotalQuery(request),
      ];
    },
  },
  {
    name: "a function's callers and callees",
    read: async (request: FlamegraphRequest): Promise<unknown> => {
      return await ProfileAggregationService.getFunctionFocus({
        ...request,
        ...FOCUS,
      });
    },
    statementsBefore: (request: FlamegraphRequest): Array<Statement> => {
      return [
        buildFunctionStackQuery(request, FOCUS.functionName, FOCUS.fileName),
        buildWindowTotalQuery(request),
      ];
    },
  },
];

/*
 * How many WHEREs of each read's statements read samples. A function's
 * stacks also read the samples without frames, for the stacks whose stored
 * frames are matched (#12234).
 */
const SAMPLE_READS_BY_READ: Record<string, Array<number>> = {
  "the flame graph": [2],
  "the function list": [2, 1],
  "a function's callers and callees": [3, 1],
};

afterEach(() => {
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("A profile's time is read from its rows", () => {
  test("the earliest start or end of the profile's rows, the latest, and how many there are, in milliseconds", () => {
    expect(
      echoed(buildProfileSampleTimeQuery({ projectId, profileId: PROFILE_ID })),
    ).toBe(
      [
        "SELECT count() AS profileRows,",
        "toUnixTimestamp64Milli(min(least(startTime, endTime))) AS firstMs,",
        "toUnixTimestamp64Milli(max(greatest(startTime, endTime))) AS lastMs",
        "FROM ProfileItemV3",
        `WHERE projectId = '${projectId.toString()}'`,
        `AND profileId = '${PROFILE_ID}'`,
        settings,
      ].join(" "),
    );
  });

  test("it keeps to the services the samples' read keeps to", () => {
    const only: string = echoed(
      buildProfileSampleTimeQuery({
        projectId,
        profileId: PROFILE_ID,
        serviceIds: ids(CHECKOUT, SEARCH),
      }),
    );
    const allBut: string = echoed(
      buildProfileSampleTimeQuery({
        projectId,
        profileId: PROFILE_ID,
        excludedServiceIds: ids(SEARCH),
      }),
    );

    expect(only).toContain(
      `AND profileId = '${PROFILE_ID}' AND primaryEntityId IN (_CAST(['${CHECKOUT}', '${SEARCH}'], 'Array(String)')) SETTINGS`,
    );
    expect(allBut).toContain(
      `AND profileId = '${PROFILE_ID}' AND primaryEntityId NOT IN (_CAST(['${SEARCH}'], 'Array(String)')) SETTINGS`,
    );
  });

  test("rows past their retention count: they can only widen the time", () => {
    expect(
      echoed(buildProfileSampleTimeQuery({ projectId, profileId: PROFILE_ID })),
    ).not.toContain("retentionDate");
  });

  test("the samples are read from ten minutes before the first to ten minutes after the last", async () => {
    const sent: Sent = stubTables(FOUND);

    const time: ProfileSampleTime | null =
      await ProfileAggregationService.getProfileSampleTime({
        projectId,
        profileId: PROFILE_ID,
      });

    expect(time).toEqual({
      startTime: new Date("2026-11-23T11:10:00.250Z"),
      endTime: new Date("2026-11-23T11:30:45.750Z"),
    });
    expect(sent.profile).toHaveLength(1);
    expect(sent.samples).toHaveLength(0);
  });

  test.each([
    { name: "no row of it", rows: NOT_FOUND },
    { name: "no answer at all", rows: [] },
    {
      name: "a time that is not a number",
      rows: [{ profileRows: "1", firstMs: "soon", lastMs: "later" }],
    },
  ])(
    "not found when the table has $name",
    async (entry: { rows: Array<JSONObject> }) => {
      stubTables(entry.rows);

      expect(
        await ProfileAggregationService.getProfileSampleTime({
          projectId,
          profileId: PROFILE_ID,
        }),
      ).toBeNull();
    },
  );
});

describe.each(READS)("$name of one profile", (entry: ProfileRead) => {
  const sampleReads: Array<number> = SAMPLE_READS_BY_READ[entry.name]!;

  test("reads the profile's time once, then its samples of that time only, nothing else changed", async () => {
    const request: FlamegraphRequest = { projectId, profileId: PROFILE_ID };
    const sent: Sent = stubTables(FOUND);

    await entry.read(request);

    expect(sent.profile.map(echoed)).toEqual([
      echoed(buildProfileSampleTimeQuery({ projectId, profileId: PROFILE_ID })),
    ]);

    const before: Array<string> = entry.statementsBefore(request).map(echoed);
    const after: Array<string> = sent.samples.map(echoed);

    expect(after).toHaveLength(before.length);

    after.forEach((statement: string, index: number) => {
      // Every WHERE that reads samples, right after the profile's id.
      expect(
        occurrences(statement, `AND profileId = '${PROFILE_ID}'${TIME_CLAUSE}`),
      ).toBe(sampleReads[index]);
      expect(occurrences(statement, TIME_CLAUSE)).toBe(sampleReads[index]);
      // And nothing else.
      expect(statement.split(TIME_CLAUSE).join("")).toBe(before[index]);
    });
  });

  test("a profile not found is read as it always was", async () => {
    const request: FlamegraphRequest = { projectId, profileId: PROFILE_ID };
    const sent: Sent = stubTables(NOT_FOUND);

    await entry.read(request);

    expect(sent.profile).toHaveLength(1);
    expect(sent.samples.map(echoed)).toEqual(
      entry.statementsBefore(request).map(echoed),
    );
  });

  test("a read with both ends of its window looks nothing up and is read as it always was", async () => {
    const request: FlamegraphRequest = {
      projectId,
      profileId: PROFILE_ID,
      startTime: new Date("2026-11-23T11:00:00.000Z"),
      endTime: new Date("2026-11-23T12:00:00.000Z"),
    };
    const sent: Sent = stubTables(FOUND);

    await entry.read(request);

    expect(sent.profile).toHaveLength(0);
    expect(sent.samples.map(echoed)).toEqual(
      entry.statementsBefore(request).map(echoed),
    );
  });

  test.each([
    {
      name: "only its start",
      window: { startTime: new Date("2026-11-23T11:00:00.000Z") },
    },
    {
      name: "only its end",
      window: { endTime: new Date("2026-11-23T12:00:00.000Z") },
    },
  ])(
    "a read with $name keeps it, and reads only when the profile ran as well",
    async (side: { window: Partial<FlamegraphRequest> }) => {
      const request: FlamegraphRequest = {
        projectId,
        profileId: PROFILE_ID,
        ...side.window,
      };
      const sent: Sent = stubTables(FOUND);

      await entry.read(request);

      expect(sent.profile).toHaveLength(1);

      const before: Array<string> = entry.statementsBefore(request).map(echoed);

      sent.samples.map(echoed).forEach((statement: string, index: number) => {
        expect(occurrences(statement, TIME_CLAUSE)).toBe(sampleReads[index]);
        expect(statement.split(TIME_CLAUSE).join("")).toBe(before[index]);
      });
    },
  );

  test("the profile is looked up in the services the samples are read in", async () => {
    const sent: Sent = stubTables(FOUND);

    await entry.read({
      projectId,
      profileId: PROFILE_ID,
      serviceIds: ids(CHECKOUT),
    });
    await entry.read({
      projectId,
      profileId: PROFILE_ID,
      excludedServiceIds: ids(SEARCH),
    });

    expect(sent.profile.map(echoed)).toEqual([
      echoed(
        buildProfileSampleTimeQuery({
          projectId,
          profileId: PROFILE_ID,
          serviceIds: ids(CHECKOUT),
        }),
      ),
      echoed(
        buildProfileSampleTimeQuery({
          projectId,
          profileId: PROFILE_ID,
          excludedServiceIds: ids(SEARCH),
        }),
      ),
    ]);
  });

  test("a profile's trace keeps the trace's own window for its spans", async () => {
    // Both reads made at one moment: a trace read's window ends at now.
    jest.useFakeTimers({ now: new Date("2026-12-03T12:00:00.000Z") });

    const request: FlamegraphRequest = {
      projectId,
      profileId: PROFILE_ID,
      traceId: "0af7651916cd43dd8448eb211c80319c",
    };
    const sent: Sent = stubTables(FOUND);

    await entry.read(request);

    const before: Array<string> = entry.statementsBefore(request).map(echoed);

    sent.samples.map(echoed).forEach((statement: string, index: number) => {
      // The span subquery still reads the trace's last seven days.
      expect(statement).toContain(
        "AND startTime >= _CAST('2026-11-26 12:00:00', 'DateTime') AND startTime <= _CAST('2026-12-03 12:05:00', 'DateTime')",
      );
      expect(occurrences(statement, TIME_CLAUSE)).toBe(sampleReads[index]);
      expect(statement.split(TIME_CLAUSE).join("")).toBe(before[index]);
    });
  });

  test("a read of no one profile looks nothing up", async () => {
    const request: FlamegraphRequest = {
      projectId,
      startTime: new Date("2026-11-23T11:00:00.000Z"),
      serviceIds: ids(CHECKOUT),
    };
    const sent: Sent = stubTables(FOUND);

    await entry.read(request);

    expect(sent.profile).toHaveLength(0);
    expect(sent.samples.map(echoed)).toEqual(
      entry.statementsBefore(request).map(echoed),
    );
  });

  test("a profile's time that fails to read fails the read, before any sample is read", async () => {
    const sent: Sent = stubTables(FOUND);

    jest
      .spyOn(ProfileDatabaseService, "executeQuery")
      .mockRejectedValue(new Error("Timeout exceeded") as never);

    await expect(
      entry.read({ projectId, profileId: PROFILE_ID }),
    ).rejects.toThrow("Timeout exceeded");
    expect(sent.samples).toHaveLength(0);
  });
});

describe("A read that already has the profile's time", () => {
  test("is not looked up again", async () => {
    const sent: Sent = stubTables(FOUND);
    const profileSampleTime: ProfileSampleTime = {
      startTime: new Date("2026-11-23T11:10:00.000Z"),
      endTime: new Date("2026-11-23T11:30:45.000Z"),
    };

    await ProfileAggregationService.getFlamegraph({
      projectId,
      profileId: PROFILE_ID,
      profileSampleTime,
    });

    expect(sent.profile).toHaveLength(0);
    expect(occurrences(echoed(sent.samples[0]!), TIME_CLAUSE)).toBe(2);
  });

  test("a profile time without a profile id bounds nothing", () => {
    const statement: string = echoed(
      buildGroupedStackQuery({
        projectId,
        profileSampleTime: {
          startTime: FIRST,
          endTime: LAST,
        },
      }),
    );

    expect(statement).not.toContain("AND time >=");
    expect(statement).toBe(echoed(buildGroupedStackQuery({ projectId })));
  });
});
