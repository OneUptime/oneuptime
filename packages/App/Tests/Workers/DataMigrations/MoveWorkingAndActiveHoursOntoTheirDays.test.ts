import MoveWorkingAndActiveHoursOntoTheirDays, {
  MONITORS,
  MONITOR_TEMPLATES,
  PAGE_SIZE,
  RULE_TABLES,
  RuleTable,
  StoredHoursRead,
  StoredStepsRead,
  fillInRuleDaysSql,
  fillInStepsDaysSql,
  getMonitorFeedMarkdown,
  getPolicyFeedMarkdown,
  moveRuleOntoDaysSql,
  moveStepsOntoDaysSql,
  readRulePoliciesSql,
  readRulesSql,
  readStepsSql,
  readStoredHours,
  readStoredSteps,
} from "../../../FeatureSet/Workers/DataMigrations/MoveWorkingAndActiveHoursOntoTheirDays";
import DataMigrations from "../../../FeatureSet/Workers/DataMigrations/Index";
import { MonitorFeedEventType } from "Common/Models/DatabaseModels/MonitorFeed";
import { OnCallDutyPolicyFeedEventType } from "Common/Models/DatabaseModels/OnCallDutyPolicyFeed";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseService from "Common/Server/Services/DatabaseService";
import MonitorFeedService from "Common/Server/Services/MonitorFeedService";
import MonitorService from "Common/Server/Services/MonitorService";
import OnCallDutyPolicyFeedService from "Common/Server/Services/OnCallDutyPolicyFeedService";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays, {
  StoredWindowState,
  WindowTimeOnClock,
} from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "Common/Types/OnCallDutyPolicy/WorkingHours";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ON-CALL RULES' WORKING HOURS AND MONITOR CRITERIA'S ACTIVE HOURS STORED
 * ON OTHER DAYS THAN THEY NAME (#11522).
 *
 * MoveWorkingAndActiveHoursOntoTheirDays reads every rule's working hours,
 * every monitor's and template's criteria's active hours, in their zone:
 *
 *   - the issue's window - Monday, dated on a Wednesday - is moved onto
 *     Monday at its time of day, with a new version, while the row still
 *     holds what was read; a rule says so on the feed of each policy it
 *     pages, a monitor on its own feed, a template nowhere but the log;
 *   - a day left out is filled in: no version, nobody told;
 *   - a window a time zone explains is left as it pages, and logged;
 *   - hours in no zone OneUptime knows, Daily hours, and rows saved since
 *     they were read are left;
 *   - every other key of what is stored stays as it was;
 *   - more rows than a page are all read; a second run changes nothing.
 */

const WARSAW: string = "Europe/Warsaw";
const NEW_YORK: string = "America/New_York";
const OSLO: string = "Europe/Oslo";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

// The UTC offsets of the zones in January 2026: no clock changes then.
const OFFSETS: Record<string, string> = {
  "Europe/Warsaw": "+01:00",
  "Europe/Oslo": "+01:00",
  "America/New_York": "-05:00",
};

// A wall-clock time in a zone, in January 2026: "2026-01-07", "09:00".
function wall(date: string, time: string, zone: string): string {
  return new Date(`${date}T${time}:00${OFFSETS[zone]!}`).toISOString();
}

function weekly(windows: Array<JSONObject>, key?: string): JSONObject {
  return {
    _type: "RestrictionTimes",
    value: {
      [key || "restrictionType"]: "Weekly",
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

function windowsOf(stored: unknown): Array<JSONObject> {
  return (((stored as JSONObject)["value"] as JSONObject)[
    "weeklyRestrictionTimes"
  ] || []) as Array<JSONObject>;
}

// "Monday 09:00": the day and time of day a time is at on a zone's clock.
function clockOf(value: unknown, zone: string): string {
  const onClock: WindowTimeOnClock = WeeklyWindowDays.readTimeOnClock(
    value,
    zone,
  )!;
  const hours: number = Math.floor(onClock.minuteOfDay / 60);
  const minutes: number = onClock.minuteOfDay % 60;

  return `${onClock.day} ${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`;
}

// The issue's window: Monday 09:00 to 17:00 in Warsaw, dated on a Wednesday.
const DATED_WRONG: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(wall("2026-01-07", "09:00", WARSAW)),
  endTime: dateTime(wall("2026-01-07", "17:00", WARSAW)),
};

const ON_ITS_DAYS: JSONObject = {
  startDay: "Tuesday",
  endDay: "Tuesday",
  startTime: dateTime(wall("2026-01-06", "09:00", WARSAW)),
  endTime: dateTime(wall("2026-01-06", "17:00", WARSAW)),
};

// Monday 01:00 to 09:00 set in Warsaw: from Sunday 19:00 read in New York.
const ANOTHER_ZONE: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(wall("2026-01-12", "01:00", WARSAW)),
  endTime: dateTime(wall("2026-01-12", "09:00", WARSAW)),
};

const DAYS_LEFT_OUT: JSONObject = {
  startTime: dateTime(wall("2026-01-09", "17:00", WARSAW)),
  endTime: dateTime(wall("2026-01-12", "09:00", WARSAW)),
};

// Active hours dated wrong: Monday 08:00 to 18:00 in Oslo, on a Wednesday.
const CRITERIA_DATED_WRONG: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(wall("2026-01-07", "08:00", OSLO)),
  endTime: dateTime(wall("2026-01-07", "18:00", OSLO)),
};

function criteria(data: {
  id: string;
  name: string;
  activeHours?: JSONObject;
  activeHoursTimezone?: string;
}): JSONObject {
  return {
    _type: "MonitorCriteriaInstance",
    value: {
      id: data.id,
      name: data.name,
      filterCondition: "All",
      filters: [{ checkOn: "Is Online", filterType: "False" }],
      incidents: [],
      alerts: [],
      ...(data.activeHours
        ? {
            activeHours: data.activeHours,
            activeHoursTimezone: data.activeHoursTimezone,
          }
        : {}),
    },
  };
}

function steps(...instances: Array<JSONObject>): JSONObject {
  return {
    _type: "MonitorSteps",
    value: {
      monitorStepsInstanceArray: [
        {
          _type: "MonitorStep",
          value: {
            id: "step-1",
            monitorDestination: "10.0.0.20",
            monitorCriteria: {
              _type: "MonitorCriteria",
              value: { monitorCriteriaInstanceArray: instances },
            },
          },
        },
      ],
      defaultMonitorStatusId: { _type: "ObjectID", value: "status-1" },
    },
  };
}

function activeHoursOf(stored: JSONObject, index: number = 0): JSONObject {
  return (
    (
      (
        (
          (
            (stored["value"] as JSONObject)[
              "monitorStepsInstanceArray"
            ] as Array<JSONObject>
          )[0]!["value"] as JSONObject
        )["monitorCriteria"] as JSONObject
      )["value"] as JSONObject
    )["monitorCriteriaInstanceArray"] as Array<JSONObject>
  )[index]!["value"] as JSONObject;
}

describe("readStoredHours: an on-call rule's working hours, read again in its zone", () => {
  test("REGRESSION #11522: Monday dated on a Wednesday is moved onto Monday at its time of day, and pages otherwise", () => {
    const read: StoredHoursRead = readStoredHours(
      weekly([DATED_WRONG, ON_ITS_DAYS]),
      WARSAW,
    )!;

    expect(read.pagesOtherwise).toBe(true);
    expect(
      windowsOf(read.stored).map((window: JSONObject): string => {
        return `${String(window["startDay"])} ${clockOf(window["startTime"], WARSAW)} - ${String(window["endDay"])} ${clockOf(window["endTime"], WARSAW)}`;
      }),
    ).toEqual([
      "Monday Monday 09:00 - Monday Monday 17:00",
      "Tuesday Tuesday 09:00 - Tuesday Tuesday 17:00",
    ]);
    // Read by the engine, the moved hours open on Monday 09:00.
    expect(
      WorkingHours.getSpans({ hours: read.stored, timezone: WARSAW }),
    ).toEqual([{ days: [0, 1], from: "09:00", to: "17:00", endsDaysLater: 0 }]);
  });

  test("every key but the windows is kept - the type under the older spelling, too - and a moved time is stored as a DateTime", () => {
    const read: StoredHoursRead = readStoredHours(
      weekly([DATED_WRONG], "restictionType"),
      WARSAW,
    )!;

    expect(Object.keys(read.stored!["value"] as JSONObject).sort()).toEqual([
      "dayRestrictionTimes",
      "restictionType",
      "weeklyRestrictionTimes",
    ]);
    expect(windowsOf(read.stored)[0]!["startTime"]).toEqual({
      _type: "DateTime",
      value: "2026-01-05T08:00:00.000Z",
    });
    expect(RestrictionTimes.fromJSON(read.stored!).restrictionType).toBe(
      "Weekly",
    );
  });

  test("a day left out is filled in from its time: stored, but paging as before", () => {
    const read: StoredHoursRead = readStoredHours(
      weekly([DAYS_LEFT_OUT]),
      WARSAW,
    )!;

    expect(read.pagesOtherwise).toBe(false);
    expect(windowsOf(read.stored)[0]).toEqual({
      ...DAYS_LEFT_OUT,
      startDay: "Friday",
      endDay: "Monday",
    });
  });

  test("a window a time zone explains is left as it pages, to be checked", () => {
    const read: StoredHoursRead = readStoredHours(
      weekly([ANOTHER_ZONE]),
      NEW_YORK,
    )!;

    expect(read.stored).toBeNull();
    expect(read.repair.repairs[0]!.state).toBe(StoredWindowState.ToCheck);
  });

  test.each([
    ["in a zone OneUptime does not know", weekly([DATED_WRONG]), "Nowhere"],
    ["with no zone", weekly([DATED_WRONG]), null],
    [
      "that are Daily",
      {
        _type: "RestrictionTimes",
        value: {
          restrictionType: "Daily",
          dayRestrictionTimes: {
            startTime: dateTime("2026-01-07T08:00:00.000Z"),
            endTime: dateTime("2026-01-07T16:00:00.000Z"),
          },
          weeklyRestrictionTimes: [DATED_WRONG],
        },
      },
      WARSAW,
    ],
    [
      "that are not RestrictionTimes",
      { _type: "Recurring", value: {} },
      WARSAW,
    ],
    [
      "whose windows are not a list",
      {
        _type: "RestrictionTimes",
        value: { restrictionType: "Weekly", weeklyRestrictionTimes: {} },
      },
      WARSAW,
    ],
  ])(
    "hours %s are left alone",
    (_name: string, raw: JSONObject, zone: string | null) => {
      expect(readStoredHours(raw, zone)).toBeNull();
    },
  );
});

describe("readStoredSteps: a monitor's criteria's active hours, read again in each criteria's zone", () => {
  test("only the active hours that move are replaced: every other part of the steps is as it was", () => {
    const stored: JSONObject = steps(
      criteria({
        id: "office-hours",
        name: "Unstable in office hours",
        activeHours: weekly([CRITERIA_DATED_WRONG]),
        activeHoursTimezone: OSLO,
      }),
      criteria({ id: "always", name: "Offline" }),
    );

    const read: StoredStepsRead = readStoredSteps(stored)!;

    expect(read.pagesOtherwise).toBe(true);
    expect(
      read.criteria.map((one: { name: string }): string => {
        return one.name;
      }),
    ).toEqual(["Unstable in office hours"]);

    const moved: JSONObject = activeHoursOf(read.stored!);

    expect(
      clockOf(windowsOf(moved["activeHours"])[0]!["startTime"], OSLO),
    ).toBe("Monday 08:00");

    // The steps are what was stored, but for that one value.
    const expected: JSONObject = JSON.parse(
      JSON.stringify(stored),
    ) as JSONObject;
    activeHoursOf(expected)["activeHours"] = moved["activeHours"];
    expect(read.stored).toEqual(expected);
    // And the steps read were not changed in place.
    expect(
      clockOf(
        windowsOf(activeHoursOf(stored)["activeHours"])[0]!["startTime"],
        OSLO,
      ),
    ).toBe("Wednesday 08:00");
  });

  test("each criteria in its own zone: one moved in Oslo, one left to check in New York", () => {
    const read: StoredStepsRead = readStoredSteps(
      steps(
        criteria({
          id: "oslo",
          name: "Oslo",
          activeHours: weekly([CRITERIA_DATED_WRONG]),
          activeHoursTimezone: OSLO,
        }),
        criteria({
          id: "new-york",
          name: "New York",
          activeHours: weekly([ANOTHER_ZONE]),
          activeHoursTimezone: NEW_YORK,
        }),
      ),
    )!;

    expect(
      read.criteria.map((one: { name: string; read: StoredHoursRead }) => {
        return [one.name, one.read.pagesOtherwise, one.read.stored === null];
      }),
    ).toEqual([
      ["Oslo", true, false],
      ["New York", false, true],
    ]);
    expect(activeHoursOf(read.stored!, 1)["activeHours"]).toEqual(
      weekly([ANOTHER_ZONE]),
    );
  });

  test("steps whose criteria all agree are left as they are", () => {
    const read: StoredStepsRead = readStoredSteps(
      steps(
        criteria({
          id: "office-hours",
          name: "Office hours",
          activeHours: WorkingHours.fromSimpleHours({
            days: [0, 1, 2, 3, 4],
            from: "08:00",
            to: "18:00",
            timezone: OSLO,
          }).toJSON(),
          activeHoursTimezone: OSLO,
        }),
      ),
    )!;

    expect(read.stored).toBeNull();
    expect(read.pagesOtherwise).toBe(false);
  });

  test.each([
    ["no steps", null],
    ["something else", { _type: "MonitorStep", value: {} }],
    [
      "steps without a list",
      { _type: "MonitorSteps", value: { monitorStepsInstanceArray: {} } },
    ],
  ])("%s: nothing to read", (_name: string, raw: unknown) => {
    expect(readStoredSteps(raw)).toBeNull();
  });
});

describe("what the feeds say", () => {
  test("a policy's feed names the rule, the days it named and the days it was on, with no time of day to write on anyone's clock", () => {
    const markdown: string = getPolicyFeedMarkdown({
      ruleName: "Low *alerts* [after] hours",
      kind: "alert on-call rule",
      read: readStoredHours(weekly([DATED_WRONG]), WARSAW)!,
    }).toString();

    expect(markdown).toContain("alert on-call rule");
    expect(markdown).toContain("Low \\*alerts\\* \\[after\\] hours");
    expect(markdown).toContain("named **Monday** to **Monday**");
    expect(markdown).toContain("on Wednesday to Wednesday until now");
    expect(markdown).toContain("Europe/Warsaw");
    expect(markdown).not.toMatch(/\d{1,2}:\d{2}/);
  });

  test("a monitor's feed names each criteria that moved, and not the ones that did not", () => {
    const read: StoredStepsRead = readStoredSteps(
      steps(
        criteria({
          id: "oslo",
          name: "Unstable in office hours",
          activeHours: weekly([CRITERIA_DATED_WRONG]),
          activeHoursTimezone: OSLO,
        }),
        criteria({
          id: "new-york",
          name: "Left to check",
          activeHours: weekly([ANOTHER_ZONE]),
          activeHoursTimezone: NEW_YORK,
        }),
      ),
    )!;

    const markdown: string = getMonitorFeedMarkdown(read.criteria).toString();

    expect(markdown).toContain(
      "Criteria **Unstable in office hours**, in Europe/Oslo",
    );
    expect(markdown).not.toContain("Left to check");
    expect(markdown).toContain("named **Monday** to **Monday**");
    expect(markdown).not.toMatch(/\d{1,2}:\d{2}/);
  });
});

interface Statement {
  sql: string;
  parameters: Array<unknown>;
}

interface Row {
  id: string;
  [key: string]: unknown;
}

function stubDatabase(data: {
  rules?: Partial<Record<string, Array<Row>>>;
  monitors?: Array<Row>;
  templates?: Array<Row>;
  policies?: Record<string, Array<string>>;
  savedSince?: Array<string>;
}): Array<Statement> {
  const statements: Array<Statement> = [];

  const page: (rows: Array<Row>, parameters: Array<unknown>) => Array<Row> = (
    rows: Array<Row>,
    parameters: Array<unknown>,
  ): Array<Row> => {
    return rows
      .filter((row: Row): boolean => {
        return row.id > (parameters[0] as string);
      })
      .sort((a: Row, b: Row): number => {
        return a.id < b.id ? -1 : 1;
      })
      .slice(0, parameters[1] as number);
  };

  const query: jest.Mock = jest.fn(
    async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
      statements.push({ sql, parameters });

      for (const table of RULE_TABLES) {
        if (sql === readRulesSql(table)) {
          return page(data.rules?.[table.table] || [], parameters);
        }

        if (sql === readRulePoliciesSql(table)) {
          return (data.policies?.[parameters[0] as string] || []).map(
            (id: string): { id: string } => {
              return { id };
            },
          );
        }
      }

      if (sql === readStepsSql(MONITORS)) {
        return page(data.monitors || [], parameters);
      }

      if (sql === readStepsSql(MONITOR_TEMPLATES)) {
        return page(data.templates || [], parameters);
      }

      const id: string = parameters[0] as string;
      const written: Array<{ id: string }> = (data.savedSince || []).includes(
        id,
      )
        ? []
        : [{ id: id }];

      return [written, written.length];
    },
  ) as unknown as jest.Mock;

  jest
    .spyOn(
      MonitorService as unknown as DatabaseService<BaseModel>,
      "getRepository",
    )
    .mockReturnValue({ manager: { query } } as never);

  return statements;
}

