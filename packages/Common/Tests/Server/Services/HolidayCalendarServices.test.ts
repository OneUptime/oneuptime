import HolidayCalendarService from "../../../Server/Services/HolidayCalendarService";
import HolidayService, {
  DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL,
  INSERT_LINK_HOLIDAYS_SQL,
} from "../../../Server/Services/HolidayService";
import OnCallDutyPolicyScheduleService from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import ProjectReferenceCheck from "../../../Server/Utils/Database/ProjectReferenceCheck";
import logger from "../../../Server/Utils/Logger";
import Holiday from "../../../Models/DatabaseModels/Holiday";
import HolidayCalendar from "../../../Models/DatabaseModels/HolidayCalendar";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import {
  HOLIDAY_CALENDAR_LIMIT_MESSAGE,
  HOLIDAY_CALENDARS_PER_PROJECT,
  HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
  HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE,
  HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE,
  HOLIDAY_NAME_MISSING_MESSAGE,
  HOLIDAY_TOO_LONG_MESSAGE,
  HOLIDAYS_PER_CALENDAR,
  HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE,
  HolidayDates,
} from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import Permission, { UserPermission } from "../../../Types/Permission";
import {
  EXTERNAL_CALENDAR_LINK_PROBLEM_MESSAGES,
  ExternalCalendarLinkProblem,
} from "../../../Types/ScheduledMaintenance/ExternalCalendar";
import UserType from "../../../Types/UserType";
import { getJestSpyOn } from "../../Spy";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * HOLIDAY CALENDARS AND THEIR HOLIDAYS THROUGH THE WRITE PIPELINE (#12639):
 * the hooks, the permission checks and the success hooks of
 * HolidayCalendarService and HolidayService, as an on-call member, over
 * in-memory tables.
 *
 *   - a calendar's link is checked and stored the way it is read, never
 *     read back, with its host readable, and read at the Workers' next run;
 *     changing it forgets what the old one gave, and removing it forgets
 *     its holidays and its reads;
 *   - a holiday's days are checked - a date, its last no earlier than its
 *     first, at most a year - and a holiday of one day may leave its last
 *     day out;
 *   - the holidays a link gave are the Workers': no member changes or
 *     deletes one;
 *   - every change of a calendar's holidays reaches the schedules off on it.
 *
 * Their own SQL runs against Postgres in HolidayCalendarPostgres.test.ts.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "62000000-0000-4000-8000-000000000001",
);
const CALENDAR_ID: string = "62000000-0000-4000-8000-000000000002";
const HOLIDAY_ID: string = "62000000-0000-4000-8000-000000000003";
const LINK_HOLIDAY_ID: string = "62000000-0000-4000-8000-000000000004";
const SCHEDULE_ID: ObjectID = new ObjectID(
  "62000000-0000-4000-8000-000000000005",
);

const SECRET_LINK: string =
  "webcal://calendar.example.com/private-5d1e/da.danish%23holiday/basic.ics";

function member(
  permissions: Array<Permission> = [Permission.OnCallMember],
): DatabaseCommonInteractionProps {
  return {
    ...ON_HIGHEST_PLAN,
    tenantId: PROJECT_ID,
    userId: ObjectID.generate(),
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: permissions.map(
          (permission: Permission): UserPermission => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            } as UserPermission;
          },
        ),
      },
    },
  } as unknown as DatabaseCommonInteractionProps;
}

function storedCalendar(overrides: StoredRow = {}): StoredRow {
  return {
    _id: CALENDAR_ID,
    projectId: PROJECT_ID.toString(),
    name: "Denmark",
    version: 1,
    ...overrides,
  };
}

function storedHoliday(overrides: StoredRow = {}): StoredRow {
  return {
    _id: HOLIDAY_ID,
    projectId: PROJECT_ID.toString(),
    holidayCalendarId: CALENDAR_ID,
    name: "Company day",
    startsOn: "2026-12-24",
    endsOn: "2026-12-24",
    isFromCalendarLink: false,
    version: 1,
    ...overrides,
  };
}

function newHoliday(overrides: Partial<Holiday> = {}): Holiday {
  const holiday: Holiday = new Holiday();
  holiday.projectId = PROJECT_ID;
  holiday.holidayCalendarId = new ObjectID(CALENDAR_ID);
  holiday.name = "  Juledag  ";
  holiday.startsOn = "2026-12-25";
  Object.assign(holiday, overrides);
  return holiday;
}

