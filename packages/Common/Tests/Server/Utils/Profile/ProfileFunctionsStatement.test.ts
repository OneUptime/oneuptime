import ProfileAggregationService, {
  FUNCTION_LIST_OWN_CODE_LEADERS,
  FunctionListItem,
  FunctionListResult,
} from "../../../../Server/Services/ProfileAggregationService";
import ProfileSampleDatabaseService from "../../../../Server/Services/ProfileSampleService";
import { Results } from "../../../../Server/Services/AnalyticsDatabaseService";
import {
  ProfileFunctionSort,
  buildProfileFunctionsStatement,
  getProfileFunctionsShown,
} from "../../../../Server/Utils/Profile/ProfileFunctionsStatement";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  PROFILE_FRAME_ORIGIN_RULES,
  getProfileFrameOrigin,
  ProfileFrameOrigin,
} from "../../../../Utils/Profiles/ProfileFrames";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { findAliasShadows } from "../../../Helpers/ClickhouseAliasScan";
import {
  isProfileFunctionsStatement,
  profileFunctionRows,
} from "../../../Helpers/ProfileFunctionRows";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  decodedQueryParams,
  echoStatement,
} from "../../../Helpers/StatementEcho";

/*
 * A window's functions, counted in ClickHouse (#12518).
 *
 * ProfileFunctionsStatement counts a read's heaviest stacks into the
 * functions buildFunctionList counts, and returns only those the list
 * shows. These tests pin the statement - its levels, its sorts, its cut,
 * the lists it tells the application's own code by - and the app's side:
 * the functions a list shows from the rows, in the order withOwnCodeLeaders
 * gives. The App suite ProfileFunctionsClickhouse runs the statement against
 * a real ClickHouse beside the app's count, on every kind of frame.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

// The statement with its parameters written in, on one line.
function echoed(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

// Stand-in stacks: a SELECT with a parameter of its own.
function stacks(byService: boolean): Statement {
  return SQL`SELECT ${byService ? "serviceId, " : ""}stacktrace, frameTypes, totalValue, sampleCount, stacktraceHash FROM ${"ProfileSampleItemV3"} WHERE projectId = ${{
    type: TableColumnType.Text,
    value: "project-12518",
  }}`;
}

function statementOf(
  overrides: Partial<{
    byService: boolean;
    sortBy: ProfileFunctionSort;
    shown: number;
    leaders: number;
  }> = {},
): Statement {
  const byService: boolean = overrides.byService ?? false;

  return buildProfileFunctionsStatement({
    stacks: stacks(byService),
    byService,
    sortBy: overrides.sortBy ?? "selfValue",
    shown: overrides.shown ?? 50,
    leaders: overrides.leaders ?? FUNCTION_LIST_OWN_CODE_LEADERS,
  });
}

describe("how many functions the sort shows", () => {
  const sorted: Array<number> = Array.from(
    { length: 40 },
    (_: unknown, index: number) => {
      return index;
    },
  );

  test.each([
    { limit: 0, shown: 0 },
    { limit: 1, shown: 1 },
    { limit: 7, shown: 7 },
    { limit: 39, shown: 39 },
    { limit: 40, shown: 40 },
    { limit: 41, shown: 41 },
    { limit: 2.5, shown: 2 },
    { limit: 0.9, shown: 0 },
    { limit: -3, shown: 0 },
    { limit: -0.5, shown: 0 },
    { limit: Number.NaN, shown: 0 },
    { limit: Number.POSITIVE_INFINITY, shown: 2147483647 },
    { limit: Number.NEGATIVE_INFINITY, shown: 0 },
    // The route hands the body's limit on as it came.
    { limit: "5" as unknown as number, shown: 5 },
    { limit: "abc" as unknown as number, shown: 0 },
    { limit: null as unknown as number, shown: 0 },
  ])(
    "a limit of $limit shows $shown: what Array.prototype.slice takes",
    ({ limit, shown }: { limit: number; shown: number }) => {
      expect(getProfileFunctionsShown(limit)).toBe(shown);
      // withOwnCodeLeaders takes sorted.slice(0, Math.max(0, limit)).
      expect(sorted.slice(0, getProfileFunctionsShown(limit))).toEqual(
        sorted.slice(0, Math.max(0, limit)),
      );
    },
  );

  test("a limit past what a statement's Int32 holds takes every function", () => {
    expect(getProfileFunctionsShown(1e12)).toBe(2147483647);
    expect(getProfileFunctionsShown(Number.POSITIVE_INFINITY)).toBe(2147483647);
    expect(getProfileFunctionsShown(2147483647)).toBe(2147483647);
  });
});

describe("the statement", () => {
  test("counts the stacks it is given, inside it, with their parameters", () => {
    const statement: Statement = statementOf();
    const text: string = echoed(statement);

    expect(text).toContain(
      `count() OVER () AS stackCount FROM (${echoed(stacks(false))}) )`,
    );
    expect(Object.values(decodedQueryParams(statement))).toContain(
      "project-12518",
    );
    expect(isProfileFunctionsStatement(statement)).toBe(true);
  });

  test("answers each function's figures, its places, and how many stacks were kept", () => {
    expect(echoed(statementOf())).toMatch(
      /^SELECT functionName, fileName, lineNumber, frameType, selfValue, totalValue, sampleCount, ownValue, sortRank, ownRank, keptStacks FROM \( /,
    );
    expect(echoed(statementOf({ byService: true }))).toMatch(
      /^SELECT serviceId, functionName, fileName, lineNumber, frameType, selfValue, totalValue, sampleCount, ownValue, sortRank, ownRank, keptStacks FROM \( /,
    );
  });

  test.each([
    {
      sortBy: "selfValue" as ProfileFunctionSort,
      keys: "selfValue DESC, firstSeen ASC",
    },
    {
      sortBy: "totalValue" as ProfileFunctionSort,
      keys: "totalValue DESC, firstSeen ASC",
    },
    {
      sortBy: "sampleCount" as ProfileFunctionSort,
      keys: "sampleCount DESC, firstSeen ASC",
    },
    {
      sortBy: "ownValue" as ProfileFunctionSort,
      keys: "ownValue DESC, selfValue DESC, firstSeen ASC",
    },
  ])(
    "by $sortBy: a tie goes to the function met first, and the leaders tie as they sort",
    ({ sortBy, keys }: { sortBy: ProfileFunctionSort; keys: string }) => {
      const text: string = echoed(statementOf({ sortBy }));

      expect(text).toContain(
        `row_number() OVER (ORDER BY ${keys}) AS sortRank, row_number() OVER (ORDER BY ownValue DESC, ${keys}) AS ownRank`,
      );
    },
  );

  test("the stacks are met heaviest first, then by their hash, then their frame types, as the read sorts them", () => {
    expect(echoed(statementOf())).toContain(
      "row_number() OVER (ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC) AS stackRank, count() OVER () AS stackCount",
    );
  });

  test("by service: every window, group and order keeps each service's apart", () => {
    const text: string = echoed(statementOf({ byService: true }));

    expect(text).toContain(
      "row_number() OVER (PARTITION BY serviceId ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC) AS stackRank, count() OVER (PARTITION BY serviceId) AS stackCount",
    );
    expect(text).toContain(
      "row_number() OVER (PARTITION BY serviceId ORDER BY selfValue DESC, firstSeen ASC) AS sortRank, row_number() OVER (PARTITION BY serviceId ORDER BY ownValue DESC, selfValue DESC, firstSeen ASC) AS ownRank",
    );
    expect(text).toContain("GROUP BY serviceId, functionKey )");
    expect(text.endsWith("ORDER BY serviceId, sortRank")).toBe(true);
    expect(text.match(/OVER \(/g)).toHaveLength(4);
    expect(text.match(/OVER \(PARTITION BY serviceId/g)).toHaveLength(4);
  });

  test("not by service: no service anywhere", () => {
    const text: string = echoed(statementOf());

    expect(text.replace(echoed(stacks(false)), "")).not.toContain("serviceId");
    expect(text).toContain("GROUP BY functionKey )");
    expect(text.endsWith("ORDER BY sortRank")).toBe(true);
  });

  test.each([
    { shown: 50, leaders: 10, expected: [50, 10] },
    { shown: 0, leaders: 10, expected: [0, 10] },
    { shown: Number.NaN, leaders: 10, expected: [0, 10] },
    { shown: 2.5, leaders: 10, expected: [2, 10] },
    {
      shown: Number.POSITIVE_INFINITY,
      leaders: 10,
      expected: [2147483647, 10],
    },
  ])(
    "keeps the first $shown by the sort and the $leaders own-code leaders",
    ({
      shown,
      leaders,
      expected,
    }: {
      shown: number;
      leaders: number;
      expected: Array<number>;
    }) => {
      expect(echoed(statementOf({ shown, leaders }))).toContain(
        `WHERE sortRank <= _CAST(${expected[0]}, 'Int32') OR (ownValue > 0 AND ownRank <= _CAST(${expected[1]}, 'Int32')) ORDER BY sortRank`,
      );
    },
  );

  test("a frame reads as parseProfileFrame reads it, and a function is its name and file joined by a NUL", () => {
    const text: string = echoed(statementOf());

    expect(text).toContain(
      "arrayMap(frame -> substringIndex(frame, '@', 1), stacktrace) AS functionNames",
    );
    expect(text).toContain(
      "arrayMap(location -> replaceRegexpOne(location, ':[0-9]{1,9}$', ''), locations) AS fileNames",
    );
    expect(text).toContain(
      "arrayMap((name, file) -> concat(name, '\\0', file), functionNames, fileNames) AS functionKeys",
    );
    // A frame type for every frame, as frameTypes[i] || "" reads it.
    expect(text).toContain(
      "arrayResize(frameTypes, length(stacktrace), '') AS kinds",
    );
    // A stack counts once in a function's total, however often it recurses.
    expect(text).toContain("arrayEnumerateUniq(functionKeys) AS occurrences");
    expect(text).toContain(
      "sumIf(stackValue, functionOccurrence = 1) AS totalValue",
    );
  });

  test("tells the application's own code by the lists getProfileFrameOrigin reads", () => {
    const values: Array<unknown> = Object.values(
      decodedQueryParams(statementOf()),
    );

    for (const list of [
      PROFILE_FRAME_ORIGIN_RULES.dependencyPathMarkers,
      PROFILE_FRAME_ORIGIN_RULES.runtimePathPrefixes,
      PROFILE_FRAME_ORIGIN_RULES.nativePathPrefixes,
      PROFILE_FRAME_ORIGIN_RULES.runtimeFunctionPrefixes,
      PROFILE_FRAME_ORIGIN_RULES.nativeFrameTypes,
    ]) {
      expect(values).toContainEqual([...list]);
    }
  });

  /*
   * The lists are matched without a lambda inside a lambda: one would copy
   * each frame's file once for every entry of a list (628 MB for 10,000
   * stacks of 40 frames, measured on ClickHouse 26.7).
   */
  test("matches the lists with no lambda inside the lambda over the frames", () => {
    const text: string = echoed(statementOf());

    expect(text).not.toContain("arrayExists(");
    expect(text).toContain("multiSearchAny(lowerFile, ");
    expect(text.match(/multiSearchFirstPosition\(/g)).toHaveLength(3);
  });

  test("reads no alias in place of a column", () => {
    expect(findAliasShadows(statementOf().query)).toEqual([]);
    expect(findAliasShadows(statementOf({ byService: true }).query)).toEqual(
      [],
    );
  });
});

