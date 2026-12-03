import HolidayCalendarService from "../../Services/HolidayCalendarService";
import HolidayService from "../../Services/HolidayService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import ExternalCalendarExpansion, {
  ExternalCalendarExpansionResult,
} from "../ScheduledMaintenance/ExternalCalendar/ExternalCalendarExpansion";
import ExternalCalendarFetch, {
  ExternalCalendarFetchResult,
} from "../ScheduledMaintenance/ExternalCalendar/ExternalCalendarFetch";
import CaptureSpan from "../Telemetry/CaptureSpan";
import HolidayCalendar from "../../../Models/DatabaseModels/HolidayCalendar";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import ObjectID from "../../../Types/ObjectID";
import HolidayCalendarUtil, {
  HOLIDAY_DATE_FORMAT,
  NamedHoliday,
} from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import { ExternalCalendarReadError } from "../../../Types/ScheduledMaintenance/ExternalCalendar";
import crypto from "crypto";
import moment from "moment-timezone";

/*
 * Reads the links of the holiday calendars, and keeps their holidays (#12639).
 *
 * The Workers' job (RefreshHolidayCalendars) runs every minute and reads each
 * calendar whose next read is due - a new link at once, then once a day -
 * oldest first, batch after batch until none is left or the run's time is
 * up; Read now on the calendar's page reads one at once. Either way, a
 * calendar is first CLAIMED - its next read moved past the read, in one
 * compare-and-set - so of two readers that reach it together, one reads it.
 *
 * A read goes the way a maintenance calendar's link is read: fetched through
 * the egress guard (ExternalCalendarFetch) and worked out in a worker thread
 * with a memory cap and a time limit (ExternalCalendarExpansion). Its
 * all-day events are its holidays (HolidayCalendarUtil.fromCalendarEvents).
 * When they differ from those the last read kept, they replace them in one
 * transaction and every schedule off on the calendar is worked out again;
 * when they do not, nothing is written but the read's status.
 *
 * A read that fails keeps the holidays of the last good one - a link that is
 * down for an hour never puts a team back on call on Christmas Day - and
 * says why on the calendar; it is tried again an hour later.
 */

// Calendars asked for at a time.
export const HOLIDAY_CALENDAR_READ_BATCH_SIZE: number = 20;

// How long one run of the job goes on reading due calendars.
export const HOLIDAY_CALENDAR_READ_RUN_BUDGET_IN_SECONDS: number = 45;

// How long a claim holds a calendar: past it, a reader that died lets another read it.
export const HOLIDAY_CALENDAR_READ_LEASE_IN_MINUTES: number = 5;

// Read now waits this long after the last read began.
export const HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS: number = 30;

export const HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE: string =
  "This calendar was read a moment ago. Try again in a few seconds.";

export const HOLIDAY_CALENDAR_NO_LINK_MESSAGE: string =
  "This calendar has no link to read. Add one, or type its holidays in.";

export interface HolidayCalendarReadOutcome {
  read: boolean;
  error: ExternalCalendarReadError | null;
  // Whether the holidays the link gives changed, and were written.
  changed: boolean;
}

// The steps a read takes, replaced in tests.
export interface HolidayCalendarRefresherSteps {
  fetch: (link: string) => Promise<ExternalCalendarFetchResult>;
  expand: (text: string, now: Date) => Promise<ExternalCalendarExpansionResult>;
}

export const DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS: HolidayCalendarRefresherSteps =
  {
    fetch: (link: string): Promise<ExternalCalendarFetchResult> => {
      return ExternalCalendarFetch.fetch(link);
    },
    expand: (
      text: string,
      now: Date,
    ): Promise<ExternalCalendarExpansionResult> => {
      return ExternalCalendarExpansion.expand(text, { now: now });
    },
  };

export default class HolidayCalendarRefresher {
  public static steps: HolidayCalendarRefresherSteps =
    DEFAULT_HOLIDAY_CALENDAR_REFRESHER_STEPS;

  // What a read kept: its holidays, in order.
  public static getContentDigest(holidays: Array<NamedHoliday>): string {
    const hash: crypto.Hash = crypto.createHash("sha256");

    for (const holiday of holidays) {
      hash.update(`${holiday.startsOn}|${holiday.endsOn}|${holiday.name}\n`);
    }

    return hash.digest("hex");
  }

