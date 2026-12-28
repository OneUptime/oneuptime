import AnswerReader from "../../../Types/API/AnswerReader";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import {
  COUNT_BY_GROUP_MAX_COLUMNS,
  COUNT_BY_GROUP_ROUTE,
  CountByGroupResult,
  countByGroupResultToJSON,
  parseCountByGroupColumns,
  readCountByGroupResult,
} from "../../../Types/Database/CountByGroup";
import BadDataException from "../../../Types/Exception/BadDataException";
import UnreadableAnswerException from "../../../Types/Exception/UnreadableAnswerException";
import { JSONObject } from "../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW MANY RECORDS THERE ARE OF EACH VALUE OF A FEW COLUMNS, AS THE API
 * ASKS AND ANSWERS IT (#12436).
 *
 * A strip of tiles over a list asked one count a tile. POST
 * <path>/count-by-group asks them all at once: the columns are named in
 * the request, and the answer is each group's values and count. Held here:
 * the columns a request may name, the answer as the server writes it, and
 * the answer as the browser reads it - never a guess from an answer of
 * another shape.
 */

describe("the columns a request groups by", () => {
  test("are from 1 to 3 names of columns, each once, kept in their order", () => {
    expect(COUNT_BY_GROUP_ROUTE).toBe("/count-by-group");
    expect(COUNT_BY_GROUP_MAX_COLUMNS).toBe(3);

    expect(parseCountByGroupColumns(["currentMonitorStatusId"])).toEqual([
      "currentMonitorStatusId",
    ]);
    expect(
      parseCountByGroupColumns([
        "disableActiveMonitoring",
        "currentMonitorStatusId",
        "monitorType",
      ]),
    ).toEqual([
      "disableActiveMonitoring",
      "currentMonitorStatusId",
      "monitorType",
    ]);
  });

  test.each([
    ["nothing", undefined],
    ["a name that is not in a list", "currentMonitorStatusId"],
    ["an empty list", []],
    [
      "four columns",
      ["projectId", "monitorType", "currentMonitorStatusId", "isArchived"],
    ],
    ["an object", { currentMonitorStatusId: true }],
  ])("refuses %s", (_what: string, value: unknown) => {
    expect(() => {
      return parseCountByGroupColumns(value);
    }).toThrow(
      new BadDataException(
        'A grouped count names from 1 to 3 columns in groupBy, as a list: ["currentMonitorStatusId"], say.',
      ),
    );
  });

  test.each([
    ["a number", 1, "1"],
    ["a quoted name that leaves its quotes", 'x"."y', '"x\\".\\"y"'],
    ["a name with a space", "monitor type", '"monitor type"'],
    ["an expression", "COUNT(*)", '"COUNT(*)"'],
    [
      "a name of a relation's column",
      "currentMonitorStatus.name",
      '"currentMonitorStatus.name"',
    ],
    ["a name that starts with a digit", "1column", '"1column"'],
    ["an empty name", "", '""'],
    ["a statement", "id; DROP TABLE x", '"id; DROP TABLE x"'],
  ])(
    "refuses a column named by %s",
    (_what: string, column: unknown, said: string) => {
      expect(() => {
        return parseCountByGroupColumns([column]);
      }).toThrow(
        new BadDataException(
          `Each of groupBy's columns is a column's name, and ${said} is not one.`,
        ),
      );
    },
  );

  test("refuses a column named twice", () => {
    expect(() => {
      return parseCountByGroupColumns(["monitorType", "monitorType"]);
    }).toThrow(
      new BadDataException(
        'The column "monitorType" is named twice in groupBy. Name each column once.',
      ),
    );
  });
});

describe("the answer", () => {
  const RESULT: CountByGroupResult = {
    groups: [
      {
        values: {
          currentMonitorStatusId: "11111111-1111-4111-8111-000000000001",
          disableActiveMonitoring: false,
        },
        count: 40,
      },
      {
        values: { currentMonitorStatusId: null, disableActiveMonitoring: true },
        count: 2,
      },
    ],
    hasMore: false,
  };

  test("is written as the server sends it, and read back as it was", () => {
    const json: JSONObject = countByGroupResultToJSON(RESULT);

    expect(json).toEqual({
      groups: [
        {
          values: {
            currentMonitorStatusId: "11111111-1111-4111-8111-000000000001",
            disableActiveMonitoring: false,
          },
          count: 40,
        },
        {
          values: {
            currentMonitorStatusId: null,
            disableActiveMonitoring: true,
          },
          count: 2,
        },
      ],
      hasMore: false,
    });
    expect(readCountByGroupResult(JSON.parse(JSON.stringify(json)))).toEqual(
      RESULT,
    );
    expect(readCountByGroupResult({ ...json, hasMore: true })?.hasMore).toBe(
      true,
    );
    // No groups is an answer: nothing matched.
    expect(readCountByGroupResult({ groups: [] })).toEqual({
      groups: [],
      hasMore: false,
    });
  });

  test.each([
    ["nothing", null],
    ["a page of text", "<html>Sign in</html>"],
    ["a list", [{ values: {}, count: 1 }]],
    ["a count's answer", { count: 42 }],
    ["groups that are not a list", { groups: { a: 1 } }],
    ["a group that is not an object", { groups: [3] }],
    ["a group with no values", { groups: [{ count: 1 }] }],
    ["a group whose values are a list", { groups: [{ values: [], count: 1 }] }],
    ["a group with no count", { groups: [{ values: {} }] }],
    ["a count as text", { groups: [{ values: {}, count: "3" }] }],
    ["a count below none", { groups: [{ values: {}, count: -1 }] }],
    ["a count in parts", { groups: [{ values: {}, count: 1.5 }] }],
    [
      "a value that is an object",
      { groups: [{ values: { a: { _type: "ObjectID" } }, count: 1 }] },
    ],
    [
      "a value that is no number",
      { groups: [{ values: { a: NaN }, count: 1 }] },
    ],
  ])("is not read from %s", (_what: string, json: unknown) => {
    expect(readCountByGroupResult(json)).toBeNull();
  });

  test("read by the browser's client: the groups, or an answer it could not read", () => {
    expect(
      AnswerReader.getCountByGroup(
        new HTTPResponse(200, countByGroupResultToJSON(RESULT), {}),
      ),
    ).toEqual(RESULT);

    for (const body of [
      { count: 3 },
      { groups: "none" },
      { groups: [{ values: {}, count: -2 }] },
    ] as Array<JSONObject>) {
      expect(() => {
        return AnswerReader.getCountByGroup(new HTTPResponse(200, body, {}));
      }).toThrow(UnreadableAnswerException);
    }

    // A proxy's page of text, answering 200.
    expect(() => {
      return AnswerReader.getCountByGroup(
        new HTTPResponse(200, "<html>Sign in</html>" as never, {}),
      );
    }).toThrow("The answer to a grouped count's read held no groups.");
  });
});
