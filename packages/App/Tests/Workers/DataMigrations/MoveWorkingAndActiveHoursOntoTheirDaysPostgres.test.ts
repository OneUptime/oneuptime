import MoveWorkingAndActiveHoursOntoTheirDays, {
  RULE_TABLES,
  RuleTable,
} from "../../../FeatureSet/Workers/DataMigrations/MoveWorkingAndActiveHoursOntoTheirDays";
import Entities from "Common/Models/DatabaseModels/Index";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import MonitorFeedService from "Common/Server/Services/MonitorFeedService";
import OnCallDutyPolicyFeedService from "Common/Server/Services/OnCallDutyPolicyFeedService";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import WeeklyWindowDays, {
  WindowTimeOnClock,
} from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import { DataSource } from "Common/node_modules/typeorm";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ON-CALL RULES' WORKING HOURS AND MONITOR CRITERIA'S ACTIVE HOURS STORED
 * ON OTHER DAYS THAN THEY NAME, ON A MIGRATED POSTGRES (#11522).
 *
 * MoveWorkingAndActiveHoursOntoTheirDays, run against its real statements,
 * on copies of the migrated rule, rule-policy, monitor and template tables
 * in a schema of the test's own (search_path holds only it), dropped
 * afterwards. Every row is read before and after the run:
 *
 *   - the issue's rule - Monday, dated on a Wednesday, in Warsaw - in each
 *     of the four rule tables is moved onto Monday at its time of day, with
 *     a new version and updatedAt, and each policy it pages is told;
 *   - a rule whose days were left out has them filled in: no new version;
 *   - a window a time zone explains, a rule in no zone, a Daily one, one on
 *     its days and a deleted one are left as they were;
 *   - a monitor whose criteria's active hours were dated wrong is moved,
 *     with a new version, and says so on its feed; one a zone explains and
 *     one on its days are left; a template is moved and posts nothing;
 *   - a rule saved between the read and the write keeps the save;
 *   - a second run changes nothing and tells nobody.
 *
 * Opt in with RUN_POSTGRES_WORKING_HOURS_DAYS_TESTS=true, against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_WORKING_HOURS_DAYS_TESTS=true \
 *   WORKING_HOURS_DAYS_TEST_DATABASE_HOST=127.0.0.1 \
 *   WORKING_HOURS_DAYS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Workers/DataMigrations/MoveWorkingAndActiveHoursOntoTheirDaysPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_WORKING_HOURS_DAYS_TESTS"] === "true"
    ? describe
    : describe.skip;

const DASHES: RegExp = /-/g;

const PROJECT_ID: string = "11522555-0000-4000-8000-000000000001";
const POLICY_A: string = "11522555-0000-4000-8000-0000000000a1";
const POLICY_B: string = "11522555-0000-4000-8000-0000000000a2";
const STATUS_ID: string = "11522555-0000-4000-8000-0000000000b1";

const WARSAW: string = "Europe/Warsaw";
const NEW_YORK: string = "America/New_York";
const OSLO: string = "Europe/Oslo";

const STORED_AT: string = "2026-01-01T00:00:00.000Z";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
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

// Monday 09:00 to 17:00 in Warsaw, dated on Wednesday 7 January 2026.
const DATED_WRONG: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T08:00:00.000Z"),
  endTime: dateTime("2026-01-07T16:00:00.000Z"),
};

const ON_ITS_DAYS: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-05T08:00:00.000Z"),
  endTime: dateTime("2026-01-05T16:00:00.000Z"),
};

// Friday 17:00 to Monday 09:00 in Warsaw, its days left out.
const DAYS_LEFT_OUT: JSONObject = {
  startTime: dateTime("2026-01-09T16:00:00.000Z"),
  endTime: dateTime("2026-01-12T08:00:00.000Z"),
};

// Monday 01:00 to 09:00 set in Warsaw: from Sunday 19:00 in New York.
const ANOTHER_ZONE: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-12T00:00:00.000Z"),
  endTime: dateTime("2026-01-12T08:00:00.000Z"),
};

// Monday 08:00 to 18:00 in Oslo, dated on Wednesday 7 January 2026.
const CRITERIA_DATED_WRONG: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T07:00:00.000Z"),
  endTime: dateTime("2026-01-07T17:00:00.000Z"),
};

interface RuleRow {
  id: string;
  workingHours: JSONObject;
  timezone: string | null;
  deletedAt?: Date;
}