function newCalendar(
  overrides: Partial<HolidayCalendar> = {},
): HolidayCalendar {
  const calendar: HolidayCalendar = new HolidayCalendar();
  calendar.projectId = PROJECT_ID;
  calendar.name = "  US office  ";
  Object.assign(calendar, overrides);
  return calendar;
}

async function refusalOf(promise: Promise<unknown>): Promise<Error> {
  try {
    await promise;
  } catch (error) {
    return error as Error;
  }

  throw new Error("Expected a refusal");
}

let calendars: InMemoryTable;
let holidays: InMemoryTable;
// The calendars each change of holidays was said of, in order.
let told: Array<Array<string>>;

beforeEach(() => {
  for (const silenced of ["debug", "info", "warn", "error"]) {
    getJestSpyOn(logger, silenced).mockImplementation((): void => {
      return undefined;
    });
  }

  calendars = useInMemoryTable(HolidayCalendarService, [storedCalendar()]);
  holidays = useInMemoryTable(HolidayService, [
    storedHoliday(),
    storedHoliday({
      _id: LINK_HOLIDAY_ID,
      name: "Juledag",
      startsOn: "2026-12-25",
      endsOn: "2026-12-25",
      isFromCalendarLink: true,
    }),
  ]);

  told = [];

  getJestSpyOn(HolidayService, "tellCalendarsChanged").mockImplementation(
    async (input: unknown): Promise<void> => {
      told.push(
        (
          input as { holidayCalendarIds: Array<ObjectID> }
        ).holidayCalendarIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
    },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("wiring", () => {
  const root: string = path.join(__dirname, "..", "..", "..", "..");

  function read(file: string): string {
    return fs.readFileSync(path.join(root, file), "utf8");
  }

  test("both services are registered, so their tables are created", () => {
    const index: string = read("Common/Server/Services/Index.ts");

    expect(index).toContain(
      'import HolidayCalendarService from "./HolidayCalendarService";',
    );
    expect(index).toContain('import HolidayService from "./HolidayService";');
    expect(index).toContain("  HolidayCalendarService,\n");
    expect(index).toContain("  HolidayService,\n");
  });

  test("the API serves both, and Read now", () => {
    const api: string = read("App/FeatureSet/BaseAPI/Index.ts");

    expect(api).toContain("new HolidayCalendarAPI().getRouter()");
    expect(api).toContain("BaseAPI<Holiday, HolidayServiceType>");
  });

  test("the Workers read the links that are due every minute", () => {
    expect(read("App/FeatureSet/Workers/Index.ts")).toContain(
      'import "./Jobs/OnCallDutySchedule/RefreshHolidayCalendars";',
    );

    const job: string = read(
      "App/FeatureSet/Workers/Jobs/OnCallDutySchedule/RefreshHolidayCalendars.ts",
    );

    expect(job).toContain("EVERY_MINUTE");
    expect(job).toContain("HolidayCalendarRefresher.readDueCalendars()");
  });
});

describe("a holiday calendar", () => {
  test("a new one keeps its trimmed name; with no link it is never read", async () => {
    const created: HolidayCalendar = await HolidayCalendarService.create({
      data: newCalendar(),
      props: member(),
    });

    const row: StoredRow = calendars.get(created.id!.toString())!;

    expect(row["name"]).toBe("US office");
    expect(row["calendarUrl"] ?? null).toBeNull();
    expect(row["calendarHost"] ?? null).toBeNull();
    expect(row["nextReadAt"] ?? null).toBeNull();
  });

  test("a new one with a link stores it as it is read - encrypted - with its host, due to be read at once", async () => {
    const before: number = Date.now();

    const created: HolidayCalendar = await HolidayCalendarService.create({
      data: newCalendar({ calendarUrl: SECRET_LINK }),
      props: member(),
    });

    const row: StoredRow = calendars.get(created.id!.toString())!;

    expect(row["calendarHost"]).toBe("calendar.example.com");
    // Encrypted at rest: neither the link pasted nor the link read.
    expect(String(row["calendarUrl"])).not.toContain("private-5d1e");
    expect((row["nextReadAt"] as Date).getTime()).toBeGreaterThanOrEqual(
      before - 1000,
    );
  });

  test.each([
    ["a word", "holidays", ExternalCalendarLinkProblem.NotALink],
    [
      "ftp",
      "ftp://calendar.example.com/a.ics",
      ExternalCalendarLinkProblem.NotHttp,
    ],
  ])(
    "a link that is %s is refused, saying why, and nothing is created",
    async (
      _name: string,
      link: string,
      problem: ExternalCalendarLinkProblem,
    ) => {
      const error: Error = await refusalOf(
        HolidayCalendarService.create({
          data: newCalendar({ calendarUrl: link }),
          props: member(),
        }),
      );

      expect(error).toBeInstanceOf(BadDataException);
      expect(error.message).toBe(
        EXTERNAL_CALENDAR_LINK_PROBLEM_MESSAGES[problem],
      );
      expect(calendars.inserts).toHaveLength(0);
    },
  );

  test(`a project has at most ${HOLIDAY_CALENDARS_PER_PROJECT}`, async () => {
    calendars = useInMemoryTable(
      HolidayCalendarService,
      Array.from({ length: HOLIDAY_CALENDARS_PER_PROJECT }).map(
        (_value: unknown, index: number): StoredRow => {
          return storedCalendar({
            _id: `62000000-0000-4000-8000-${String(index + 100).padStart(12, "0")}`,
            name: `Calendar ${index}`,
          });
        },
      ),
    );

    const error: Error = await refusalOf(
      HolidayCalendarService.create({
        data: newCalendar(),
        props: member(),
      }),
    );

    expect(error).toBeInstanceOf(BadDataException);
    expect(error.message).toBe(HOLIDAY_CALENDAR_LIMIT_MESSAGE);
  });

  test("a member cannot write what a read found", async () => {
    for (const data of [
      { lastReadError: "NotFound" },
      { calendarHost: "elsewhere.example.com" },
      { nextReadAt: new Date("2030-01-01T00:00:00.000Z") },
      { contentDigest: "abc" },
      { lastReadAt: new Date("2030-01-01T00:00:00.000Z") },
    ]) {
      await refusalOf(
        HolidayCalendarService.updateOneById({
          id: new ObjectID(CALENDAR_ID),
          data: data as never,
          props: member(),
        }),
      );
    }

    expect(calendars.get(CALENDAR_ID)?.["calendarHost"] ?? null).toBeNull();
  });

  test("nobody reads its link back, whoever asks", async () => {
    calendars = useInMemoryTable(HolidayCalendarService, [
      storedCalendar({
        calendarUrl: "stored-encrypted-link",
        calendarHost: "calendar.example.com",
      }),
    ]);

    const read: HolidayCalendar | null =
      await HolidayCalendarService.findOneById({
        id: new ObjectID(CALENDAR_ID),
        select: { _id: true, name: true, calendarHost: true },
        props: member([Permission.OnCallViewer]),
      });

    expect(read?.name).toBe("Denmark");
    expect(read?.calendarHost).toBe("calendar.example.com");

    for (const permissions of [
      [Permission.OnCallViewer],
      [Permission.OnCallMember],
      [Permission.ProjectOwner],
    ]) {
      await refusalOf(
        HolidayCalendarService.findOneById({
          id: new ObjectID(CALENDAR_ID),
          select: { _id: true, calendarUrl: true },
          props: member(permissions),
        }),
      );
    }
  });

  test("a new link forgets everything the old one gave, and is read at once", async () => {
    const resets: Array<{ id: string; data: StoredRow }> = [];

    getJestSpyOn(
      HolidayCalendarService,
      "updateColumnsByIdWithoutHooks",
    ).mockImplementation(async (input: unknown): Promise<void> => {
      const write: { id: ObjectID; data: StoredRow } = input as {
        id: ObjectID;
        data: StoredRow;
      };
      resets.push({ id: write.id.toString(), data: write.data });
    });

    const forgotten: Array<string> = [];

    getJestSpyOn(
      HolidayService,
      "deleteLinkHolidaysOfCalendar",
    ).mockImplementation(async (id: unknown): Promise<void> => {
      forgotten.push((id as ObjectID).toString());
    });

    await HolidayCalendarService.updateOneById({
      id: new ObjectID(CALENDAR_ID),
      data: { calendarUrl: "webcal://other.example.org/holidays.ics" } as never,
      props: member(),
    });

    expect(resets).toHaveLength(1);
    expect(resets[0]!.data).toMatchObject({
      calendarHost: "other.example.org",
      lastReadAt: null,
      lastReadAttemptAt: null,
      lastReadError: null,
      lastReadHttpStatus: null,
      contentDigest: null,
    });
    expect(resets[0]!.data["nextReadAt"]).toBeInstanceOf(Date);
    expect(forgotten).toEqual([CALENDAR_ID]);
    expect(told).toEqual([[CALENDAR_ID]]);
  });

  test.each([
    ["empty", ""],
    ["null", null],
  ])(
    "an %s link removes it: its holidays and its reads are forgotten, and it is read no more",
    async (_name: string, link: string | null) => {
      const resets: Array<StoredRow> = [];

      getJestSpyOn(
        HolidayCalendarService,
        "updateColumnsByIdWithoutHooks",
      ).mockImplementation(async (input: unknown): Promise<void> => {
        resets.push((input as { data: StoredRow }).data);
      });

      const forgotten: Array<string> = [];

      getJestSpyOn(
        HolidayService,
        "deleteLinkHolidaysOfCalendar",
      ).mockImplementation(async (id: unknown): Promise<void> => {
        forgotten.push((id as ObjectID).toString());
      });

      await HolidayCalendarService.updateOneById({
        id: new ObjectID(CALENDAR_ID),
        data: { calendarUrl: link } as never,
        props: member(),
      });

      expect(calendars.get(CALENDAR_ID)?.["calendarUrl"] ?? null).toBeNull();
      expect(resets).toHaveLength(1);
      expect(resets[0]).toMatchObject({
        calendarHost: null,
        nextReadAt: null,
      });
      expect(forgotten).toEqual([CALENDAR_ID]);
      expect(told).toEqual([[CALENDAR_ID]]);
    },
  );

  test("a new name changes nothing about its holidays", async () => {
    const writeSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarService,
      "updateColumnsByIdWithoutHooks",
    );

    await HolidayCalendarService.updateOneById({
      id: new ObjectID(CALENDAR_ID),
      data: { name: "  Danmark " } as never,
      props: member(),
    });

    expect(calendars.get(CALENDAR_ID)?.["name"]).toBe("Danmark");
    expect(writeSpy).not.toHaveBeenCalled();
    expect(told).toEqual([]);
  });

  test("deleting it works out again the schedules that were off on it", async () => {
    getJestSpyOn(
      OnCallDutyPolicyScheduleService,
      "getScheduleIdsOffOnHolidayCalendars",
    ).mockResolvedValue([SCHEDULE_ID]);

    const tellSpy: jest.SpyInstance = getJestSpyOn(
      OnCallDutyPolicyScheduleService,
      "tellHolidaysChanged",
    ).mockResolvedValue(undefined);

    await HolidayCalendarService.deleteOneById({
      id: new ObjectID(CALENDAR_ID),
      props: member(),
    });

    expect(calendars.deletes).toEqual([CALENDAR_ID]);
    expect(tellSpy).toHaveBeenCalledTimes(1);

    const call: { scheduleIds: Array<ObjectID>; projectId: unknown } = tellSpy
      .mock.calls[0]![0] as {
      scheduleIds: Array<ObjectID>;
      projectId: unknown;
    };

    expect(call.scheduleIds).toEqual([SCHEDULE_ID]);
    expect(String(call.projectId)).toBe(PROJECT_ID.toString());
  });

  test("a viewer may neither add, change nor delete one", async () => {
    const viewer: DatabaseCommonInteractionProps = member([
      Permission.OnCallViewer,
    ]);

    await refusalOf(
      HolidayCalendarService.create({ data: newCalendar(), props: viewer }),
    );
    await refusalOf(
      HolidayCalendarService.updateOneById({
        id: new ObjectID(CALENDAR_ID),
        data: { name: "Renamed" } as never,
        props: viewer,
      }),
    );
    await refusalOf(
      HolidayCalendarService.deleteOneById({
        id: new ObjectID(CALENDAR_ID),
        props: viewer,
      }),
    );

    expect(calendars.inserts).toHaveLength(0);
    expect(calendars.get(CALENDAR_ID)?.["name"]).toBe("Denmark");
    expect(calendars.deletes).toEqual([]);
  });

  test("a read is claimed by moving its next read to the end of the lease, only if nobody moved it since", async () => {
    const compareAndSet: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarService,
      "compareAndSetColumnsByIdWithoutHooks",
    ).mockResolvedValue(true);

    const expected: Date = new Date("2026-12-01T09:00:00.000Z");
    const leaseUntil: Date = new Date("2026-12-01T09:05:00.000Z");

    await expect(
      HolidayCalendarService.claimForRead({
        id: new ObjectID(CALENDAR_ID),
        expectedNextReadAt: expected,
        leaseUntil: leaseUntil,
      }),
    ).resolves.toBe(true);

    expect(compareAndSet).toHaveBeenCalledWith({
      id: new ObjectID(CALENDAR_ID),
      data: { nextReadAt: leaseUntil },
      expectedData: { nextReadAt: expected },
      skipUpdateDateColumn: true,
    });
  });
});

describe("a holiday typed in", () => {
  beforeEach(() => {
    // That its calendar is the project's is ProjectReferenceCheck's to say, in its own suites.
    getJestSpyOn(ProjectReferenceCheck, "validateCreate").mockResolvedValue(
      undefined,
    );
  });

  test("keeps its trimmed name, and a holiday of one day ends on its first", async () => {
    const created: Holiday = await HolidayService.create({
      data: newHoliday(),
      props: member(),
    });

    const row: StoredRow = holidays.get(created.id!.toString())!;

    expect(row["name"]).toBe("Juledag");
    expect(row["startsOn"]).toBe("2026-12-25");
    expect(row["endsOn"]).toBe("2026-12-25");
    expect(row["isFromCalendarLink"] ?? false).toBe(false);
    expect(told).toEqual([[CALENDAR_ID]]);
  });

  test("of several days keeps its last", async () => {
    const created: Holiday = await HolidayService.create({
      data: newHoliday({
        name: "Year-end shutdown",
        startsOn: "2026-12-28",
        endsOn: "2026-12-31",
      }),
      props: member(),
    });

    expect(holidays.get(created.id!.toString())?.["endsOn"]).toBe("2026-12-31");
  });

  test.each([
    ["no name", { name: "   " }, HOLIDAY_NAME_MISSING_MESSAGE],
    [
      "a first day that is not a date",
      { startsOn: "25/12/2026" },
      HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
    ],
    [
      "a day that does not exist",
      { startsOn: "2026-02-30" },
      HOLIDAY_DATE_NOT_A_DATE_MESSAGE,
    ],
    [
      "a last day before its first",
      { startsOn: "2026-12-26", endsOn: "2026-12-25" },
      HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE,
    ],
    [
      "more than a year",
      { startsOn: "2026-01-01", endsOn: "2027-01-02" },
      HOLIDAY_TOO_LONG_MESSAGE,
    ],
  ])(
    "with %s is refused, saying why",
    async (_name: string, overrides: Partial<Holiday>, message: string) => {
      const error: Error = await refusalOf(
        HolidayService.create({
          data: newHoliday(overrides),
          props: member(),
        }),
      );

      expect(error).toBeInstanceOf(BadDataException);
      expect(error.message).toBe(message);
      expect(holidays.inserts).toHaveLength(0);
      expect(told).toEqual([]);
    },
  );

  test(`a calendar holds at most ${HOLIDAYS_PER_CALENDAR} typed in`, async () => {
    holidays = useInMemoryTable(
      HolidayService,
      Array.from({ length: HOLIDAYS_PER_CALENDAR }).map(
        (_value: unknown, index: number): StoredRow => {
          return storedHoliday({
            _id: `62000000-0000-4000-8000-${String(index + 1000).padStart(12, "0")}`,
          });
        },
      ),
    );

    const error: Error = await refusalOf(
      HolidayService.create({ data: newHoliday(), props: member() }),
    );

    expect(error.message).toBe(HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE);
  });

  test("named by its calendar's relation alone, as a form posts it, is held to that calendar's limit too", async () => {
    holidays = useInMemoryTable(
      HolidayService,
      Array.from({ length: HOLIDAYS_PER_CALENDAR }).map(
        (_value: unknown, index: number): StoredRow => {
          return storedHoliday({
            _id: `62000000-0000-4000-8000-${String(index + 1000).padStart(12, "0")}`,
          });
        },
      ),
    );

    const calendar: HolidayCalendar = new HolidayCalendar();
    calendar.id = new ObjectID(CALENDAR_ID);

    // A form posts the relation alone, with no ID column.
    const holiday: Holiday = newHoliday({ holidayCalendar: calendar });
    delete holiday.holidayCalendarId;

    const error: Error = await refusalOf(
      HolidayService.create({ data: holiday, props: member() }),
    );

    expect(error.message).toBe(HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE);
    expect(holidays.inserts).toHaveLength(0);
  });

  test("a new last day is checked against its first", async () => {
    const error: Error = await refusalOf(
      HolidayService.updateOneById({
        id: new ObjectID(HOLIDAY_ID),
        data: { endsOn: "2026-12-20" } as never,
        props: member(),
      }),
    );

    expect(error.message).toBe(HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE);
    expect(holidays.get(HOLIDAY_ID)?.["endsOn"]).toBe("2026-12-24");
  });

  test("a new first day after its last is refused; moved with its last day, it is kept", async () => {
    const error: Error = await refusalOf(
      HolidayService.updateOneById({
        id: new ObjectID(HOLIDAY_ID),
        data: { startsOn: "2026-12-31" } as never,
        props: member(),
      }),
    );

    expect(error.message).toBe(HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE);

    await HolidayService.updateOneById({
      id: new ObjectID(HOLIDAY_ID),
      data: { startsOn: "2026-12-31", endsOn: "2026-12-31" } as never,
      props: member(),
    });

    expect(holidays.get(HOLIDAY_ID)).toMatchObject({
      startsOn: "2026-12-31",
      endsOn: "2026-12-31",
    });
    expect(told).toEqual([[CALENDAR_ID]]);
  });

  test("clearing its last day makes it a holiday of one day", async () => {
    holidays = useInMemoryTable(HolidayService, [
      storedHoliday({ startsOn: "2026-12-28", endsOn: "2026-12-31" }),
    ]);

    await HolidayService.updateOneById({
      id: new ObjectID(HOLIDAY_ID),
      data: { endsOn: "" } as never,
      props: member(),
    });

    expect(holidays.get(HOLIDAY_ID)?.["endsOn"]).toBe("2026-12-28");
  });

  test("deleting it reaches the schedules off on its calendar", async () => {
    await HolidayService.deleteOneById({
      id: new ObjectID(HOLIDAY_ID),
      props: member(),
    });

    expect(holidays.deletes).toEqual([HOLIDAY_ID]);
    expect(told).toEqual([[CALENDAR_ID]]);
  });
});

describe("a holiday the calendar's link gave", () => {
  test("no member changes it: the calendar it was read from is where it changes", async () => {
    const error: Error = await refusalOf(
      HolidayService.updateOneById({
        id: new ObjectID(LINK_HOLIDAY_ID),
        data: { name: "Christmas Day" } as never,
        props: member([Permission.ProjectOwner]),
      }),
    );

    expect(error.message).toBe(HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE);
    expect(holidays.get(LINK_HOLIDAY_ID)?.["name"]).toBe("Juledag");
  });

  test("no member deletes it", async () => {
    const error: Error = await refusalOf(
      HolidayService.deleteOneById({
        id: new ObjectID(LINK_HOLIDAY_ID),
        props: member([Permission.ProjectOwner]),
      }),
    );

    expect(error.message).toBe(HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE);
    expect(holidays.deletes).toEqual([]);
  });

  test("nor marks a holiday typed in as the link's", async () => {
    await refusalOf(
      HolidayService.updateOneById({
        id: new ObjectID(HOLIDAY_ID),
        data: { isFromCalendarLink: true } as never,
        props: member([Permission.ProjectOwner]),
      }),
    );

    expect(holidays.get(HOLIDAY_ID)?.["isFromCalendarLink"]).toBe(false);
  });
});

describe("the holidays the engines read", () => {
  test("each calendar's, by its id in lower case, typed in and from the link alike", async () => {
    const read: Map<
      string,
      Array<HolidayDates>
    > = await HolidayService.getHolidaysOfCalendars([
      new ObjectID(CALENDAR_ID.toUpperCase()),
    ]);

    expect(Array.from(read.keys())).toEqual([CALENDAR_ID.toLowerCase()]);
    expect(
      [...read.get(CALENDAR_ID.toLowerCase())!].sort(
        (first: HolidayDates, second: HolidayDates): number => {
          return first.startsOn.localeCompare(second.startsOn);
        },
      ),
    ).toEqual([
      { startsOn: "2026-12-24", endsOn: "2026-12-24" },
      { startsOn: "2026-12-25", endsOn: "2026-12-25" },
    ]);
  });

  test("no calendar, nothing read", async () => {
    const findSpy: jest.SpyInstance = getJestSpyOn(HolidayService, "findAllBy");

    expect((await HolidayService.getHolidaysOfCalendars([])).size).toBe(0);
    expect(findSpy).not.toHaveBeenCalled();
  });

  test("only the rules that page during working hours and name a calendar read holidays", async () => {
    const readSpy: jest.SpyInstance = getJestSpyOn(
      HolidayService,
      "getHolidaysOfCalendars",
    ).mockResolvedValue(new Map<string, Array<HolidayDates>>());

    await HolidayService.getHolidaysOfRules([
      { whenToPage: OnCallRuleWhenToPage.RightAway },
      {
        whenToPage: OnCallRuleWhenToPage.RightAway,
        workingHoursHolidayCalendarId: new ObjectID(CALENDAR_ID),
      },
      { whenToPage: OnCallRuleWhenToPage.WorkingHours },
    ]);

    expect(readSpy).not.toHaveBeenCalled();

    await HolidayService.getHolidaysOfRules([
      {
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHoursHolidayCalendarId: new ObjectID(CALENDAR_ID),
      },
    ]);

    expect(readSpy).toHaveBeenCalledWith([new ObjectID(CALENDAR_ID)]);
  });

  test("a read that fails reads as no holidays: a page is never lost for want of them", async () => {
    getJestSpyOn(HolidayService, "getHolidaysOfCalendars").mockRejectedValue(
      new Error("database went away"),
    );

    const read: Map<
      string,
      Array<HolidayDates>
    > = await HolidayService.getHolidaysOfRules([
      {
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHoursHolidayCalendarId: new ObjectID(CALENDAR_ID),
      },
    ]);

    expect(read.size).toBe(0);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("the link's holidays, replaced", () => {
  test("in one transaction: the old ones deleted, the new ones written in chunks from parallel arrays", async () => {
    const statements: Array<{ sql: string; parameters: Array<unknown> }> = [];

    getJestSpyOn(HolidayService, "executeTransaction").mockImplementation(
      async (work: unknown): Promise<unknown> => {
        return await (
          work as (manager: {
            query: (sql: string, parameters: Array<unknown>) => Promise<void>;
          }) => Promise<unknown>
        )({
          query: async (
            sql: string,
            parameters: Array<unknown>,
          ): Promise<void> => {
            statements.push({ sql, parameters });
          },
        });
      },
    );

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: PROJECT_ID,
      calendarId: new ObjectID(CALENDAR_ID),
      holidays: [
        { name: "Juledag", startsOn: "2026-12-25", endsOn: "2026-12-25" },
        { name: "2. juledag", startsOn: "2026-12-26", endsOn: "2026-12-26" },
      ],
    });

    expect(statements).toEqual([
      { sql: DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL, parameters: [CALENDAR_ID] },
      {
        sql: INSERT_LINK_HOLIDAYS_SQL,
        parameters: [
          PROJECT_ID.toString(),
          CALENDAR_ID,
          ["Juledag", "2. juledag"],
          ["2026-12-25", "2026-12-26"],
          ["2026-12-25", "2026-12-26"],
        ],
      },
    ]);
  });

  test("none left: the old ones are deleted, and nothing is written", async () => {
    const statements: Array<string> = [];

    getJestSpyOn(HolidayService, "executeTransaction").mockImplementation(
      async (work: unknown): Promise<unknown> => {
        return await (
          work as (manager: {
            query: (sql: string) => Promise<void>;
          }) => Promise<unknown>
        )({
          query: async (sql: string): Promise<void> => {
            statements.push(sql);
          },
        });
      },
    );

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: PROJECT_ID,
      calendarId: new ObjectID(CALENDAR_ID),
      holidays: [],
    });

    expect(statements).toEqual([DELETE_LINK_HOLIDAYS_OF_CALENDAR_SQL]);
  });
});