/*
 * The statement trims and lowercases as JavaScript does, as far as the
 * lists can tell: these hold for the Node the tests run on.
 */
describe("JavaScript's trim and toLowerCase, in RE2 and ClickHouse's lower", () => {
  // Every text parameter of the statement.
  function texts(): Array<string> {
    return Object.values(decodedQueryParams(statementOf())).filter(
      (value: unknown): value is string => {
        return typeof value === "string";
      },
    );
  }

  test("the trimmed characters are exactly the ones String.prototype.trim takes off", () => {
    const pattern: string = texts().find((value: string) => {
      return value.startsWith("^[");
    })!;
    const trimmedClass: string = pattern.slice(1, pattern.indexOf("]+|") + 1);
    // RE2's \x{...} is JavaScript's \u{...}.
    const asJavaScript: RegExp = new RegExp(
      `^${trimmedClass.replace(/\\x\{([0-9A-F]+)\}/g, "\\u{$1}")}$`,
      "u",
    );

    expect(pattern).toBe(`^${trimmedClass}+|${trimmedClass}+$`);

    const disagreements: Array<number> = [];

    for (let code: number = 0; code <= 0x10ffff; code++) {
      if (code >= 0xd800 && code <= 0xdfff) {
        continue;
      }

      const character: string = String.fromCodePoint(code);

      if (asJavaScript.test(character) !== (character.trim() === "")) {
        disagreements.push(code);
      }
    }

    expect(disagreements).toEqual([]);
    // The class holds something: a space, a no-break space, the byte order mark.
    expect(asJavaScript.test(" ")).toBe(true);
    expect(asJavaScript.test(" ")).toBe(true);
    expect(asJavaScript.test("﻿")).toBe(true);
  });

  test("of every letter but ASCII, only the Kelvin sign and the capital I with a dot above lowercase to ASCII", () => {
    const toAscii: Array<number> = [];

    for (let code: number = 0x80; code <= 0x10ffff; code++) {
      if (code >= 0xd800 && code <= 0xdfff) {
        continue;
      }

      const lowered: string = String.fromCodePoint(code).toLowerCase();

      if (
        Array.from(lowered).some((char: string): boolean => {
          return char.codePointAt(0)! <= 0x7f;
        })
      ) {
        toAscii.push(code);
      }
    }

    expect(toAscii).toEqual([0x130, 0x212a]);
    expect(texts()).toEqual(expect.arrayContaining(["K", "İ", "i̇"]));
    expect("K".toLowerCase()).toBe("k");
    expect("İ".toLowerCase()).toBe("i̇");
  });

  test("every list is ASCII, so a letter toLowerCase keeps outside ASCII matches no entry either way", () => {
    for (const entry of [
      ...PROFILE_FRAME_ORIGIN_RULES.dependencyPathMarkers,
      ...PROFILE_FRAME_ORIGIN_RULES.runtimePathPrefixes,
      ...PROFILE_FRAME_ORIGIN_RULES.nativePathPrefixes,
      ...PROFILE_FRAME_ORIGIN_RULES.runtimeFunctionPrefixes,
      ...PROFILE_FRAME_ORIGIN_RULES.nativeFrameTypes,
    ]) {
      expect(entry).toMatch(/^[ -~]+$/);
    }

    // A path in another script is the application's own either way.
    expect(getProfileFrameOrigin("/APP/ÜBER/x.go", "f", "go")).toBe(
      ProfileFrameOrigin.Own,
    );
  });
});

