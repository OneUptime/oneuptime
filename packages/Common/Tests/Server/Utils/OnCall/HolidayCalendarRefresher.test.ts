import HolidayCalendarService from "../../../../Server/Services/HolidayCalendarService";
import HolidayService from "../../../../Server/Services/HolidayService";
import logger from "../../../../Server/Utils/Logger";
import HolidayCalendarRefresher, {
  DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS,
  HOLIDAY_CALENDAR_NO_LINK_MESSAGE,
  HOLIDAY_CALENDAR_READ_BATCH_SIZE,
  HOLIDAY_CALENDAR_READ_LEASE_IN_MINUTES,
  HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS,
  HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE,
  HolidayCalendarReadOutcome,
} from "../../../../Server/Utils/OnCall/HolidayCalendarRefresher";
import ExternalCalendarExpansion, {
  ExternalCalendarExpansionResult,
} from "../../../../Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion";
import ExternalCalendarFetch, {
  ExternalCalendarFetchResult,
} from "../../../../Server/Utils/ScheduledMaintenance/ExternalCalendar/ExternalCalendarFetch";
import HolidayCalendar from "../../../../Models/DatabaseModels/HolidayCalendar";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import ObjectID from "../../../../Types/ObjectID";
import { NamedHoliday } from "../../../../Types/OnCallDutyPolicy/HolidayCalendar";
import { ExternalCalendarReadError } from "../../../../Types/ScheduledMaintenance/ExternalCalendar";
import { getJestSpyOn } from "../../../Spy";
import { DANISH_HOLIDAYS_CALENDAR } from "./HolidayCalendarFixtures";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE READS OF A HOLIDAY CALENDAR'S LINK (HolidayCalendarRefresher, #12639):
 * what a read keeps - the link's all-day events, as the calendar's link
 * holidays, in one replace - and what it writes; that a read giving the
 * same holidays writes nothing else, that one that fails keeps the
 * holidays of the last good one (a link down for an hour never puts a team
 * back on call on Christmas Day), that a link replaced while it was read
 * keeps nothing, and the Workers' job and Read now around it.
 *
 * The services are spied on; the fetch and the expansion are the
 * refresher's replaceable steps - no link is ever fetched.
 */

const NOW: Date = new Date("2026-12-01T09:00:00.000Z");
const CALENDAR_ID: ObjectID = new ObjectID(
  "61000000-0000-4000-8000-000000000001",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "61000000-0000-4000-8000-000000000002",
);
const LINK: string =
  "https://calendar.example.com/ical/da.danish%23holiday/public/basic.ics";

const CHRISTMAS: Array<{
  title: string;
  startsAt: Date;
  endsAt: Date;
  isAllDay: boolean;
}> = [
  {
    title: "Juledag",
    startsAt: new Date("2026-12-25T00:00:00.000Z"),
    endsAt: new Date("2026-12-26T00:00:00.000Z"),
    isAllDay: true,
  },
  {
    title: "2. juledag",
    startsAt: new Date("2026-12-26T00:00:00.000Z"),
    endsAt: new Date("2026-12-27T00:00:00.000Z"),
    isAllDay: true,
  },
  // A meeting at a time of day: no holiday.
  {
    title: "Planning",
    startsAt: new Date("2026-12-28T09:00:00.000Z"),
    endsAt: new Date("2026-12-28T10:00:00.000Z"),
    isAllDay: false,
  },
];

const CHRISTMAS_HOLIDAYS: Array<NamedHoliday> = [
  { name: "Juledag", startsOn: "2026-12-25", endsOn: "2026-12-25" },
  { name: "2. juledag", startsOn: "2026-12-26", endsOn: "2026-12-26" },
];

interface World {
  calendar: HolidayCalendar | null;
  fetched: ExternalCalendarFetchResult;
  expanded: ExternalCalendarExpansionResult;
  // The link as every read of the calendar after the first finds it.
  linkOnLaterReads: string | null;
  writes: Array<Record<string, unknown>>;
  replaced: Array<Array<NamedHoliday>>;
  told: Array<Array<string>>;
  fetchedLinks: Array<string>;
}

function calendar(overrides: Partial<HolidayCalendar> = {}): HolidayCalendar {
  const model: HolidayCalendar = new HolidayCalendar();
  model._id = CALENDAR_ID.toString();
  model.projectId = PROJECT_ID;
  model.calendarUrl = LINK;
  model.calendarHost = "calendar.example.com";
  model.nextReadAt = new Date("2026-12-01T08:00:00.000Z");
  Object.assign(model, overrides);
  return model;
}