function ruleId(table: number, row: number): string {
  return `11522555-0000-4000-8000-${String(table).padStart(4, "0")}${String(row).padStart(8, "0")}`;
}

// The issue's rule, in every table.
function issueRules(): Array<{ table: RuleTable; row: RuleRow }> {
  return RULE_TABLES.map((table: RuleTable, index: number) => {
    return {
      table: table,
      row: {
        id: ruleId(index + 1, 1),
        workingHours: weekly([DATED_WRONG], "restictionType"),
        timezone: WARSAW,
      },
    };
  });
}

// The other rules, in the alert rules' table.
const OTHER_RULES: Record<string, RuleRow> = {
  daysLeftOut: {
    id: ruleId(9, 2),
    workingHours: weekly([DAYS_LEFT_OUT]),
    timezone: WARSAW,
  },
  anotherZone: {
    id: ruleId(9, 3),
    workingHours: weekly([ANOTHER_ZONE]),
    timezone: NEW_YORK,
  },
  noZone: {
    id: ruleId(9, 4),
    workingHours: weekly([DATED_WRONG]),
    timezone: null,
  },
  onItsDays: {
    id: ruleId(9, 5),
    workingHours: weekly([ON_ITS_DAYS]),
    timezone: WARSAW,
  },
  daily: {
    id: ruleId(9, 6),
    workingHours: {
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
    timezone: WARSAW,
  },
  deleted: {
    id: ruleId(9, 7),
    workingHours: weekly([DATED_WRONG]),
    timezone: WARSAW,
    deletedAt: new Date("2026-11-01T00:00:00.000Z"),
  },
};

function criteria(data: {
  id: string;
  name: string;
  windows: Array<JSONObject>;
  zone: string;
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
      activeHours: weekly(data.windows),
      activeHoursTimezone: data.zone,
    },
  };
}

function steps(instance: JSONObject): JSONObject {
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
              value: { monitorCriteriaInstanceArray: [instance] },
            },
          },
        },
      ],
      defaultMonitorStatusId: { _type: "ObjectID", value: STATUS_ID },
    },
  };
}

const MONITORS: Record<string, { id: string; monitorSteps: JSONObject }> = {
  datedWrong: {
    id: ruleId(20, 1),
    monitorSteps: steps(
      criteria({
        id: "office-hours",
        name: "Unstable in office hours",
        windows: [CRITERIA_DATED_WRONG],
        zone: OSLO,
      }),
    ),
  },
  anotherZone: {
    id: ruleId(20, 2),
    monitorSteps: steps(
      criteria({
        id: "early-mondays",
        name: "Early Mondays",
        windows: [ANOTHER_ZONE],
        zone: NEW_YORK,
      }),
    ),
  },
  onItsDays: {
    id: ruleId(20, 3),
    monitorSteps: steps(
      criteria({
        id: "mondays",
        name: "Mondays",
        windows: [ON_ITS_DAYS],
        zone: WARSAW,
      }),
    ),
  },
};

const TEMPLATE_ID: string = ruleId(30, 1);