function id(index: number): string {
  return `11522222-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

const POLICY_A: string = "11522333-0000-4000-8000-00000000000a";
const POLICY_B: string = "11522333-0000-4000-8000-00000000000b";

function rule(index: number, hours: JSONObject, zone: string | null): Row {
  return {
    id: id(index),
    projectId: "11522444-0000-4000-8000-000000000001",
    name: `Rule ${index}`,
    workingHours: hours,
    timezone: zone,
  };
}

function monitor(index: number, monitorSteps: JSONObject): Row {
  return {
    id: id(index),
    projectId: "11522444-0000-4000-8000-000000000001",
    name: `Monitor ${index}`,
    monitorSteps: monitorSteps,
  };
}

describe("MoveWorkingAndActiveHoursOntoTheirDays.migrate", () => {
  let policyFeed: Array<{ policy: string; type: unknown; markdown: string }>;
  let monitorFeed: Array<{ monitor: string; type: unknown; markdown: string }>;
  let infos: Array<string>;

  beforeEach(() => {
    policyFeed = [];
    monitorFeed = [];
    infos = [];

    jest.spyOn(logger, "info").mockImplementation(((message: unknown) => {
      infos.push(String(message));
    }) as never);
    jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);

    jest
      .spyOn(OnCallDutyPolicyFeedService, "createOnCallDutyPolicyFeedItem")
      .mockImplementation((async (item: {
        onCallDutyPolicyId: ObjectID;
        onCallDutyPolicyFeedEventType: unknown;
        feedInfoInMarkdown: string;
      }) => {
        policyFeed.push({
          policy: item.onCallDutyPolicyId.toString(),
          type: item.onCallDutyPolicyFeedEventType,
          markdown: item.feedInfoInMarkdown,
        });
      }) as never);
    jest
      .spyOn(MonitorFeedService, "createMonitorFeedItem")
      .mockImplementation((async (item: {
        monitorId: ObjectID;
        monitorFeedEventType: unknown;
        feedInfoInMarkdown: string;
      }) => {
        monitorFeed.push({
          monitor: item.monitorId.toString(),
          type: item.monitorFeedEventType,
          markdown: item.feedInfoInMarkdown,
        });
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each(
    RULE_TABLES.map((table: RuleTable): [string, RuleTable] => {
      return [table.kind, table];
    }),
  )(
    "REGRESSION #11522: an %s's issue window is moved with a new version, and every policy it pages is told on its feed",
    async (_kind: string, table: RuleTable) => {
      const statements: Array<Statement> = stubDatabase({
        rules: { [table.table]: [rule(1, weekly([DATED_WRONG]), WARSAW)] },
        policies: { [id(1)]: [POLICY_A, POLICY_B] },
      });

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      const writes: Array<Statement> = statements.filter(
        (statement: Statement): boolean => {
          return statement.sql.startsWith("UPDATE");
        },
      );

      expect(
        writes.map((write: Statement): string => {
          return write.sql;
        }),
      ).toEqual([moveRuleOntoDaysSql(table)]);
      expect(writes[0]!.parameters[0]).toBe(id(1));
      expect(JSON.parse(writes[0]!.parameters[2] as string)).toEqual(
        weekly([DATED_WRONG]),
      );
      expect(
        clockOf(
          windowsOf(JSON.parse(writes[0]!.parameters[1] as string))[0]![
            "startTime"
          ],
          WARSAW,
        ),
      ).toBe("Monday 09:00");

      expect(
        policyFeed.map((entry: { policy: string; type: unknown }) => {
          return [entry.policy, entry.type];
        }),
      ).toEqual([
        [POLICY_A, OnCallDutyPolicyFeedEventType.OnCallRuleChanged],
        [POLICY_B, OnCallDutyPolicyFeedEventType.OnCallRuleChanged],
      ]);
      expect(policyFeed[0]!.markdown).toContain(`${table.kind} Rule 1`);
    },
  );

  test("a rule with a day left out has it filled in without a version, and no policy is told", async () => {
    const statements: Array<Statement> = stubDatabase({
      rules: { AlertOnCallRule: [rule(1, weekly([DAYS_LEFT_OUT]), WARSAW)] },
      policies: { [id(1)]: [POLICY_A] },
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    expect(
      statements
        .filter((statement: Statement): boolean => {
          return statement.sql.startsWith("UPDATE");
        })
        .map((write: Statement): string => {
          return write.sql;
        }),
    ).toEqual([fillInRuleDaysSql(RULE_TABLES[0]!)]);
    expect(policyFeed).toEqual([]);
  });

  test("a rule a time zone explains, in no zone, or saved since it was read is not written, and nobody is told", async () => {
    const statements: Array<Statement> = stubDatabase({
      rules: {
        AlertOnCallRule: [
          rule(1, weekly([ANOTHER_ZONE]), NEW_YORK),
          rule(2, weekly([DATED_WRONG]), null),
          rule(3, weekly([DATED_WRONG]), WARSAW),
        ],
      },
      policies: { [id(3)]: [POLICY_A] },
      savedSince: [id(3)],
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    expect(
      statements
        .filter((statement: Statement): boolean => {
          return statement.sql.startsWith("UPDATE");
        })
        .map((write: Statement): unknown => {
          return write.parameters[0];
        }),
    ).toEqual([id(3)]);
    expect(policyFeed).toEqual([]);
    expect(
      infos.some((line: string): boolean => {
        return line.includes(id(1)) && line.includes("to be checked");
      }),
    ).toBe(true);
  });

  test("a monitor whose criteria moved says so on its feed; a template's move is only logged", async () => {
    const dated: JSONObject = steps(
      criteria({
        id: "office-hours",
        name: "Unstable in office hours",
        activeHours: weekly([CRITERIA_DATED_WRONG]),
        activeHoursTimezone: OSLO,
      }),
    );

    const statements: Array<Statement> = stubDatabase({
      monitors: [monitor(1, dated)],
      templates: [monitor(2, dated)],
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    expect(
      statements
        .filter((statement: Statement): boolean => {
          return statement.sql.startsWith("UPDATE");
        })
        .map((write: Statement): string => {
          return write.sql;
        }),
    ).toEqual([
      moveStepsOntoDaysSql(MONITORS),
      moveStepsOntoDaysSql(MONITOR_TEMPLATES),
    ]);
    expect(
      monitorFeed.map((entry: { monitor: string; type: unknown }) => {
        return [entry.monitor, entry.type];
      }),
    ).toEqual([[id(1), MonitorFeedEventType.MonitorUpdated]]);
    expect(monitorFeed[0]!.markdown).toContain("Unstable in office hours");
    expect(
      infos.some((line: string): boolean => {
        return line.includes("MonitorTemplate") && line.includes(id(2));
      }),
    ).toBe(true);
  });

  test("a monitor whose criteria only had days filled in is stored without a version, and not told", async () => {
    const statements: Array<Statement> = stubDatabase({
      monitors: [
        monitor(
          1,
          steps(
            criteria({
              id: "nights",
              name: "Nights",
              activeHours: weekly([DAYS_LEFT_OUT]),
              activeHoursTimezone: WARSAW,
            }),
          ),
        ),
      ],
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    expect(
      statements
        .filter((statement: Statement): boolean => {
          return statement.sql.startsWith("UPDATE");
        })
        .map((write: Statement): string => {
          return write.sql;
        }),
    ).toEqual([fillInStepsDaysSql(MONITORS)]);
    expect(monitorFeed).toEqual([]);
  });

  test("more rules than a page are all read, paged on the id", async () => {
    const rows: Array<Row> = [];

    for (let index: number = 1; index <= PAGE_SIZE + 3; index++) {
      rows.push(rule(index, weekly([DATED_WRONG]), WARSAW));
    }

    const statements: Array<Statement> = stubDatabase({
      rules: { AlertOnCallRule: rows },
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    const reads: Array<Statement> = statements.filter(
      (statement: Statement): boolean => {
        return statement.sql === readRulesSql(RULE_TABLES[0]!);
      },
    );

    expect(
      reads.map((read: Statement): unknown => {
        return read.parameters[0];
      }),
    ).toEqual(["00000000-0000-0000-0000-000000000000", id(PAGE_SIZE)]);
    expect(
      statements.filter((statement: Statement): boolean => {
        return statement.sql === moveRuleOntoDaysSql(RULE_TABLES[0]!);
      }),
    ).toHaveLength(PAGE_SIZE + 3);
  });

  test("a second run, over what the first stored, changes nothing and tells nobody", async () => {
    const first: Array<Statement> = stubDatabase({
      rules: { AlertOnCallRule: [rule(1, weekly([DATED_WRONG]), WARSAW)] },
      monitors: [
        monitor(
          2,
          steps(
            criteria({
              id: "office-hours",
              name: "Office hours",
              activeHours: weekly([CRITERIA_DATED_WRONG]),
              activeHoursTimezone: OSLO,
            }),
          ),
        ),
      ],
      policies: { [id(1)]: [POLICY_A] },
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    const storedRule: JSONObject = JSON.parse(
      first.find((statement: Statement): boolean => {
        return statement.sql === moveRuleOntoDaysSql(RULE_TABLES[0]!);
      })!.parameters[1] as string,
    ) as JSONObject;
    const storedSteps: JSONObject = JSON.parse(
      first.find((statement: Statement): boolean => {
        return statement.sql === moveStepsOntoDaysSql(MONITORS);
      })!.parameters[1] as string,
    ) as JSONObject;

    jest.restoreAllMocks();
    policyFeed = [];
    monitorFeed = [];

    jest.spyOn(logger, "info").mockImplementation((() => {
      return undefined;
    }) as never);
    const feedOfPolicies: ReturnType<typeof jest.spyOn> = jest
      .spyOn(OnCallDutyPolicyFeedService, "createOnCallDutyPolicyFeedItem")
      .mockResolvedValue(undefined as never);
    const feedOfMonitors: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MonitorFeedService, "createMonitorFeedItem")
      .mockResolvedValue(undefined as never);

    const second: Array<Statement> = stubDatabase({
      rules: { AlertOnCallRule: [rule(1, storedRule, WARSAW)] },
      monitors: [monitor(2, storedSteps)],
      policies: { [id(1)]: [POLICY_A] },
    });

    await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

    expect(
      second.filter((statement: Statement): boolean => {
        return statement.sql.startsWith("UPDATE");
      }),
    ).toEqual([]);
    expect(feedOfPolicies).not.toHaveBeenCalled();
    expect(feedOfMonitors).not.toHaveBeenCalled();
  });

  test("it is registered, ahead of the two migrations kept last", () => {
    const names: Array<string> = DataMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    expect(names).toContain("MoveWorkingAndActiveHoursOntoTheirDays");
    expect(
      names.indexOf("MoveWorkingAndActiveHoursOntoTheirDays"),
    ).toBeLessThan(
      names.indexOf("BackfillIncidentCallTranscriptSignInAccount"),
    );
    expect(
      names.indexOf("MoveWorkingAndActiveHoursOntoTheirDays"),
    ).toBeGreaterThan(names.indexOf("MoveWeeklyWindowsOntoTheirDays"));
  });
});