// A calendar whose holidays are typed in: it follows no link.
function calendarWithNoLink(): HolidayCalendar {
  const model: HolidayCalendar = calendar();
  delete model.calendarUrl;
  delete model.calendarHost;
  return model;
}

// What reading a link's content can go wrong with, as the expansion says it.
type ExpansionError = Extract<
  ExternalCalendarExpansionResult,
  { ok: false }
>["error"];

const EXPANSION_ERRORS: Array<ExpansionError> = [
  ExternalCalendarReadError.NotACalendar,
  ExternalCalendarReadError.TooComplex,
];

let world: World;

function arrange(overrides: Partial<World> = {}): void {
  world = {
    calendar: calendar(),
    fetched: { ok: true, body: DANISH_HOLIDAYS_CALENDAR },
    expanded: {
      ok: true,
      events: CHRISTMAS,
      eventsInWindow: CHRISTMAS.length,
      hasMoreEvents: false,
      skippedSeries: 0,
    },
    linkOnLaterReads: LINK,
    writes: [],
    replaced: [],
    told: [],
    fetchedLinks: [],
    ...overrides,
  };
}

beforeEach(() => {
  arrange();

  for (const silenced of ["debug", "info", "warn", "error"]) {
    getJestSpyOn(logger, silenced).mockImplementation((): void => {
      return undefined;
    });
  }

  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return new Date(NOW.getTime());
  });

  let reads: number = 0;

  getJestSpyOn(HolidayCalendarService, "findOneById").mockImplementation(
    async (): Promise<unknown> => {
      reads++;

      if (!world.calendar) {
        return null;
      }

      return reads > 1
        ? calendar({
            ...world.calendar,
            calendarUrl: world.linkOnLaterReads as string,
          })
        : world.calendar;
    },
  );

  getJestSpyOn(
    HolidayCalendarService,
    "updateColumnsByIdWithoutHooks",
  ).mockImplementation(async (input: unknown): Promise<void> => {
    world.writes.push(
      (input as { data: Record<string, unknown> }).data as Record<
        string,
        unknown
      >,
    );
  });

  getJestSpyOn(
    HolidayService,
    "replaceLinkHolidaysOfCalendar",
  ).mockImplementation(async (input: unknown): Promise<void> => {
    world.replaced.push((input as { holidays: Array<NamedHoliday> }).holidays);
  });

  getJestSpyOn(HolidayService, "tellCalendarsChanged").mockImplementation(
    async (input: unknown): Promise<void> => {
      world.told.push(
        (
          input as { holidayCalendarIds: Array<ObjectID> }
        ).holidayCalendarIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
    },
  );

  HolidayCalendarRefresher.steps = {
    fetch: async (link: string): Promise<ExternalCalendarFetchResult> => {
      world.fetchedLinks.push(link);
      return world.fetched;
    },
    expand: async (): Promise<ExternalCalendarExpansionResult> => {
      return world.expanded;
    },
  };
});

afterEach(() => {
  HolidayCalendarRefresher.steps = DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS;
  jest.restoreAllMocks();
});

function statusWrite(): Record<string, unknown> {
  return world.writes[world.writes.length - 1]!;
}

