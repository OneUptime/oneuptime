import Project from "../../../Models/DatabaseModels/Project";
import {
  getTableColumn,
  TableColumnMetadata,
} from "../../../Types/Database/TableColumn";
import {
  DEFAULT_ON_CALL_LIMIT_MINUTES,
  DEFAULT_ON_CALL_PHONE_CALL_LIMIT,
  DEFAULT_ON_CALL_SMS_LIMIT,
  getSeveritiesLetThrough,
  MOST_ON_CALL_LIMIT_MINUTES,
  MOST_ON_CALL_MESSAGES,
  MOST_SEVERITIES_LET_THROUGH,
  OnCallLimitSeverity,
  readOnCallLimit,
} from "../../../Types/OnCallDutyPolicy/OnCallMessageLimit";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * How many on-call SMS messages and calls a project sends one person in an
 * alert storm (#14381): the bounds the server holds them to, and which
 * severities always get through.
 */
const RUST: string = path.resolve(__dirname, "../../../../../rust/crates");

function severity(
  id: string,
  isArchived: boolean = false,
): OnCallLimitSeverity {
  return { id, isArchived };
}

describe("the bounds and what is filled in", () => {
  test("are the server's, and what each setting's description says", () => {
    const rules: string = fs.readFileSync(
      path.join(RUST, "ou-domain-core/src/project_defaults/settings_rules.rs"),
      "utf8",
    );

    for (const [name, value] of [
      ["MOST_ON_CALL_MESSAGES: i64", MOST_ON_CALL_MESSAGES],
      ["MOST_ON_CALL_LIMIT_MINUTES: i64", MOST_ON_CALL_LIMIT_MINUTES],
      ["MOST_SEVERITIES_LET_THROUGH: usize", MOST_SEVERITIES_LET_THROUGH],
    ]) {
      expect(rules).toContain(`const ${name} = ${value};`);
    }

    for (const [column, most, filledIn] of [
      ["onCallSmsLimit", MOST_ON_CALL_MESSAGES, DEFAULT_ON_CALL_SMS_LIMIT],
      [
        "onCallPhoneCallLimit",
        MOST_ON_CALL_MESSAGES,
        DEFAULT_ON_CALL_PHONE_CALL_LIMIT,
      ],
      [
        "onCallLimitMinutes",
        MOST_ON_CALL_LIMIT_MINUTES,
        DEFAULT_ON_CALL_LIMIT_MINUTES,
      ],
    ] as Array<[string, number, number]>) {
      const metadata: TableColumnMetadata = getTableColumn(
        new Project(),
        column,
      );

      expect(metadata.defaultValue).toBe(filledIn);
      expect(metadata.description).toContain(
        `a whole number from 1 to ${most}, ${filledIn} unless changed.`,
      );
    }
  });

  test("the limit is off until somebody turns it on", () => {
    expect(
      getTableColumn(new Project(), "limitOnCallSmsAndCalls").defaultValue,
    ).toBe(false);
  });
});

describe("a limit as a page reads it", () => {
  const bounds: { most: number; fallback: number } = { most: 30, fallback: 5 };

  test.each([1, 7, 30])("%s is itself", (value: number) => {
    expect(readOnCallLimit(value, bounds)).toBe(value);
  });

  test.each([undefined, null, 0, -1, 31, 2.5, Number.NaN, "7", true])(
    "%s is what is filled in",
    (value: unknown) => {
      expect(readOnCallLimit(value, bounds)).toBe(5);
    },
  );
});

describe("the severities that always get through", () => {
  const INCIDENTS: Array<OnCallLimitSeverity> = [
    severity("sev-0", true),
    severity("sev-1"),
    severity("sev-2"),
  ];
  const ALERTS: Array<OnCallLimitSeverity> = [
    severity("high"),
    severity("low"),
  ];
  const severities: Array<Array<OnCallLimitSeverity>> = [INCIDENTS, ALERTS];

  test.each([[undefined], [null]])(
    "%s chosen: the most severe one in use of each kind",
    (chosen: unknown) => {
      expect(getSeveritiesLetThrough({ chosen, severities })).toEqual([
        "sev-1",
        "high",
      ]);
    },
  );

  test("those the project chose, an archived one too", () => {
    expect(
      getSeveritiesLetThrough({ chosen: ["LOW", "sev-0"], severities }),
    ).toEqual(["sev-0", "low"]);
  });

  test("an empty choice lets none through", () => {
    expect(getSeveritiesLetThrough({ chosen: [], severities })).toEqual([]);
  });

  test("a kind of which the project chose none lets none through", () => {
    expect(getSeveritiesLetThrough({ chosen: ["sev-2"], severities })).toEqual([
      "sev-2",
    ]);
  });

  // Nobody knows of which kind the deleted one was.
  test.each([
    [
      ["deleted", "sev-2", "low"],
      ["sev-2", "low"],
    ],
    [
      ["deleted", "sev-2"],
      ["sev-2", "high"],
    ],
    [["deleted"], ["sev-1", "high"]],
  ])(
    "once one of %j is deleted, a kind that has none of them left lets its most severe through",
    (chosen: Array<string>, letThrough: Array<string>) => {
      expect(getSeveritiesLetThrough({ chosen, severities })).toEqual(
        letThrough,
      );
    },
  );

  test("a kind with no severity in use has none", () => {
    expect(
      getSeveritiesLetThrough({
        chosen: null,
        severities: [[severity("sev-0", true)], []],
      }),
    ).toEqual([]);
  });
});
