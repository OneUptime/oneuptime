import Entities from "../../../Models/DatabaseModels/Index";
import Holiday from "../../../Models/DatabaseModels/Holiday";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import HolidayCalendarService from "../../../Server/Services/HolidayCalendarService";
import HolidayService from "../../../Server/Services/HolidayService";
import OnCallDutyPolicyScheduleService, {
  CurrentOnCallInSchedule,
} from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import logger from "../../../Server/Utils/Logger";
import HolidayCalendarRefresher, {
  DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS,
  HolidayCalendarReadOutcome,
} from "../../../Server/Utils/OnCall/HolidayCalendarRefresher";
import OnCallRulePagingHoldUtil, {
  OnCallRuleHolidays,
  OnCallRulePagingHold,
} from "../../../Server/Utils/OnCall/OnCallRulePagingHold";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import {
  DANISH_HOLIDAYS,
  DANISH_HOLIDAYS_CALENDAR,
  HOLIDAYS_READ_AT,
} from "../Utils/OnCall/HolidayCalendarFixtures";
import moment from "moment-timezone";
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
 * HOLIDAY CALENDARS ON A MIGRATED POSTGRES (#12639).
 *
 * A team on call Monday to Friday, 08:00 to 16:00 in Copenhagen, in weekly
 * turns, whose layer is off on the holidays of a Danish holiday calendar:
 *
 *   - the migrated keys: a calendar's holidays go with it, and the layers
 *     and on-call rules off on it are left on every day when it is deleted;
 *   - a read of the calendar's link (the real .ics parsing, from a fixture,
 *     never a real feed) writes its holidays, through the multi-row INSERT
 *     from parallel arrays, and the schedules off on it are worked out
 *     again; a second read replaces only the link's holidays;
 *   - who is on call, read the way a page is routed (the schedule's layers
 *     through the real snapshot, the holidays through the ordinary CRUD
 *     read): nobody on Christmas Day, with no override at all - whoever
 *     joins the layer included - and the roster hands over from Wednesday
 *     23 December to Monday 28 December;
 *   - a working-hours rule off on the same holidays holds a page raised at
 *     17:00 on Thursday 24 December until 08:00 on Monday 28 December;
 *   - the Dashboard's read of a year of holidays compares their days as
 *     text, which is their order.
 *
 * The tables are copies of the migrated ones in a schema of the test's own
 * (search_path holds only it), with the keys between them recreated there
 * as the migrations declare them, dropped afterwards.
 *
 * Opt in with RUN_POSTGRES_HOLIDAY_CALENDAR_TESTS=true, against a database
 * the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_HOLIDAY_CALENDAR_TESTS=true \
 *   HOLIDAY_CALENDAR_TEST_DATABASE_HOST=127.0.0.1 \
 *   HOLIDAY_CALENDAR_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/HolidayCalendarPostgres.test.ts
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_HOLIDAY_CALENDAR_TESTS"] === "true"
    ? describe
    : describe.skip;

const COPENHAGEN: string = "Europe/Copenhagen";
const DASHES: RegExp = /-/g;

// Project: empty, for the related ids a delete's audit entry reads.
const TABLES: Array<string> = [
  "Project",
  "User",
  "OnCallDutyPolicySchedule",
  "HolidayCalendar",
  "Holiday",
  "OnCallDutyPolicyScheduleLayer",
  "OnCallDutyPolicyScheduleLayerUser",
  "OnCallDutyPolicyUserOverride",
];

const PROJECT_ID: string = "12639000-0000-4000-8000-000000000001";
const SCHEDULE_ID: string = "12639000-0000-4000-8000-000000000002";
const LAYER_ID: string = "12639000-0000-4000-8000-000000000003";
const DENMARK: string = "12639000-0000-4000-8000-0000000000d1";
const SWEDEN: string = "12639000-0000-4000-8000-0000000000d2";
const ALICE: string = "12639000-0000-4000-8000-0000000000a1";
const BOB: string = "12639000-0000-4000-8000-0000000000b1";
const CAROL: string = "12639000-0000-4000-8000-0000000000c1";

const NAMES: Record<string, string> = {
  [ALICE]: "alice",
  [BOB]: "bob",
  [CAROL]: "carol",
};