describe("a read that works", () => {
  test("keeps the link's all-day events as the calendar's holidays, and reads it again a day on", async () => {
    const outcome: HolidayCalendarReadOutcome =
      await HolidayCalendarRefresher.readCalendar(CALENDAR_ID);

    expect(outcome).toEqual({ read: true, error: null, changed: true });
    expect(world.fetchedLinks).toEqual([LINK]);
    expect(world.replaced).toEqual([CHRISTMAS_HOLIDAYS]);
    expect(statusWrite()).toEqual({
      lastReadAt: NOW,
      lastReadAttemptAt: NOW,
      lastReadError: null,
      lastReadHttpStatus: null,
      nextReadAt: new Date("2026-12-02T09:00:00.000Z"),
      contentDigest:
        HolidayCalendarRefresher.getContentDigest(CHRISTMAS_HOLIDAYS),
    });
  });

  test("tells the schedules off on the calendar, once its holidays are written", async () => {
    await HolidayCalendarRefresher.readCalendar(CALENDAR_ID);

    expect(world.told).toEqual([[CALENDAR_ID.toString()]]);
  });

  test("the same holidays as the last read: nothing is replaced, and nobody is told", async () => {
    arrange({
      calendar: calendar({
        contentDigest:
          HolidayCalendarRefresher.getContentDigest(CHRISTMAS_HOLIDAYS),
      }),
    });

    const outcome: HolidayCalendarReadOutcome =
      await HolidayCalendarRefresher.readCalendar(CALENDAR_ID);

    expect(outcome).toEqual({ read: true, error: null, changed: false });
    expect(world.replaced).toEqual([]);
    expect(world.told).toEqual([]);
    expect(statusWrite()).toEqual({
      lastReadAt: NOW,
      lastReadAttemptAt: NOW,
      lastReadError: null,
      lastReadHttpStatus: null,
      nextReadAt: new Date("2026-12-02T09:00:00.000Z"),
    });
  });

  test("the digest is of the holidays kept: their days and names, in order", () => {
    const digest: string =
      HolidayCalendarRefresher.getContentDigest(CHRISTMAS_HOLIDAYS);

    expect(
      HolidayCalendarRefresher.getContentDigest([...CHRISTMAS_HOLIDAYS]),
    ).toBe(digest);
    expect(
      HolidayCalendarRefresher.getContentDigest([
        { ...CHRISTMAS_HOLIDAYS[0]!, name: "Christmas Day" },
        CHRISTMAS_HOLIDAYS[1]!,
      ]),
    ).not.toBe(digest);
    expect(
      HolidayCalendarRefresher.getContentDigest([
        { ...CHRISTMAS_HOLIDAYS[0]!, endsOn: "2026-12-26" },
        CHRISTMAS_HOLIDAYS[1]!,
      ]),
    ).not.toBe(digest);
    expect(HolidayCalendarRefresher.getContentDigest([])).not.toBe(digest);
  });

  test("a link that now holds no holidays forgets the old ones", async () => {
    arrange({
      calendar: calendar({
        contentDigest:
          HolidayCalendarRefresher.getContentDigest(CHRISTMAS_HOLIDAYS),
      }),
      expanded: {
        ok: true,
        events: [],
        eventsInWindow: 0,
        hasMoreEvents: false,
        skippedSeries: 0,
      },
    });

    expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
      read: true,
      error: null,
      changed: true,
    });
    expect(world.replaced).toEqual([[]]);
  });

  test("a link replaced while it was read: what it held is not kept", async () => {
    arrange({ linkOnLaterReads: "https://other.example.org/holidays.ics" });

    expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
      read: false,
      error: null,
      changed: false,
    });
    expect(world.replaced).toEqual([]);
    expect(world.writes).toEqual([]);
    expect(world.told).toEqual([]);
  });

  test("a link removed while it was read: what it held is not kept", async () => {
    arrange({ linkOnLaterReads: null });

    expect(
      (await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).read,
    ).toBe(false);
    expect(world.replaced).toEqual([]);
  });

  test("a calendar deleted before its read is not read", async () => {
    arrange({ calendar: null });

    expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
      read: false,
      error: null,
      changed: false,
    });
    expect(world.fetchedLinks).toEqual([]);
  });

  test("a calendar with no link is due no more", async () => {
    arrange({
      calendar: calendarWithNoLink(),
    });

    expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
      read: false,
      error: null,
      changed: false,
    });
    expect(world.fetchedLinks).toEqual([]);
    expect(world.writes).toEqual([{ nextReadAt: null }]);
  });
});