/*
 * ------------------------------------------------------------------
 * The app's side: the functions a list shows, from the statement's rows.
 * ------------------------------------------------------------------
 */

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012518",
);

const FRAMES: Array<{ frame: string; type: string }> = [
  { frame: "handleOrder@/app/src/orders.go:42", type: "go" },
  { frame: "handleOrder@/app/src/orders.go:57", type: "go" },
  { frame: "parse@/app/src/parse.go:9", type: "go" },
  { frame: "merge@/app/node_modules/lodash/merge.js:12", type: "v8js" },
  { frame: "do_syscall_64", type: "kernel" },
  {
    frame: "runtime.mallocgc@/usr/local/go/src/runtime/malloc.go:1",
    type: "go",
  },
  { frame: "memcpy_avx", type: "native" },
  { frame: "0x7f3a12cd", type: "native" },
  { frame: "computeTotals", type: "go" },
  { frame: "validate@/app/src/validate.go:3", type: "go" },
  { frame: "render@/app/src/render.go:77", type: "go" },
  { frame: "main@/app/src/main.go:10", type: "go" },
];

// Stack rows as the read writes them, heaviest first, values tied often.
function generatedStacks(
  random: SeededRandom,
  count: number,
): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < count; index++) {
    const depth: number = 1 + random(6);
    const frames: Array<string> = [];
    const types: Array<string> = [];

    for (let level: number = 0; level < depth; level++) {
      const frame: { frame: string; type: string } =
        FRAMES[random(FRAMES.length)]!;
      frames.push(frame.frame);
      types.push(frame.type);
    }

    rows.push({
      stacktrace: frames,
      frameTypes: types,
      totalValue: 10 * (1 + random(5)),
      sampleCount: String(1 + random(4)),
    });
  }

  return rows.sort((a: JSONObject, b: JSONObject): number => {
    return Number(b["totalValue"]) - Number(a["totalValue"]);
  });
}