// Plain text: a value that is not OneUptime's ciphertext is read as it is.
const DANISH_LINK: string = "https://holidays.example.test/denmark.ics";

// An instant that is `wallClock` ("YYYY-MM-DD HH:mm") in Copenhagen.
function inCopenhagen(wallClock: string): Date {
  return moment.tz(wallClock, "YYYY-MM-DD HH:mm", COPENHAGEN).toDate();
}

function onClock(date: Date | null | undefined): string | null {
  return date
    ? moment.tz(date, COPENHAGEN).format("ddd YYYY-MM-DD HH:mm")
    : null;
}

const WEEKLY: JSONObject = {
  _type: ObjectType.Recurring,
  value: {
    intervalType: "Week",
    intervalCount: { _type: ObjectType.PositiveNumber, value: 1 },
  },
};

// Monday to Friday, 08:00 to 16:00 in Copenhagen.
const OFFICE_HOURS: JSONObject = WorkingHours.fromSimpleHours({
  days: [0, 1, 2, 3, 4],
  from: "08:00",
  to: "16:00",
  timezone: COPENHAGEN,
}).toJSON();

describePostgres("holiday calendars on a migrated Postgres", () => {
  const schema: string = `holiday_calendar_${ObjectID.generate()
    .toString()
    .replace(DASHES, "")}`;

  let database: DataSource;
  let toldSchedules: Array<Array<string>>;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["HOLIDAY_CALENDAR_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["HOLIDAY_CALENDAR_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["HOLIDAY_CALENDAR_TEST_DATABASE_NAME"] ||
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

    // The keys the migrations declare between these tables.
    await database.query(
      `ALTER TABLE "${schema}"."Holiday" ADD FOREIGN KEY ("holidayCalendarId") REFERENCES "${schema}"."HolidayCalendar"("_id") ON DELETE CASCADE`,
    );
    await database.query(
      `ALTER TABLE "${schema}"."OnCallDutyPolicyScheduleLayer" ADD FOREIGN KEY ("holidayCalendarId") REFERENCES "${schema}"."HolidayCalendar"("_id") ON DELETE SET NULL`,
    );

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  }, 120000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    toldSchedules = [];

    for (const table of [...TABLES].reverse()) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }

    for (const [id, name] of [
      [ALICE, "alice"],
      [BOB, "bob"],
      [CAROL, "carol"],
    ] as Array<[string, string]>) {
      await database.query(
        `INSERT INTO "User" ("_id", "email", "slug", "name", "version") VALUES ($1, $2, $3, $4, 1)`,
        [id, `${name}@example.com`, name, name],
      );
    }

    await database.query(
      `INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version") VALUES ($1, $2, 'Support', 'support', $3, 1)`,
      [SCHEDULE_ID, PROJECT_ID, COPENHAGEN],
    );

    await database.query(
      `INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "calendarUrl", "calendarHost", "nextReadAt", "version") VALUES ($1, $2, 'Denmark', $3, 'holidays.example.test', $4, 1)`,
      [DENMARK, PROJECT_ID, DANISH_LINK, HOLIDAYS_READ_AT],
    );
    await database.query(
      `INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'Sweden', 1)`,
      [SWEDEN, PROJECT_ID],
    );

    // A Monday: turns are a week each, handed over on Mondays at 08:00.
    await database.query(
      `INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "holidayCalendarId", "version") VALUES ($1, $2, $3, 'Office hours', 1, $4, $5, $6::jsonb, $7::jsonb, $8, 1)`,
      [
        LAYER_ID,
        PROJECT_ID,
        SCHEDULE_ID,
        inCopenhagen("2026-11-02 08:00"),
        inCopenhagen("2026-11-09 08:00"),
        JSON.stringify(WEEKLY),
        JSON.stringify(OFFICE_HOURS),
        DENMARK,
      ],
    );

    for (const [userId, order] of [
      [ALICE, 1],
      [BOB, 2],
    ] as Array<[string, number]>) {
      await addToLayer(userId, order);
    }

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
    jest.setSystemTime(HOLIDAYS_READ_AT);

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

    // Who is told once the holidays change: the schedules, as read from Postgres.
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "tellHolidaysChanged")
      .mockImplementation((async (data: { scheduleIds: Array<ObjectID> }) => {
        toldSchedules.push(
          data.scheduleIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        );
      }) as never);
  });

  afterEach(() => {
    HolidayCalendarRefresher.steps = DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS;
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  async function addToLayer(userId: string, order: number): Promise<void> {
    await database.query(
      `INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "order", "userId", "version") VALUES ($1, $2, $3, $4, $5, $6, 1)`,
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

  // Reads the Danish calendar's link, served from the fixture.
  async function readDanishLink(): Promise<HolidayCalendarReadOutcome> {
    const fetched: Array<string> = [];

    HolidayCalendarRefresher.steps = {
      fetch: async (link: string) => {
        fetched.push(link);
        return { ok: true, body: DANISH_HOLIDAYS_CALENDAR };
      },
      expand: DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS.expand,
    };

    const outcome: HolidayCalendarReadOutcome =
      await HolidayCalendarRefresher.readCalendar(new ObjectID(DENMARK));

    expect(fetched).toEqual([DANISH_LINK]);

    return outcome;
  }

  async function storedHolidays(
    calendarId: string,
    isFromCalendarLink: boolean,
  ): Promise<Array<string>> {
    const rows: Array<{ name: string; startsOn: string; endsOn: string }> =
      await database.query(
        `SELECT "name", "startsOn", "endsOn" FROM "Holiday" WHERE "holidayCalendarId" = $1 AND "isFromCalendarLink" = $2 ORDER BY "startsOn", "name"`,
        [calendarId, isFromCalendarLink],
      );

    return rows.map(
      (row: { name: string; startsOn: string; endsOn: string }): string => {
        return `${row.startsOn}..${row.endsOn} ${row.name}`;
      },
    );
  }

  // Who a page to the schedule reaches at `wallClock` in Copenhagen.
  async function onCallAt(wallClock: string): Promise<string | null> {
    const onCall: CurrentOnCallInSchedule | null =
      await OnCallDutyPolicyScheduleService.getCurrentOnCallInSchedule(
        new ObjectID(SCHEDULE_ID),
        { at: inCopenhagen(wallClock) },
      );

    return onCall ? NAMES[onCall.userId.toString()] || "?" : null;
  }

  test("the migrated keys: a calendar's holidays go with it, and the layers and rules off on it are left on every day", async () => {
    const keys: Array<{
      table: string;
      onDelete: string;
      isValidated: boolean;
    }> = await database.query(
      `SELECT "referencing"."relname" AS "table", "key"."confdeltype" AS "onDelete", "key"."convalidated" AS "isValidated" FROM pg_constraint "key" JOIN pg_class "referencing" ON "referencing"."oid" = "key"."conrelid" JOIN pg_class "referenced" ON "referenced"."oid" = "key"."confrelid" JOIN pg_namespace "namespace" ON "namespace"."oid" = "referenced"."relnamespace" WHERE "key"."contype" = 'f' AND "referenced"."relname" = 'HolidayCalendar' AND "namespace"."nspname" = 'public' ORDER BY "referencing"."relname"`,
    );

    expect(
      keys.map(
        (key: { table: string; onDelete: string; isValidated: boolean }) => {
          return `${key.table} ${key.onDelete === "c" ? "CASCADE" : key.onDelete === "n" ? "SET NULL" : key.onDelete} ${key.isValidated ? "validated" : "NOT VALID"}`;
        },
      ),
    ).toEqual([
      "AlertEpisodeOnCallRule SET NULL validated",
      "AlertOnCallRule SET NULL validated",
      "Holiday CASCADE validated",
      "IncidentEpisodeOnCallRule SET NULL validated",
      "IncidentOnCallRule SET NULL validated",
      "OnCallDutyPolicyScheduleLayer SET NULL validated",
    ]);

    // The layers off on a calendar are found by index, built whole.
    const index: Array<{ isValid: boolean }> = await database.query(
      `SELECT "index"."indisvalid" AS "isValid" FROM pg_index "index" JOIN pg_class "name" ON "name"."oid" = "index"."indexrelid" JOIN pg_namespace "namespace" ON "namespace"."oid" = "name"."relnamespace" WHERE "name"."relname" = 'IDX_8807f069b5cc27c264dd63accf' AND "namespace"."nspname" = 'public'`,
    );

    expect(index).toEqual([{ isValid: true }]);
  });

  test("a read of the link writes its all-day events as holidays, and the schedule off on it is worked out again", async () => {
    const outcome: HolidayCalendarReadOutcome = await readDanishLink();

    expect(outcome).toEqual({ read: true, error: null, changed: true });

    expect(await storedHolidays(DENMARK, true)).toEqual(
      DANISH_HOLIDAYS.map(
        (holiday: { name: string; startsOn: string; endsOn: string }) => {
          return `${holiday.startsOn}..${holiday.endsOn} ${holiday.name}`;
        },
      ),
    );

    const status: Array<{
      lastReadAt: Date;
      nextReadAt: Date;
      lastReadError: string | null;
      contentDigest: string | null;
    }> = await database.query(
      `SELECT "lastReadAt", "nextReadAt", "lastReadError", "contentDigest" FROM "HolidayCalendar" WHERE "_id" = $1`,
      [DENMARK],
    );

    expect(new Date(status[0]!.lastReadAt).toISOString()).toBe(
      HOLIDAYS_READ_AT.toISOString(),
    );
    // Read again a day later.
    expect(new Date(status[0]!.nextReadAt).toISOString()).toBe(
      "2026-12-02T09:00:00.000Z",
    );
    expect(status[0]!.lastReadError).toBeNull();
    expect(status[0]!.contentDigest).toBe(
      HolidayCalendarRefresher.getContentDigest(DANISH_HOLIDAYS),
    );

    // The schedules off on it, found by the layers' calendar.
    expect(toldSchedules).toEqual([[SCHEDULE_ID]]);

    // The same holidays read again: nothing is written, nobody is told.
    expect(await readDanishLink()).toEqual({
      read: true,
      error: null,
      changed: false,
    });
    expect(toldSchedules).toEqual([[SCHEDULE_ID]]);
  });

  test("a read replaces only what the link gave: the holidays typed in, and another calendar's, stay", async () => {
    await database.query(
      `INSERT INTO "Holiday" ("projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "isFromCalendarLink", "version") VALUES ($1, $2, 'Company day', '2027-01-04', '2027-01-04', false, 1)`,
      [PROJECT_ID, DENMARK],
    );

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: new ObjectID(PROJECT_ID),
      calendarId: new ObjectID(SWEDEN),
      holidays: [
        { name: "Juldagen", startsOn: "2026-12-25", endsOn: "2026-12-25" },
      ],
    });

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: new ObjectID(PROJECT_ID),
      calendarId: new ObjectID(DENMARK),
      holidays: DANISH_HOLIDAYS,
    });

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: new ObjectID(PROJECT_ID),
      calendarId: new ObjectID(DENMARK),
      holidays: [
        { name: "Juledag", startsOn: "2026-12-25", endsOn: "2026-12-25" },
        {
          name: "Year-end shutdown",
          startsOn: "2026-12-28",
          endsOn: "2026-12-31",
        },
      ],
    });

    expect(await storedHolidays(DENMARK, true)).toEqual([
      "2026-12-25..2026-12-25 Juledag",
      "2026-12-28..2026-12-31 Year-end shutdown",
    ]);
    expect(await storedHolidays(DENMARK, false)).toEqual([
      "2027-01-04..2027-01-04 Company day",
    ]);
    expect(await storedHolidays(SWEDEN, true)).toEqual([
      "2026-12-25..2026-12-25 Juldagen",
    ]);

    // As the schedules and the rule engines read them: typed in and from the link alike.
    const read: Map<
      string,
      Array<HolidayDates>
    > = await HolidayService.getHolidaysOfCalendars([
      new ObjectID(DENMARK),
      new ObjectID(DENMARK.toUpperCase()),
    ]);

    expect(Array.from(read.keys())).toEqual([DENMARK]);
    expect(
      [...read.get(DENMARK)!]
        .map((holiday: HolidayDates): string => {
          return `${holiday.startsOn}..${holiday.endsOn}`;
        })
        .sort(),
    ).toEqual([
      "2026-12-25..2026-12-25",
      "2026-12-28..2026-12-31",
      "2027-01-04..2027-01-04",
    ]);

    // None left: the link's holidays are gone, those typed in stay.
    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: new ObjectID(PROJECT_ID),
      calendarId: new ObjectID(DENMARK),
      holidays: [],
    });

    expect(await storedHolidays(DENMARK, true)).toEqual([]);
    expect(await storedHolidays(DENMARK, false)).toEqual([
      "2027-01-04..2027-01-04 Company day",
    ]);
  });

  test("REGRESSION #12639: nobody is on call on Christmas Day, with no override at all", async () => {
    await readDanishLink();

    // Bob's week, 21 to 27 December.
    expect(await onCallAt("2026-12-23 10:00")).toBe("bob");
    expect(await onCallAt("2026-12-24 10:00")).toBeNull();
    expect(await onCallAt("2026-12-25 10:00")).toBeNull();
    // Alice's week: on call again on Monday, off on New Year's Eve.
    expect(await onCallAt("2026-12-28 10:00")).toBe("alice");
    expect(await onCallAt("2026-12-31 10:00")).toBeNull();
    // Outside the layer's hours, nobody is, holiday or not.
    expect(await onCallAt("2026-12-23 17:00")).toBeNull();

    // The same layer, off on no calendar: Bob is on call on Christmas Day.
    await database.query(
      `UPDATE "OnCallDutyPolicyScheduleLayer" SET "holidayCalendarId" = NULL WHERE "_id" = $1`,
      [LAYER_ID],
    );

    expect(await onCallAt("2026-12-25 10:00")).toBe("bob");
  });

  test("REGRESSION #12639: whoever joins the layer is off on its holidays at once", async () => {
    await readDanishLink();
    await addToLayer(CAROL, 3);

    // Turns of three: Bob's week is 21 December, Carol's 28 December.
    expect(await onCallAt("2026-12-23 10:00")).toBe("bob");
    expect(await onCallAt("2026-12-25 10:00")).toBeNull();
    expect(await onCallAt("2026-12-28 10:00")).toBe("carol");
    expect(await onCallAt("2026-12-31 10:00")).toBeNull();
    expect(await onCallAt("2027-01-01 10:00")).toBeNull();
    expect(await onCallAt("2027-01-04 10:00")).toBe("alice");
  });

  test("the roster: Bob hands over at 16:00 on Wednesday 23 December, and the next shift is Alice's at 08:00 on Monday 28 December", async () => {
    await readDanishLink();

    jest.setSystemTime(inCopenhagen("2026-12-23 12:00"));

    const roster: {
      currentUserId: ObjectID | null;
      handOffTimeAt: Date | null;
      nextUserId: ObjectID | null;
      nextRosterStartAt: Date | null;
    } =
      await OnCallDutyPolicyScheduleService.getCurrrentUserIdAndHandoffTimeInSchedule(
        new ObjectID(SCHEDULE_ID),
      );

    expect({
      current: roster.currentUserId
        ? NAMES[roster.currentUserId.toString()]
        : null,
      handsOverAt: onClock(roster.handOffTimeAt),
      next: roster.nextUserId ? NAMES[roster.nextUserId.toString()] : null,
      nextStartsAt: onClock(roster.nextRosterStartAt),
    }).toEqual({
      current: "bob",
      handsOverAt: "Wed 2026-12-23 16:00",
      next: "alice",
      nextStartsAt: "Mon 2026-12-28 08:00",
    });
  });

  test("REGRESSION #12639: a working-hours rule off on the same holidays pages what is raised at 17:00 on Thursday 24 December at 08:00 on Monday 28 December", async () => {
    await readDanishLink();

    const rule: {
      whenToPage: OnCallRuleWhenToPage;
      workingHours: ReturnType<typeof WorkingHours.fromSimpleHours>;
      workingHoursTimezone: string;
      workingHoursHolidayCalendarId: ObjectID;
    } = {
      whenToPage: OnCallRuleWhenToPage.WorkingHours,
      workingHours: WorkingHours.fromSimpleHours({
        days: [0, 1, 2, 3, 4],
        from: "08:00",
        to: "16:00",
        timezone: COPENHAGEN,
      }),
      workingHoursTimezone: COPENHAGEN,
      workingHoursHolidayCalendarId: new ObjectID(DENMARK),
    };

    const holidays: OnCallRuleHolidays =
      await HolidayService.getHolidaysOfRules([rule]);

    const hold: OnCallRulePagingHold | null = OnCallRulePagingHoldUtil.getHold(
      rule,
      inCopenhagen("2026-12-24 17:00"),
      undefined,
      holidays,
    );

    expect(onClock(hold?.pagingStartsAt)).toBe("Mon 2026-12-28 08:00");

    // Without the calendar, the next working hours are Friday's.
    const everyDay: OnCallRulePagingHold | null =
      OnCallRulePagingHoldUtil.getHold(
        { ...rule, workingHoursHolidayCalendarId: undefined } as never,
        inCopenhagen("2026-12-24 17:00"),
        undefined,
        holidays,
      );

    expect(onClock(everyDay?.pagingStartsAt)).toBe("Fri 2026-12-25 08:00");
  });

  test("a holiday typed in through the service is kept with its last day, and the schedule off on its calendar is worked out again", async () => {
    await HolidayService.create({
      data: Object.assign(new Holiday(), {
        projectId: new ObjectID(PROJECT_ID),
        holidayCalendarId: new ObjectID(DENMARK),
        name: "  Company day ",
        startsOn: "2027-01-04",
      }),
      props: { isRoot: true },
    });

    expect(await storedHolidays(DENMARK, false)).toEqual([
      "2027-01-04..2027-01-04 Company day",
    ]);
    expect(toldSchedules).toEqual([[SCHEDULE_ID]]);

    // Bob's week; nobody is on call on the company day.
    expect(await onCallAt("2027-01-04 10:00")).toBeNull();
    expect(await onCallAt("2027-01-05 10:00")).toBe("bob");
  });

  test("the Dashboard's read of the holidays still to come compares their days as text, in their order", async () => {
    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: new ObjectID(PROJECT_ID),
      calendarId: new ObjectID(DENMARK),
      holidays: [
        { name: "Old", startsOn: "2025-12-25", endsOn: "2025-12-25" },
        {
          name: "Year-end shutdown",
          startsOn: "2026-12-28",
          endsOn: "2027-01-01",
        },
        ...DANISH_HOLIDAYS,
      ],
    });

    const read: Array<Holiday> = await HolidayService.findBy({
      query: {
        projectId: new ObjectID(PROJECT_ID),
        endsOn: new GreaterThanOrEqual<string>("2026-12-31"),
      },
      select: { name: true, startsOn: true, endsOn: true },
      sort: { startsOn: SortOrder.Ascending },
      skip: 0,
      limit: 100,
      props: { isRoot: true },
    });

    expect(
      read.map((holiday: Holiday): string => {
        return `${holiday.startsOn} ${holiday.name}`;
      }),
    ).toEqual([
      "2026-12-28 Year-end shutdown",
      "2026-12-31 Nytårsaftensdag",
      "2027-01-01 Nytårsdag",
      "2027-03-25 Skærtorsdag",
      "2027-03-26 Langfredag",
      "2027-06-05 Grundlovsdag",
    ]);
  });

  test("a calendar deleted takes its holidays with it, and leaves the layer off on it on every day", async () => {
    await readDanishLink();
    toldSchedules = [];

    expect(await onCallAt("2026-12-25 10:00")).toBeNull();

    await HolidayCalendarService.deleteOneById({
      id: new ObjectID(DENMARK),
      props: { isRoot: true },
    });

    const left: Array<{ count: string }> = await database.query(
      `SELECT count(*) AS "count" FROM "Holiday" WHERE "holidayCalendarId" = $1`,
      [DENMARK],
    );

    expect(Number(left[0]!.count)).toBe(0);

    const layer: Array<{ holidayCalendarId: string | null }> =
      await database.query(
        `SELECT "holidayCalendarId" FROM "OnCallDutyPolicyScheduleLayer" WHERE "_id" = $1`,
        [LAYER_ID],
      );

    expect(layer[0]!.holidayCalendarId).toBeNull();

    // The schedule that was off on it, read before the delete, is worked out again.
    expect(toldSchedules).toEqual([[SCHEDULE_ID]]);
    expect(await onCallAt("2026-12-25 10:00")).toBe("bob");
  });
});