describe("a read that fails keeps the holidays of the last good one", () => {
  test.each([
    [ExternalCalendarReadError.NotFound, 404],
    [ExternalCalendarReadError.AccessDenied, 403],
    [ExternalCalendarReadError.ServerError, 503],
    [ExternalCalendarReadError.Unreachable, null],
    [ExternalCalendarReadError.NotAllowed, null],
    [ExternalCalendarReadError.Timeout, null],
    [ExternalCalendarReadError.TooLarge, null],
  ])(
    "at the link (%s): says why, and is tried again an hour on",
    async (error: ExternalCalendarReadError, httpStatus: number | null) => {
      arrange({ fetched: { ok: false, error: error, httpStatus: httpStatus } });

      expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
        read: true,
        error: error,
        changed: false,
      });
      expect(world.replaced).toEqual([]);
      expect(world.told).toEqual([]);
      expect(statusWrite()).toEqual({
        lastReadAttemptAt: NOW,
        lastReadError: error,
        lastReadHttpStatus: httpStatus,
        nextReadAt: new Date("2026-12-01T10:00:00.000Z"),
      });
    },
  );

  test.each(EXPANSION_ERRORS)(
    "in what the link holds (%s): says why, and is tried again an hour on",
    async (error: ExpansionError) => {
      arrange({ expanded: { ok: false, error: error } });

      expect(await HolidayCalendarRefresher.readCalendar(CALENDAR_ID)).toEqual({
        read: true,
        error: error,
        changed: false,
      });
      expect(world.replaced).toEqual([]);
      expect(statusWrite()).toEqual({
        lastReadAttemptAt: NOW,
        lastReadError: error,
        lastReadHttpStatus: null,
        nextReadAt: new Date("2026-12-01T10:00:00.000Z"),
      });
    },
  );
});

describe("the steps a read takes when nothing replaces them", () => {
  test("the link is fetched through the egress guard, and worked out in the sandboxed reader", async () => {
    const fetchSpy: jest.SpyInstance = getJestSpyOn(
      ExternalCalendarFetch,
      "fetch",
    ).mockResolvedValue({ ok: true, body: DANISH_HOLIDAYS_CALENDAR });
    const expandSpy: jest.SpyInstance = getJestSpyOn(
      ExternalCalendarExpansion,
      "expand",
    ).mockResolvedValue({
      ok: true,
      events: [],
      eventsInWindow: 0,
      hasMoreEvents: false,
      skippedSeries: 0,
    });

    await DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS.fetch(LINK);
    await DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS.expand(
      DANISH_HOLIDAYS_CALENDAR,
      NOW,
    );

    expect(fetchSpy).toHaveBeenCalledWith(LINK);
    expect(expandSpy).toHaveBeenCalledWith(DANISH_HOLIDAYS_CALENDAR, {
      now: NOW,
    });
  });
});