  /*
   * Reads the calendars that are due, batch after batch, until none is left
   * or the run's time is up. Returns how many were read.
   */
  @CaptureSpan()
  public static async readDueCalendars(): Promise<number> {
    const startedAt: number = OneUptimeDate.getCurrentDate().getTime();
    const budgetInMs: number =
      HOLIDAY_CALENDAR_READ_RUN_BUDGET_IN_SECONDS * 1000;

    // Each calendar is tried once a run.
    const tried: Set<string> = new Set<string>();
    let readCount: number = 0;

    for (;;) {
      const due: Array<HolidayCalendar> = await HolidayCalendarService.findBy({
        query: {
          nextReadAt: QueryHelper.lessThanEqualTo(
            OneUptimeDate.getCurrentDate(),
          ),
        },
        select: {
          _id: true,
          nextReadAt: true,
        },
        sort: {
          nextReadAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: HOLIDAY_CALENDAR_READ_BATCH_SIZE,
        props: {
          isRoot: true,
        },
      });

      const untried: Array<HolidayCalendar> = due.filter(
        (calendar: HolidayCalendar): boolean => {
          return Boolean(calendar.id) && !tried.has(calendar.id!.toString());
        },
      );

      for (const calendar of untried) {
        if (
          OneUptimeDate.getCurrentDate().getTime() - startedAt >=
          budgetInMs
        ) {
          // The rest are read by the next run.
          return readCount;
        }

        tried.add(calendar.id!.toString());

        const isClaimed: boolean = await this.claim({
          id: calendar.id!,
          expectedNextReadAt: calendar.nextReadAt || null,
          now: OneUptimeDate.getCurrentDate(),
        });

        if (!isClaimed) {
          continue;
        }

        try {
          await this.readCalendar(calendar.id!);
          readCount++;
        } catch (error) {
          // One calendar that fails to be read never stops the rest.
          logger.error(error);
        }
      }

      if (
        due.length < HOLIDAY_CALENDAR_READ_BATCH_SIZE ||
        untried.length === 0
      ) {
        return readCount;
      }
    }
  }

  /*
   * Read now: reads one calendar's link at once, for someone who may update
   * the calendar (the API checks that first). Refused for a calendar with no
   * link, and within HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS of the
   * last read beginning - a link is not fetched over and over on a click.
   */
  @CaptureSpan()
  public static async readNow(
    id: ObjectID,
  ): Promise<HolidayCalendarReadOutcome> {
    const now: Date = OneUptimeDate.getCurrentDate();

    const calendar: HolidayCalendar | null =
      await HolidayCalendarService.findOneById({
        id: id,
        select: {
          _id: true,
          calendarHost: true,
          nextReadAt: true,
          lastReadAttemptAt: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!calendar) {
      throw new NotFoundException("Holiday calendar not found.");
    }

    if (!calendar.calendarHost) {
      throw new BadDataException(HOLIDAY_CALENDAR_NO_LINK_MESSAGE);
    }

    if (
      calendar.lastReadAttemptAt &&
      now.getTime() -
        OneUptimeDate.fromString(calendar.lastReadAttemptAt).getTime() <
        HOLIDAY_CALENDAR_READ_NOW_COOLDOWN_IN_SECONDS * 1000
    ) {
      throw new BadDataException(HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE);
    }

    const isClaimed: boolean = await this.claim({
      id: id,
      expectedNextReadAt: calendar.nextReadAt || null,
      now: now,
    });

    if (!isClaimed) {
      throw new BadDataException(HOLIDAY_CALENDAR_READ_TOO_SOON_MESSAGE);
    }

    return await this.readCalendar(id);
  }

  /*
   * Claims a calendar: its next read moves to the end of a lease, and its
   * read attempt is now - if nobody moved it since `expectedNextReadAt`.
   */
  private static async claim(data: {
    id: ObjectID;
    expectedNextReadAt: Date | null;
    now: Date;
  }): Promise<boolean> {
    const claimed: boolean = await HolidayCalendarService.claimForRead({
      id: data.id,
      expectedNextReadAt: data.expectedNextReadAt,
      leaseUntil: OneUptimeDate.addRemoveMinutes(
        data.now,
        HOLIDAY_CALENDAR_READ_LEASE_IN_MINUTES,
      ),
    });

    if (claimed) {
      await HolidayCalendarService.updateColumnsByIdWithoutHooks({
        id: data.id,
        data: {
          lastReadAttemptAt: data.now,
        },
        skipUpdateDateColumn: true,
      });
    }

    return claimed;
  }

  // Reads one claimed calendar and writes what happened.
  @CaptureSpan()
  public static async readCalendar(
    id: ObjectID,
  ): Promise<HolidayCalendarReadOutcome> {
    const calendar: HolidayCalendar | null =
      await HolidayCalendarService.findOneById({
        id: id,
        select: {
          _id: true,
          projectId: true,
          calendarUrl: true,
          contentDigest: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!calendar || !calendar.projectId) {
      return { read: false, error: null, changed: false };
    }

    if (!calendar.calendarUrl) {
      // No link to read: none is due again until one is added.
      await HolidayCalendarService.updateColumnsByIdWithoutHooks({
        id: id,
        data: {
          nextReadAt: null as unknown as Date,
        },
        skipUpdateDateColumn: true,
      });

      return { read: false, error: null, changed: false };
    }

    const link: string = calendar.calendarUrl;
    const fetched: ExternalCalendarFetchResult = await this.steps.fetch(link);
    const now: Date = OneUptimeDate.getCurrentDate();

    if (!fetched.ok) {
      await this.writeFailure({
        id: id,
        now: now,
        error: fetched.error,
        httpStatus: fetched.httpStatus,
      });

      return { read: true, error: fetched.error, changed: false };
    }

    const expanded: ExternalCalendarExpansionResult = await this.steps.expand(
      fetched.body,
      now,
    );

    if (!expanded.ok) {
      await this.writeFailure({
        id: id,
        now: now,
        error: expanded.error,
        httpStatus: null,
      });

      return { read: true, error: expanded.error, changed: false };
    }

    const holidays: Array<NamedHoliday> = HolidayCalendarUtil.fromCalendarEvents(
      {
        events: expanded.events,
        today: moment.utc(now).format(HOLIDAY_DATE_FORMAT),
      },
    ).holidays;

    const digest: string = this.getContentDigest(holidays);

    if (digest === calendar.contentDigest) {
      // The same holidays as the last read: it worked, and nothing changes.
      await HolidayCalendarService.updateColumnsByIdWithoutHooks({
        id: id,
        data: this.getSuccessColumns(now),
      });

      return { read: true, error: null, changed: false };
    }

    /*
     * The link may have been replaced or removed while it was read: what it
     * gave is then not the calendar's any more.
     */
    const current: HolidayCalendar | null =
      await HolidayCalendarService.findOneById({
        id: id,
        select: {
          _id: true,
          calendarUrl: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!current || current.calendarUrl !== link) {
      return { read: false, error: null, changed: false };
    }

    await HolidayService.replaceLinkHolidaysOfCalendar({
      projectId: calendar.projectId,
      calendarId: id,
      holidays: holidays,
    });

    await HolidayCalendarService.updateColumnsByIdWithoutHooks({
      id: id,
      data: {
        ...this.getSuccessColumns(now),
        contentDigest: digest,
      },
    });

    await HolidayService.tellCalendarsChanged({
      holidayCalendarIds: [id],
      projectId: calendar.projectId,
    });

    return { read: true, error: null, changed: true };
  }

  private static getSuccessColumns(now: Date): {
    lastReadAt: Date;
    lastReadAttemptAt: Date;
    lastReadError: string;
    lastReadHttpStatus: number;
    nextReadAt: Date;
  } {
    return {
      lastReadAt: now,
      lastReadAttemptAt: now,
      lastReadError: null as unknown as string,
      lastReadHttpStatus: null as unknown as number,
      nextReadAt: HolidayCalendarUtil.getNextReadAt({
        readAt: now,
        failed: false,
      }),
    };
  }

  private static async writeFailure(data: {
    id: ObjectID;
    now: Date;
    error: ExternalCalendarReadError;
    httpStatus: number | null;
  }): Promise<void> {
    await HolidayCalendarService.updateColumnsByIdWithoutHooks({
      id: data.id,
      data: {
        lastReadAttemptAt: data.now,
        lastReadError: data.error,
        lastReadHttpStatus: data.httpStatus as number,
        nextReadAt: HolidayCalendarUtil.getNextReadAt({
          readAt: data.now,
          failed: true,
        }),
      },
    });
  }
}
