import moment from "moment-timezone";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyEscalationRuleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleService";
import OnCallDutyPolicyExecutionLogService from "../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyScheduleService from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallDutyPolicyTimeLogService from "../../../Server/Services/OnCallDutyPolicyTimeLogService";
import UserNotificationSettingService from "../../../Server/Services/UserNotificationSettingService";
import UserService from "../../../Server/Services/UserService";
import logger from "../../../Server/Utils/Logger";
import EscalationRuleReach, {
  PolicyReachOfPerson,
} from "../../../Server/Utils/OnCall/EscalationRuleReach";
import OnCallHandoffPosts from "../../../Server/Utils/OnCall/OnCallHandoffPosts";
import OnCallPolicyOffHours, {
  OnCallPolicyScheduleOffHours,
} from "../../../Server/Utils/OnCall/OnCallPolicyOffHours";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import OnCallPolicyRunMessage from "../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessage";
import WorkspaceUserGroupSync from "../../../Server/Utils/Workspace/UserGroups/WorkspaceUserGroupSync";
import Entities from "../../../Models/DatabaseModels/Index";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import URL from "../../../Types/API/URL";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { getOnCallPolicyRunWaitingMessage } from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Timezone from "../../../Types/Timezone";
import UserNotificationEventType from "../../../Types/UserNotification/UserNotificationEventType";
import { DataSource } from "typeorm";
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
 * AN OFFICE-HOURS SCHEDULE, STORED, ON A MIGRATED POSTGRES (#12654).
 *
 * The reporter's schedule: one layer active Monday to Friday, 08:00 to 16:00
 * in Europe/Copenhagen, weekly turns of Alice and Bob, off on a holiday
 * calendar with Christmas Eve and Christmas Day. Read through the real
 * snapshot of the schedule's layers and holidays, resolved by the real
 * engine and roster, and written to the schedule's real row:
 *
 *   - a schedule is stored covering around the clock: the setting is off
 *     for every schedule there is, and nobody on call on a Saturday is a
 *     gap - the roster stores no off hours;
 *   - turned on through the schedule service, the roster is worked out again
 *     at once, and stores Saturday as off hours until Monday 08:00; an
 *     evening until the next morning, Christmas until the Monday after it,
 *     and a weekend the clocks go forward in until 08:00 summer time;
 *   - in the on-call hours somebody is on call, and no off hours are stored;
 *   - turned off again, the stored off hours are cleared at once;
 *   - a page to the policy that pages the schedule, raised on Saturday
 *     night, finds the schedule's hours begin Monday 08:00, waits stored as
 *     Waiting until then with its place in the levels cleared, and its
 *     first level pages at 08:00; a run that ended meanwhile is left alone.
 *
 * The tables are copies of the migrated ones in a schema of the test's own
 * (search_path holds only it), dropped afterwards. The sends, the levels'
 * paging and the record's feed are stood in for: what they decide has
 * suites of their own (OnCallOffHoursHold, OnCallRosterOffHours).
 *
 * Opt in with RUN_POSTGRES_ON_CALL_ROSTER_TESTS=true, against a database the
 * registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_ON_CALL_ROSTER_TESTS=true \
 *   ON_CALL_ROSTER_TEST_DATABASE_HOST=127.0.0.1 \
 *   ON_CALL_ROSTER_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/OnCallScheduleOnCallHoursPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_ON_CALL_ROSTER_TESTS"] === "true"
    ? describe
    : describe.skip;

const COPENHAGEN: string = "Europe/Copenhagen";
const DASHES: RegExp = /-/g;

const TABLES: Array<string> = [
  "User",
  "OnCallDutyPolicySchedule",
  "OnCallDutyPolicyScheduleLayer",
  "OnCallDutyPolicyScheduleLayerUser",
  "OnCallDutyPolicyUserOverride",
  "Holiday",
  "OnCallDutyPolicyEscalationRuleSchedule",
  "OnCallDutyPolicyExecutionLog",
];

const PROJECT_ID: string = "12654000-0000-4000-8000-000000000001";
const SCHEDULE_ID: string = "12654000-0000-4000-8000-000000000002";
const LAYER_ID: string = "12654000-0000-4000-8000-000000000003";
const CALENDAR_ID: string = "12654000-0000-4000-8000-000000000004";
const POLICY_ID: string = "12654000-0000-4000-8000-000000000005";
const RULE_ID: string = "12654000-0000-4000-8000-000000000006";
const ALERT_ID: string = "12654000-0000-4000-8000-000000000007";
const ALICE: string = "12654000-0000-4000-8000-0000000000a1";
const BOB: string = "12654000-0000-4000-8000-0000000000b1";

// An instant that is `wallClock` ("YYYY-MM-DD HH:mm") in Copenhagen.
function inCopenhagen(wallClock: string): Date {
  return moment.tz(wallClock, COPENHAGEN).toDate();
}

function wallClock(date: Date | null | undefined): string | null {
  return date
    ? moment.tz(date, COPENHAGEN).locale("en").format("ddd, MMM D, YYYY, HH:mm")
    : null;
}

// Monday to Friday, 08:00 to 16:00 on Copenhagen's clock, as stored.
const OFFICE_HOURS: JSONObject = WorkingHours.fromSimpleHours({
  days: [0, 1, 2, 3, 4],
  from: "08:00",
  to: "16:00",
  timezone: COPENHAGEN,
}).toJSON();

const WEEKLY: JSONObject = {
  _type: ObjectType.Recurring,
  value: {
    intervalType: "Week",
    intervalCount: { _type: ObjectType.PositiveNumber, value: 1 },
  },
};

describePostgres("an office-hours schedule on a migrated Postgres", () => {
  const schema: string = `on_call_hours_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;

  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["ON_CALL_ROSTER_TEST_DATABASE_HOST"] || "localhost",
      port: Number(process.env["ON_CALL_ROSTER_TEST_DATABASE_PORT"] || "5400"),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["ON_CALL_ROSTER_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema}` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    for (const table of TABLES) {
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
    for (const table of [...TABLES].reverse()) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }

    for (const [id, name] of [
      [ALICE, "alice"],
      [BOB, "bob"],
    ] as Array<[string, string]>) {
      await database.query(
        `INSERT INTO "${schema}"."User" ("_id", "email", "slug", "name", "version") VALUES ($1, $2, $3, $4, 1)`,
        [id, `${name}@example.com`, name, name],
      );
    }

    // Written as a schedule written before #12654 is: the setting left out.
    await database.query(
      `INSERT INTO "${schema}"."OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version") VALUES ($1, $2, 'Office hours', 'office-hours', $3, 1)`,
      [SCHEDULE_ID, PROJECT_ID, COPENHAGEN],
    );

    await database.query(
      `INSERT INTO "${schema}"."OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "holidayCalendarId", "version") VALUES ($1, $2, $3, 'Office', 1, $4, $5, $6::jsonb, $7::jsonb, $8, 1)`,
      [
        LAYER_ID,
        PROJECT_ID,
        SCHEDULE_ID,
        inCopenhagen("2026-11-02 08:00"),
        inCopenhagen("2026-11-09 08:00"),
        JSON.stringify(WEEKLY),
        JSON.stringify(OFFICE_HOURS),
        CALENDAR_ID,
      ],
    );

    for (const [userId, order] of [
      [ALICE, 1],
      [BOB, 2],
    ] as Array<[string, number]>) {
      await database.query(
        `INSERT INTO "${schema}"."OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "order", "userId", "version") VALUES ($1, $2, $3, $4, $5, $6, 1)`,
        [
          ObjectID.generate().toString(),
          PROJECT_ID,
          SCHEDULE_ID,
          LAYER_ID,
          order,
          userId,
        ],
      );
    }

    for (const [name, day] of [
      ["Christmas Eve", "2026-12-24"],
      ["Christmas Day", "2026-12-25"],
    ] as Array<[string, string]>) {
      await database.query(
        `INSERT INTO "${schema}"."Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "version") VALUES ($1, $2, $3, $4, $5, $5, 1)`,
        [ObjectID.generate().toString(), PROJECT_ID, CALENDAR_ID, name, day],
      );
    }

    // The policy's first level pages the schedule's on-call person.
    await database.query(
      `INSERT INTO "${schema}"."OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "version") VALUES ($1, $2, $3, $4, $5, 1)`,
      [
        ObjectID.generate().toString(),
        PROJECT_ID,
        POLICY_ID,
        RULE_ID,
        SCHEDULE_ID,
      ],
    );

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(database as never);

    jest.useFakeTimers({
      doNotFake: [
        "nextTick",
        "setImmediate",
        "setTimeout",
        "setInterval",
        "clearTimeout",
        "clearInterval",
        "queueMicrotask",
      ],
    });

    jest.spyOn(Semaphore, "lock").mockRejectedValue(new Error("no Redis here"));
    jest
      .spyOn(WorkspaceUserGroupSync, "requestSyncForSchedules")
      .mockResolvedValue(undefined as never);
    for (const method of [
      "recordCreate",
      "recordUpdate",
      "recordDelete",
    ] as const) {
      jest.spyOn(AuditLogService, method).mockResolvedValue(undefined as never);
    }
    jest
      .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(ProjectMembership, "getMemberUserIds")
      .mockImplementation((async (data: { userIds: Array<ObjectID> }) => {
        return new Set<string>(
          data.userIds.map((userId: ObjectID): string => {
            return userId.toString().toLowerCase();
          }),
        );
      }) as never);
    jest
      .spyOn(EscalationRuleReach, "readPolicyPathsOfPerson")
      .mockResolvedValue(new Map() as PolicyReachOfPerson);
    jest
      .spyOn(UserService, "getTimezoneForUser")
      .mockResolvedValue(Timezone.EuropeCopenhagen);
    jest.spyOn(UserService, "getTimeReaderForUser").mockResolvedValue({
      timezone: Timezone.EuropeCopenhagen,
      clockFormat: null,
    });
    jest
      .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
      .mockResolvedValue(URL.fromString("https://oneuptime.test/policy"));
    jest
      .spyOn(UserNotificationSettingService, "sendUserNotification")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallDutyPolicyTimeLogService, "startTimeLogForUser")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallDutyPolicyTimeLogService, "endTimeLogForUser")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(OnCallHandoffPosts, "post")
      .mockResolvedValue(undefined as never);
    jest.spyOn(OnCallPolicyRunMessage, "refresh").mockReturnValue(undefined);
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  /*
   * Who the roster tells of the schedule's shifts: nobody here, so a
   * refresh writes the roster alone. The page below reads the policy's
   * schedules from the table itself.
   */
  function tellNobodyOfShifts(): void {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue([] as never);
  }

  // The schedule's setting and roster, as stored.
  async function storedSchedule(): Promise<JSONObject> {
    const rows: Array<JSONObject> = await database.query(
      `SELECT "coversOnlyActiveHours", "rosterOffHoursUntil", "currentUserIdOnRoster", "rosterNextStartAt" FROM "${schema}"."OnCallDutyPolicySchedule" WHERE "_id" = $1`,
      [SCHEDULE_ID],
    );
    return rows[0]!;
  }

  async function offHoursUntil(): Promise<string | null> {
    return wallClock(
      (await storedSchedule())["rosterOffHoursUntil"] as Date | null,
    );
  }

  async function refreshAt(now: Date): Promise<void> {
    jest.setSystemTime(now);
    await OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule(
      new ObjectID(SCHEDULE_ID),
    );
  }

  async function setCoversOnlyActiveHours(isOn: boolean): Promise<void> {
    await OnCallDutyPolicyScheduleService.updateOneById({
      id: new ObjectID(SCHEDULE_ID),
      data: { coversOnlyActiveHours: isOn },
      props: { isRoot: true },
    });
  }

  describe("the roster", () => {
    beforeEach(() => {
      tellNobodyOfShifts();
    });

    test("a schedule is stored covering around the clock, and nobody on call on Saturday is a gap", async () => {
      await refreshAt(inCopenhagen("2026-12-05 12:00"));

      const stored: JSONObject = await storedSchedule();

      expect(stored["coversOnlyActiveHours"]).toBe(false);
      expect(stored["currentUserIdOnRoster"]).toBeNull();
      expect(stored["rosterOffHoursUntil"]).toBeNull();
      expect(wallClock(stored["rosterNextStartAt"] as Date)).toBe(
        "Mon, Dec 7, 2026, 08:00",
      );
    });

    test("REGRESSION #12654: turned on, Saturday is off hours until Monday 08:00, stored at once", async () => {
      await refreshAt(inCopenhagen("2026-12-05 12:00"));
      expect(await offHoursUntil()).toBeNull();

      await setCoversOnlyActiveHours(true);

      const stored: JSONObject = await storedSchedule();

      expect(stored["coversOnlyActiveHours"]).toBe(true);
      expect(stored["currentUserIdOnRoster"]).toBeNull();
      expect(await offHoursUntil()).toBe("Mon, Dec 7, 2026, 08:00");
    });

    test("in the on-call hours somebody is on call, and no off hours are stored", async () => {
      await setCoversOnlyActiveHours(true);
      await refreshAt(inCopenhagen("2026-12-07 09:00"));

      const stored: JSONObject = await storedSchedule();

      expect([ALICE, BOB]).toContain(String(stored["currentUserIdOnRoster"]));
      expect(stored["rosterOffHoursUntil"]).toBeNull();
    });

    test("an evening is off hours until the next morning", async () => {
      await setCoversOnlyActiveHours(true);
      await refreshAt(inCopenhagen("2026-12-07 16:30"));

      expect((await storedSchedule())["currentUserIdOnRoster"]).toBeNull();
      expect(await offHoursUntil()).toBe("Tue, Dec 8, 2026, 08:00");
    });

    test("the layer's holidays are off hours: Christmas Eve until the Monday after Christmas", async () => {
      await setCoversOnlyActiveHours(true);
      await refreshAt(inCopenhagen("2026-12-24 10:00"));

      expect((await storedSchedule())["currentUserIdOnRoster"]).toBeNull();
      expect(await offHoursUntil()).toBe("Mon, Dec 28, 2026, 08:00");
    });

    test("a weekend the clocks go forward in ends at 08:00 summer time", async () => {
      await setCoversOnlyActiveHours(true);
      await refreshAt(inCopenhagen("2027-03-26 17:00"));

      const until: Date = (await storedSchedule())[
        "rosterOffHoursUntil"
      ] as Date;

      expect(wallClock(until)).toBe("Mon, Mar 29, 2027, 08:00");
      // Copenhagen is two hours ahead of UTC from that Sunday.
      expect(until.toISOString()).toBe("2027-03-29T06:00:00.000Z");
    });

    test("turned off again, the stored off hours are cleared at once", async () => {
      jest.setSystemTime(inCopenhagen("2026-12-05 12:00"));
      await setCoversOnlyActiveHours(true);
      expect(await offHoursUntil()).toBe("Mon, Dec 7, 2026, 08:00");

      await setCoversOnlyActiveHours(false);

      const stored: JSONObject = await storedSchedule();

      expect(stored["coversOnlyActiveHours"]).toBe(false);
      expect(stored["rosterOffHoursUntil"]).toBeNull();
    });
  });

  describe("a page raised in the off hours", () => {
    const RUN_ID: string = "12654000-0000-4000-8000-000000000010";
    const SATURDAY_NIGHT: Date = inCopenhagen("2026-12-05 22:00");
    const MONDAY_MORNING: Date = inCopenhagen("2026-12-07 08:00");

    let feed: Array<string>;
    let paged: Array<JSONObject>;

    beforeEach(async () => {
      feed = [];
      paged = [];

      await database.query(
        `UPDATE "${schema}"."OnCallDutyPolicySchedule" SET "coversOnlyActiveHours" = true WHERE "_id" = $1`,
        [SCHEDULE_ID],
      );

      // A run that went through its level and reached nobody.
      await database.query(
        `INSERT INTO "${schema}"."OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "triggeredByAlertId", "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes", "version") VALUES ($1, $2, $3, $4, $5, 'Executing escalation rules', $6, $7, 1, $8, 30, 1)`,
        [
          RUN_ID,
          PROJECT_ID,
          POLICY_ID,
          ALERT_ID,
          OnCallDutyPolicyStatus.Executing,
          UserNotificationEventType.AlertCreated,
          RULE_ID,
          SATURDAY_NIGHT,
        ],
      );

      jest
        .spyOn(
          OnCallDutyPolicyExecutionLogService as unknown as {
            getPolicyLink: () => Promise<string>;
          },
          "getPolicyLink",
        )
        .mockResolvedValue("[Payments](https://oneuptime.test/policy)");
      jest
        .spyOn(
          OnCallDutyPolicyExecutionLogService as unknown as {
            addToRecordFeed: (data: {
              feedInfoInMarkdown: string;
            }) => Promise<void>;
          },
          "addToRecordFeed",
        )
        .mockImplementation(async (data: { feedInfoInMarkdown: string }) => {
          feed.push(data.feedInfoInMarkdown);
        });

      const firstLevel: OnCallDutyPolicyEscalationRule =
        new OnCallDutyPolicyEscalationRule();
      firstLevel.id = new ObjectID(RULE_ID);
      firstLevel.order = 1;

      jest
        .spyOn(OnCallDutyPolicyEscalationRuleService, "findFirstOfPolicy")
        .mockResolvedValue(firstLevel as never);
      jest
        .spyOn(OnCallDutyPolicyEscalationRuleService, "startRuleExecution")
        .mockImplementation((async (ruleId: ObjectID, options: JSONObject) => {
          paged.push({
            ruleId: ruleId.toString(),
            alertId: String(options["triggeredByAlertId"]),
            eventType: options["userNotificationEventType"] as string,
            at: wallClock(new Date()),
          });
          return { movesOnAtOnce: false };
        }) as never);
    });

    async function storedRun(): Promise<JSONObject> {
      const rows: Array<JSONObject> = await database.query(
        `SELECT "status", "statusMessage", "pagingStartsAt", "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder", "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes" FROM "${schema}"."OnCallDutyPolicyExecutionLog" WHERE "_id" = $1`,
        [RUN_ID],
      );
      return rows[0]!;
    }

    async function readRun(): Promise<OnCallDutyPolicyExecutionLog> {
      const run: OnCallDutyPolicyExecutionLog | null =
        await OnCallDutyPolicyExecutionLogService.findOneById({
          id: new ObjectID(RUN_ID),
          select: {
            _id: true,
            projectId: true,
            onCallDutyPolicyId: true,
            triggeredByAlertId: true,
            status: true,
            pagingStartsAt: true,
            userNotificationEventType: true,
          },
          props: { isRoot: true },
        });
      return run!;
    }

    test("REGRESSION #12654: it waits, stored, until the schedule's on-call hours begin, and its first level pages then", async () => {
      jest.setSystemTime(SATURDAY_NIGHT);

      // The policy's schedule, read from the table: in its off hours.
      const offHours: OnCallPolicyScheduleOffHours | null =
        await OnCallPolicyOffHours.getFirstToBegin({
          projectId: new ObjectID(PROJECT_ID),
          onCallDutyPolicyId: new ObjectID(POLICY_ID),
          at: SATURDAY_NIGHT,
        });

      expect(offHours).not.toBeNull();
      expect(offHours!.scheduleId.toString()).toBe(SCHEDULE_ID);
      expect(offHours!.scheduleName).toBe("Office hours");
      expect(offHours!.timezone).toBe(COPENHAGEN);
      expect(wallClock(offHours!.onCallHoursBeginAt)).toBe(
        "Mon, Dec 7, 2026, 08:00",
      );

      const isHeld: boolean =
        await OnCallDutyPolicyExecutionLogService.holdRunForOnCallHours({
          run: await readRun(),
          pagingStartsAt: offHours!.onCallHoursBeginAt,
          scheduleName: offHours!.scheduleName,
          timezone: offHours!.timezone,
          now: SATURDAY_NIGHT,
        });

      expect(isHeld).toBe(true);

      const waiting: JSONObject = await storedRun();

      expect(waiting["status"]).toBe(OnCallDutyPolicyStatus.Waiting);
      expect(waiting["statusMessage"]).toBe(
        "Waiting for on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
      );
      expect(waiting["statusMessage"]).toBe(
        getOnCallPolicyRunWaitingMessage({
          pagingStartsAt: MONDAY_MORNING,
          timezone: COPENHAGEN,
          now: SATURDAY_NIGHT,
          isWaitingForWorkingHours: false,
          isWaitingForOnCallHours: true,
        }),
      );
      expect((waiting["pagingStartsAt"] as Date).toISOString()).toBe(
        MONDAY_MORNING.toISOString(),
      );
      // It starts again from its first level, as a run that waited from the start does.
      expect(waiting["lastExecutedEscalationRuleId"]).toBeNull();
      expect(waiting["lastExecutedEscalationRuleOrder"]).toBeNull();
      expect(waiting["lastEscalationRuleExecutedAt"]).toBeNull();
      expect(waiting["executeNextEscalationRuleInMinutes"]).toBe(0);

      // The alert's feed says it waits, for which schedule, until when.
      expect(feed).toHaveLength(1);
      expect(feed[0]).toContain("Office hours");
      expect(feed[0]).toContain(
        "Waiting for on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
      );

      // Nobody is paged while it waits.
      expect(paged).toEqual([]);

      jest.setSystemTime(MONDAY_MORNING);

      const isStarted: boolean =
        await OnCallDutyPolicyExecutionLogService.startWaitingRun({
          run: await readRun(),
          now: MONDAY_MORNING,
        });

      expect(isStarted).toBe(true);
      expect(paged).toEqual([
        {
          ruleId: RULE_ID,
          alertId: ALERT_ID,
          eventType: UserNotificationEventType.AlertCreated,
          at: "Mon, Dec 7, 2026, 08:00",
        },
      ]);
      expect((await storedRun())["status"]).toBe(
        OnCallDutyPolicyStatus.Executing,
      );
    });

    test("a run that ended meanwhile - its alert acknowledged - is left as it is", async () => {
      await database.query(
        `UPDATE "${schema}"."OnCallDutyPolicyExecutionLog" SET "status" = $2, "statusMessage" = 'Acknowledged' WHERE "_id" = $1`,
        [RUN_ID, OnCallDutyPolicyStatus.Completed],
      );

      jest.setSystemTime(SATURDAY_NIGHT);

      const isHeld: boolean =
        await OnCallDutyPolicyExecutionLogService.holdRunForOnCallHours({
          run: await readRun(),
          pagingStartsAt: MONDAY_MORNING,
          scheduleName: "Office hours",
          timezone: COPENHAGEN,
          now: SATURDAY_NIGHT,
        });

      expect(isHeld).toBe(false);

      const stored: JSONObject = await storedRun();

      expect(stored["status"]).toBe(OnCallDutyPolicyStatus.Completed);
      expect(stored["statusMessage"]).toBe("Acknowledged");
      expect(stored["pagingStartsAt"]).toBeNull();
      expect(String(stored["lastExecutedEscalationRuleId"])).toBe(RULE_ID);
      expect(feed).toEqual([]);
    });

    test("a schedule that covers around the clock has no off hours to wait for", async () => {
      await database.query(
        `UPDATE "${schema}"."OnCallDutyPolicySchedule" SET "coversOnlyActiveHours" = false WHERE "_id" = $1`,
        [SCHEDULE_ID],
      );

      jest.setSystemTime(SATURDAY_NIGHT);

      expect(
        await OnCallPolicyOffHours.getFirstToBegin({
          projectId: new ObjectID(PROJECT_ID),
          onCallDutyPolicyId: new ObjectID(POLICY_ID),
          at: SATURDAY_NIGHT,
        }),
      ).toBeNull();
    });
  });
});