describePostgres(
  "on-call rules' working hours and monitor criteria's active hours stored on other days than they name (Postgres)",
  () => {
    const schema: string = `working_hours_days_${ObjectID.generate()
      .toString()
      .replace(DASHES, "")}`;

    let database: DataSource;
    let policyFeed: Array<{ policy: string; markdown: string }>;
    let monitorFeed: Array<{ monitor: string; markdown: string }>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["WORKING_HOURS_DAYS_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["WORKING_HOURS_DAYS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["WORKING_HOURS_DAYS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema}` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
      for (const table of [
        ...RULE_TABLES.map((rules: RuleTable): string => {
          return rules.table;
        }),
        ...RULE_TABLES.map((rules: RuleTable): string => {
          return rules.policiesTable;
        }),
        "Monitor",
        "MonitorTemplate",
      ]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }
    }, 120000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      policyFeed = [];
      monitorFeed = [];

      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database as never);

      jest
        .spyOn(OnCallDutyPolicyFeedService, "createOnCallDutyPolicyFeedItem")
        .mockImplementation((async (item: {
          onCallDutyPolicyId: ObjectID;
          feedInfoInMarkdown: string;
        }) => {
          policyFeed.push({
            policy: item.onCallDutyPolicyId.toString(),
            markdown: item.feedInfoInMarkdown,
          });
        }) as never);
      jest
        .spyOn(MonitorFeedService, "createMonitorFeedItem")
        .mockImplementation((async (item: {
          monitorId: ObjectID;
          feedInfoInMarkdown: string;
        }) => {
          monitorFeed.push({
            monitor: item.monitorId.toString(),
            markdown: item.feedInfoInMarkdown,
          });
        }) as never);

      for (const table of [
        ...RULE_TABLES.map((rules: RuleTable): string => {
          return rules.table;
        }),
        ...RULE_TABLES.map((rules: RuleTable): string => {
          return rules.policiesTable;
        }),
        "Monitor",
        "MonitorTemplate",
      ]) {
        await database.query(`DELETE FROM "${schema}"."${table}"`);
      }
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    async function insertRule(table: RuleTable, row: RuleRow): Promise<void> {
      await database.query(
        `INSERT INTO "${schema}"."${table.table}" ("_id", "projectId", "name", "whenToPage", "workingHours", "workingHoursTimezone", "version", "updatedAt", "deletedAt") VALUES ($1, $2, $3, 'Working Hours', $4::jsonb, $5, 1, $6, $7)`,
        [
          row.id,
          PROJECT_ID,
          `Rule ${row.id.slice(-4)}`,
          JSON.stringify(row.workingHours),
          row.timezone,
          new Date(STORED_AT),
          row.deletedAt || null,
        ],
      );
    }

    async function insertAll(): Promise<void> {
      for (const issue of issueRules()) {
        await insertRule(issue.table, issue.row);

        for (const policy of [POLICY_A, POLICY_B]) {
          await database.query(
            `INSERT INTO "${schema}"."${issue.table.policiesTable}" ("${issue.table.ruleColumn}", "onCallDutyPolicyId") VALUES ($1, $2)`,
            [issue.row.id, policy],
          );
        }
      }

      for (const row of Object.values(OTHER_RULES)) {
        await insertRule(RULE_TABLES[0]!, row);
        await database.query(
          `INSERT INTO "${schema}"."${RULE_TABLES[0]!.policiesTable}" ("${RULE_TABLES[0]!.ruleColumn}", "onCallDutyPolicyId") VALUES ($1, $2)`,
          [row.id, POLICY_A],
        );
      }

      let slug: number = 0;

      for (const monitor of Object.values(MONITORS)) {
        await database.query(
          `INSERT INTO "${schema}"."Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version", "updatedAt") VALUES ($1, $2, $3, $4, 'Ping', $5, $6::jsonb, 1, $7)`,
          [
            monitor.id,
            PROJECT_ID,
            `Monitor ${++slug}`,
            `monitor-${slug}`,
            STATUS_ID,
            JSON.stringify(monitor.monitorSteps),
            new Date(STORED_AT),
          ],
        );
      }

      await database.query(
        `INSERT INTO "${schema}"."MonitorTemplate" ("_id", "projectId", "templateName", "templateDescription", "slug", "monitorName", "monitorType", "monitorSteps", "version", "updatedAt") VALUES ($1, $2, 'Office access points', '', 'office-access-points', 'Office access point', 'Ping', $3::jsonb, 1, $4)`,
        [
          TEMPLATE_ID,
          PROJECT_ID,
          JSON.stringify(MONITORS["datedWrong"]!.monitorSteps),
          new Date(STORED_AT),
        ],
      );
    }

    async function ruleRow(table: RuleTable, id: string): Promise<JSONObject> {
      const rows: Array<JSONObject> = await database.query(
        `SELECT "workingHours", "version", "updatedAt" FROM "${schema}"."${table.table}" WHERE "_id" = $1`,
        [id],
      );
      return rows[0]!;
    }

    async function stepsRow(table: string, id: string): Promise<JSONObject> {
      const rows: Array<JSONObject> = await database.query(
        `SELECT "monitorSteps", "version", "updatedAt" FROM "${schema}"."${table}" WHERE "_id" = $1`,
        [id],
      );
      return rows[0]!;
    }

    function windowsOf(hours: unknown): Array<JSONObject> {
      return ((hours as JSONObject)["value"] as JSONObject)[
        "weeklyRestrictionTimes"
      ] as Array<JSONObject>;
    }

    function activeHoursOf(monitorSteps: unknown): JSONObject {
      return (
        (
          (
            (
              (
                ((monitorSteps as JSONObject)["value"] as JSONObject)[
                  "monitorStepsInstanceArray"
                ] as Array<JSONObject>
              )[0]!["value"] as JSONObject
            )["monitorCriteria"] as JSONObject
          )["value"] as JSONObject
        )["monitorCriteriaInstanceArray"] as Array<JSONObject>
      )[0]!["value"] as JSONObject;
    }

    // "Monday 09:00": a stored time on a zone's clock, as the engine reads it.
    function clockOf(value: unknown, zone: string): string {
      const onClock: WindowTimeOnClock = WeeklyWindowDays.readTimeOnClock(
        value,
        zone,
      )!;
      const hours: number = Math.floor(onClock.minuteOfDay / 60);
      const minutes: number = onClock.minuteOfDay % 60;

      return `${onClock.day} ${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`;
    }

    test("REGRESSION #11522: the issue's rules are moved onto Monday in Warsaw - before Wednesday, after Monday - with a new version, and their policies told", async () => {
      await insertAll();

      // Before: on call on the Wednesday its times fall on.
      for (const issue of issueRules()) {
        const before: JSONObject = await ruleRow(issue.table, issue.row.id);
        expect(
          clockOf(windowsOf(before["workingHours"])[0]!["startTime"], WARSAW),
        ).toBe("Wednesday 09:00");
        expect(before["version"]).toBe(1);
      }

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      for (const issue of issueRules()) {
        const after: JSONObject = await ruleRow(issue.table, issue.row.id);
        const window: JSONObject = windowsOf(after["workingHours"])[0]!;

        expect({
          table: issue.table.table,
          start: clockOf(window["startTime"], WARSAW),
          end: clockOf(window["endTime"], WARSAW),
          days: [window["startDay"], window["endDay"]],
          version: after["version"],
          // The type is kept under the spelling it was stored with.
          type: ((after["workingHours"] as JSONObject)["value"] as JSONObject)[
            "restictionType"
          ],
        }).toEqual({
          table: issue.table.table,
          start: "Monday 09:00",
          end: "Monday 17:00",
          days: ["Monday", "Monday"],
          version: 2,
          type: "Weekly",
        });
        expect((after["updatedAt"] as Date).toISOString()).not.toBe(STORED_AT);
      }

      // Each issue rule's two policies, each told once.
      expect(policyFeed).toHaveLength(RULE_TABLES.length * 2);
      expect(
        Array.from(
          new Set(
            policyFeed.map((entry: { policy: string }): string => {
              return entry.policy;
            }),
          ),
        ).sort(),
      ).toEqual([POLICY_A, POLICY_B]);
      for (const table of RULE_TABLES) {
        expect(
          policyFeed.some((entry: { markdown: string }): boolean => {
            return entry.markdown.includes(table.kind);
          }),
        ).toBe(true);
      }
    });

    test("a rule whose days were left out has them filled in, with no new version; the rest are left as they were", async () => {
      await insertAll();

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      const filled: JSONObject = await ruleRow(
        RULE_TABLES[0]!,
        OTHER_RULES["daysLeftOut"]!.id,
      );
      expect(
        windowsOf(filled["workingHours"]).map((window: JSONObject) => {
          return [window["startDay"], window["endDay"]];
        }),
      ).toEqual([["Friday", "Monday"]]);
      expect(filled["version"]).toBe(1);
      expect((filled["updatedAt"] as Date).toISOString()).toBe(STORED_AT);

      for (const name of [
        "anotherZone",
        "noZone",
        "onItsDays",
        "daily",
        "deleted",
      ]) {
        const untouched: JSONObject = await ruleRow(
          RULE_TABLES[0]!,
          OTHER_RULES[name]!.id,
        );
        expect({ name, hours: untouched["workingHours"] }).toEqual({
          name,
          hours: OTHER_RULES[name]!.workingHours,
        });
        expect(untouched["version"]).toBe(1);
      }

      // Only the issue rules' policies were told: no other rule moved.
      expect(policyFeed).toHaveLength(RULE_TABLES.length * 2);
    });

    test("a monitor dated wrong is moved onto Monday in Oslo and says so on its feed; the others are left; the template is moved and posts nothing", async () => {
      await insertAll();

      const before: JSONObject = await stepsRow(
        "Monitor",
        MONITORS["datedWrong"]!.id,
      );
      expect(
        clockOf(
          windowsOf(activeHoursOf(before["monitorSteps"])["activeHours"])[0]![
            "startTime"
          ],
          OSLO,
        ),
      ).toBe("Wednesday 08:00");

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      for (const [table, id] of [
        ["Monitor", MONITORS["datedWrong"]!.id],
        ["MonitorTemplate", TEMPLATE_ID],
      ] as Array<[string, string]>) {
        const after: JSONObject = await stepsRow(table, id);
        const window: JSONObject = windowsOf(
          activeHoursOf(after["monitorSteps"])["activeHours"],
        )[0]!;

        expect({
          table,
          start: clockOf(window["startTime"], OSLO),
          end: clockOf(window["endTime"], OSLO),
          version: after["version"],
        }).toEqual({
          table,
          start: "Monday 08:00",
          end: "Monday 18:00",
          version: 2,
        });

        // Everything but the moved window is as it was stored.
        const expected: JSONObject = JSON.parse(
          JSON.stringify(MONITORS["datedWrong"]!.monitorSteps),
        ) as JSONObject;
        activeHoursOf(expected)["activeHours"] = activeHoursOf(
          after["monitorSteps"],
        )["activeHours"];
        expect(after["monitorSteps"]).toEqual(expected);
      }

      for (const name of ["anotherZone", "onItsDays"]) {
        const untouched: JSONObject = await stepsRow(
          "Monitor",
          MONITORS[name]!.id,
        );
        expect({ name, steps: untouched["monitorSteps"] }).toEqual({
          name,
          steps: MONITORS[name]!.monitorSteps,
        });
        expect(untouched["version"]).toBe(1);
      }

      expect(
        monitorFeed.map((entry: { monitor: string }): string => {
          return entry.monitor;
        }),
      ).toEqual([MONITORS["datedWrong"]!.id]);
      expect(monitorFeed[0]!.markdown).toContain("Unstable in office hours");
    });

    test("a rule saved between the read and the write keeps the save, and its policies are not told", async () => {
      const issue: { table: RuleTable; row: RuleRow } = issueRules()[0]!;
      await insertRule(issue.table, issue.row);
      await database.query(
        `INSERT INTO "${schema}"."${issue.table.policiesTable}" ("${issue.table.ruleColumn}", "onCallDutyPolicyId") VALUES ($1, $2)`,
        [issue.row.id, POLICY_A],
      );

      const saved: JSONObject = weekly([ON_ITS_DAYS]);

      const query: (
        sql: string,
        parameters?: Array<unknown>,
      ) => Promise<unknown> = database.manager.query.bind(database.manager);
      jest.spyOn(database.manager, "query").mockImplementation((async (
        sql: string,
        parameters?: Array<unknown>,
      ) => {
        if (sql.startsWith(`UPDATE "${issue.table.table}"`)) {
          await query(
            `UPDATE "${schema}"."${issue.table.table}" SET "workingHours" = $2::jsonb, "version" = 5 WHERE "_id" = $1`,
            [issue.row.id, JSON.stringify(saved)],
          );
        }
        return await query(sql, parameters);
      }) as never);

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      const kept: JSONObject = await ruleRow(issue.table, issue.row.id);
      expect(kept["workingHours"]).toEqual(saved);
      expect(kept["version"]).toBe(5);
      expect(policyFeed).toEqual([]);
    });

    test("a second run writes nothing, and tells nobody", async () => {
      await insertAll();
      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      const read: () => Promise<Array<JSONObject>> = async (): Promise<
        Array<JSONObject>
      > => {
        const rows: Array<JSONObject> = [];

        for (const table of RULE_TABLES) {
          rows.push(
            ...((await database.query(
              `SELECT "_id", "workingHours", "version", "updatedAt" FROM "${schema}"."${table.table}" ORDER BY "_id"`,
            )) as Array<JSONObject>),
          );
        }

        for (const table of ["Monitor", "MonitorTemplate"]) {
          rows.push(
            ...((await database.query(
              `SELECT "_id", "monitorSteps", "version", "updatedAt" FROM "${schema}"."${table}" ORDER BY "_id"`,
            )) as Array<JSONObject>),
          );
        }

        return rows;
      };

      const before: Array<JSONObject> = await read();
      policyFeed = [];
      monitorFeed = [];

      await new MoveWorkingAndActiveHoursOntoTheirDays().migrate();

      expect(await read()).toEqual(before);
      expect(policyFeed).toEqual([]);
      expect(monitorFeed).toEqual([]);
    });
  },
);