// The list as the app counted it before #12518.
function listBefore(
  rows: Array<JSONObject>,
  sortBy: ProfileFunctionSort,
  limit: number,
): Array<FunctionListItem> {
  const items: Array<FunctionListItem> =
    ProfileAggregationService.buildFunctionList(rows);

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

  return ProfileAggregationService.withOwnCodeLeaders(items, limit);
}

describe("the functions a list shows, from the statement's rows", () => {
  function stubStacks(rows: Array<JSONObject>): Array<Statement> {
    const sent: Array<Statement> = [];

    jest
      .spyOn(ProfileSampleDatabaseService, "executeQuery")
      .mockImplementation((async (statement: Statement): Promise<Results> => {
        sent.push(statement);
        const answer: Array<JSONObject> = isProfileFunctionsStatement(statement)
          ? profileFunctionRows(statement, rows)
          : [{ windowTotal: 1000, windowSampleCount: "100" }];

        return {
          json: () => {
            return Promise.resolve({ data: answer });
          },
        } as unknown as Results;
      }) as never);

    return sent;
  }

  const SORTS: Array<ProfileFunctionSort> = [
    "selfValue",
    "totalValue",
    "sampleCount",
    "ownValue",
  ];

  test.each(
    SORTS.flatMap((sortBy: ProfileFunctionSort) => {
      return [0, 1, 3, 8, 50].map((limit: number) => {
        return { sortBy, limit };
      });
    }),
  )(
    "by $sortBy, the first $limit: the first by the sort, then the leaders it left out, as withOwnCodeLeaders gives them",
    async ({
      sortBy,
      limit,
    }: {
      sortBy: ProfileFunctionSort;
      limit: number;
    }) => {
      for (const seed of [1, 2, 3, 4, 5]) {
        const rows: Array<JSONObject> = generatedStacks(
          seededRandom(seed * 100 + limit),
          60,
        );

        stubStacks(rows);

        const answer: FunctionListResult =
          await ProfileAggregationService.getFunctionList({
            projectId,
            sortBy,
            limit,
          });

        expect(answer.functions).toEqual(listBefore(rows, sortBy, limit));
        expect(answer.windowTotal).toBe(1000);
        expect(answer.windowSampleCount).toBe(100);
        expect(answer.truncated).toBe(false);
        jest.restoreAllMocks();
      }
    },
  );

  test("a sort the list does not know sorts by self time", async () => {
    const sent: Array<Statement> = stubStacks(
      generatedStacks(seededRandom(77), 20),
    );

    await ProfileAggregationService.getFunctionList({
      projectId,
      sortBy: "name" as unknown as "selfValue",
      limit: 5,
    });

    expect(echoed(sent[0]!)).toContain(
      "row_number() OVER (ORDER BY selfValue DESC, firstSeen ASC) AS sortRank",
    );
  });

  test("no limit asked for shows the first 50", async () => {
    const sent: Array<Statement> = stubStacks([]);

    await ProfileAggregationService.getFunctionList({ projectId });

    expect(echoed(sent[0]!)).toContain(
      "WHERE sortRank <= _CAST(50, 'Int32') OR (ownValue > 0 AND ownRank <= _CAST(10, 'Int32'))",
    );
  });

  test("truncated when the read kept as many stacks as it keeps", async () => {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < 10000; index++) {
      rows.push({
        stacktrace: [`work${index % 7}@/app/src/work.go:${index}`],
        frameTypes: ["go"],
        totalValue: 10,
        sampleCount: "1",
      });
    }

    stubStacks(rows);

    const kept: FunctionListResult =
      await ProfileAggregationService.getFunctionList({ projectId, limit: 3 });

    expect(kept.truncated).toBe(true);
    expect(kept.functions).toEqual(listBefore(rows, "selfValue", 3));
    jest.restoreAllMocks();

    stubStacks(rows.slice(1));

    expect(
      (await ProfileAggregationService.getFunctionList({ projectId, limit: 3 }))
        .truncated,
    ).toBe(false);
  });

  test("no stacks: no functions, not truncated", async () => {
    stubStacks([]);

    expect(
      await ProfileAggregationService.getFunctionList({ projectId, limit: 3 }),
    ).toEqual({
      functions: [],
      windowTotal: 1000,
      windowSampleCount: 100,
      truncated: false,
    });
  });
});