describe("the Workers' job", () => {
  function dueCalendars(from: number, count: number): Array<HolidayCalendar> {
    return Array.from({ length: count }, (_unused: unknown, index: number) => {
      return calendar({
        _id: `61000000-0000-4000-8000-${String(from + index).padStart(12, "0")}`,
      });
    });
  }

  test("claims each due calendar for a lease, then reads it", async () => {
    getJestSpyOn(HolidayCalendarService, "findBy").mockResolvedValue(
      dueCalendars(100, 2),
    );

    const claims: Array<{ id: string; leaseUntil: Date }> = [];

    getJestSpyOn(HolidayCalendarService, "claimForRead").mockImplementation(
      async (input: unknown): Promise<boolean> => {
        const claim: { id: ObjectID; leaseUntil: Date } = input as {
          id: ObjectID;
          leaseUntil: Date;
        };

        claims.push({ id: claim.id.toString(), leaseUntil: claim.leaseUntil });
        return true;
      },
    );

    const readSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarRefresher,
      "readCalendar",
    ).mockResolvedValue({ read: true, error: null, changed: true });

    expect(await HolidayCalendarRefresher.readDueCalendars()).toBe(2);
    expect(readSpy).toHaveBeenCalledTimes(2);
    expect(claims).toEqual([
      {
        id: "61000000-0000-4000-8000-000000000100",
        leaseUntil: new Date(
          NOW.getTime() + HOLIDAY_CALENDAR_READ_LEASE_IN_MINUTES * 60 * 1000,
        ),
      },
      {
        id: "61000000-0000-4000-8000-000000000101",
        leaseUntil: new Date(
          NOW.getTime() + HOLIDAY_CALENDAR_READ_LEASE_IN_MINUTES * 60 * 1000,
        ),
      },
    ]);
    // Each claim says when the read began.
    expect(world.writes).toEqual([
      { lastReadAttemptAt: NOW },
      { lastReadAttemptAt: NOW },
    ]);
  });

  test("a calendar another reader claimed first is left to it", async () => {
    getJestSpyOn(HolidayCalendarService, "findBy").mockResolvedValue(
      dueCalendars(200, 1),
    );
    getJestSpyOn(HolidayCalendarService, "claimForRead").mockResolvedValue(
      false,
    );

    const readSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarRefresher,
      "readCalendar",
    );

    expect(await HolidayCalendarRefresher.readDueCalendars()).toBe(0);
    expect(readSpy).not.toHaveBeenCalled();
  });

  test("one calendar that fails to be read never stops the rest", async () => {
    getJestSpyOn(HolidayCalendarService, "findBy").mockResolvedValue(
      dueCalendars(300, 2),
    );
    getJestSpyOn(HolidayCalendarService, "claimForRead").mockResolvedValue(
      true,
    );

    const readSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarRefresher,
      "readCalendar",
    )
      .mockRejectedValueOnce(new Error("database went away"))
      .mockResolvedValueOnce({ read: true, error: null, changed: false });

    expect(await HolidayCalendarRefresher.readDueCalendars()).toBe(1);
    expect(readSpy).toHaveBeenCalledTimes(2);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a whole batch due is followed by the next, until one is short", async () => {
    getJestSpyOn(HolidayCalendarService, "findBy")
      .mockResolvedValueOnce(
        dueCalendars(400, HOLIDAY_CALENDAR_READ_BATCH_SIZE),
      )
      .mockResolvedValueOnce(dueCalendars(500, 3));
    getJestSpyOn(HolidayCalendarService, "claimForRead").mockResolvedValue(
      true,
    );
    getJestSpyOn(HolidayCalendarRefresher, "readCalendar").mockResolvedValue({
      read: true,
      error: null,
      changed: false,
    });

    expect(await HolidayCalendarRefresher.readDueCalendars()).toBe(
      HOLIDAY_CALENDAR_READ_BATCH_SIZE + 3,
    );
  });

  test("a calendar still due after its try is not tried again in the run", async () => {
    getJestSpyOn(HolidayCalendarService, "findBy").mockResolvedValue(
      dueCalendars(600, HOLIDAY_CALENDAR_READ_BATCH_SIZE),
    );
    getJestSpyOn(HolidayCalendarService, "claimForRead").mockResolvedValue(
      true,
    );

    const readSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarRefresher,
      "readCalendar",
    ).mockResolvedValue({ read: true, error: null, changed: false });

    expect(await HolidayCalendarRefresher.readDueCalendars()).toBe(
      HOLIDAY_CALENDAR_READ_BATCH_SIZE,
    );
    expect(readSpy).toHaveBeenCalledTimes(HOLIDAY_CALENDAR_READ_BATCH_SIZE);
  });
});

describe("Read now", () => {
  test("reads the calendar at once, claiming it first", async () => {
    const claimSpy: jest.SpyInstance = getJestSpyOn(
      HolidayCalendarService,
      "claimForRead",
    ).mockResolvedValue(true);

    expect(await HolidayCalendarRefresher.readNow(CALENDAR_ID)).toEqual({
      read: true,
      error: null,
      changed: true,
    });
    expect(claimSpy).toHaveBeenCalledTimes(1);
    expect(world.replaced).toEqual([CHRISTMAS_HOLIDAYS]);
  });

  test("a calendar that does not exist is not found", async () => {
    arrange({ calendar: null });

    await expect(
      HolidayCalendarRefresher.readNow(CALENDAR_ID),
    ).rejects.toBeInstanceOf(NotFoundException);
  });

  test("a calendar with no link has nothing to read", async () => {
    arrange({
      calendar: calendarWithNoLink(),
    });

    await expect(HolidayCalendarRefresher.readNow(CALENDAR_ID)).rejects.toEqual(
      new BadDataException(HOLIDAY_CALENDAR_NO_LINK_MESSAGE),
    );
  });

  test(`a calendar read less than ${HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS} seconds ago is not read again`, async () => {
    arrange({
      calendar: calendar({
        lastReadAttemptAt: new Date(NOW.getTime() - 10 * 1000),
      }),
    });

    await expect(HolidayCalendarRefresher.readNow(CALENDAR_ID)).rejects.toEqual(
      new BadDataException(HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE),
    );
    expect(world.fetchedLinks).toEqual([]);
  });

  test("a calendar another reader is reading is left to it", async () => {
    getJestSpyOn(HolidayCalendarService, "claimForRead").mockResolvedValue(
      false,
    );

    await expect(HolidayCalendarRefresher.readNow(CALENDAR_ID)).rejects.toEqual(
      new BadDataException(HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE),
    );
    expect(world.fetchedLinks).toEqual([]);
  });
});
