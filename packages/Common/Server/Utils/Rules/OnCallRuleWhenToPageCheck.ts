import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import {
  AI_HOLD_TIME_MAX_IN_MINUTES,
  AI_HOLD_TIME_MIN_IN_MINUTES,
} from "../../../Types/OnCallDutyPolicy/OnCallPolicyAiHold";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import RestrictionTimes, {
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import DatabaseService from "../../Services/DatabaseService";
import CreateBy from "../../Types/Database/CreateBy";
import UpdateBy from "../../Types/Database/UpdateBy";

/*
 * WHAT AN ON-CALL RULE MAY SAY ABOUT WHEN IT PAGES (OnCallRuleWhenToPage).
 *
 * A rule that pages only during working hours needs hours that open - a
 * daily window that does not end where it starts, or at least one weekly
 * window - in a time zone OneUptime knows. Hours that never open would hold
 * a page for a moment that never comes; the rule engines page right away
 * rather than lose it (OnCallRulePagingHold), but a rule should never be
 * saved that way: an alert, incident or episode rule's create and update
 * are refused, in the words the form shows (WorkingHours.getProblem).
 *
 * An update is judged as the rules it writes will be: what it writes over
 * each rule as stored, so switching a rule with hours to Working Hours, or
 * changing only its time zone, is judged with the hours it has.
 *
 * After OneUptime AI (OnCallPolicyAiHold) is for alert and incident rules:
 * OneUptime AI investigates alerts and incidents, not episodes, so an
 * episode rule's write that names it is refused. A hold time a write names
 * is whole minutes within its bounds.
 *
 * WORKING HOURS ARE ON THE DAYS THEY NAME (#11522). A weekly window of the
 * hours is { startDay, startTime, endDay, endTime }, and the hours were
 * read on the days their times fall on in the rule's zone: a write that
 * named Monday with a time on a Wednesday held its pages until Wednesday,
 * and nothing said so. So, as a schedule layer's windows are (#11455):
 *
 *   - Hours a write sends are held to their days in the rule's time zone -
 *     the one it writes, else the one the rule has
 *     (WeeklyWindowDays.holdWrittenValueToTheirDays): a time on another day
 *     than its window names is refused with a 400 that names the window and
 *     a time on the named day to send; a day left out is filled in from its
 *     time; a window the rule holds already is not judged again - as stored,
 *     or moved to the zone the write gives the rule, as the Dashboard's form
 *     moves it (WeeklyWindowDays.getWindowsHeldBefore). Hours in no zone
 *     OneUptime knows are on no clock to hold them to: a rule that waits for
 *     them is refused for its zone instead.
 *   - A write that gives the rule another zone and leaves its hours as they
 *     are keeps them on the clock (WeeklyWindowDays.moveWindowsToTimezone),
 *     as the form does, and as a schedule's zone change does: 09:00 to 17:00
 *     in London is 09:00 to 17:00 in New York, on the same days, rather
 *     than its moments read there. A rule given its first zone keeps the
 *     moments it has: they were never read on a clock.
 */

// What a rule says about when it pages, as a write may carry it.
interface WhenToPageValues {
  whenToPage?: OnCallRuleWhenToPage | string | null | undefined;
  workingHours?: RestrictionTimes | JSONObject | null | undefined;
  workingHoursTimezone?: string | null | undefined;
}

const WHEN_TO_PAGE_COLUMNS: Array<keyof WhenToPageValues> = [
  "whenToPage",
  "workingHours",
  "workingHoursTimezone",
];

// What the rule's kind lets it say: After OneUptime AI, for alerts and incidents.
export interface OnCallRuleWhenToPageOptions {
  allowsOneUptimeAI: boolean;
}

export const ONEUPTIME_AI_NOT_FOR_EPISODES_MESSAGE: string =
  "After OneUptime AI is for alert and incident on-call rules: OneUptime AI investigates alerts and incidents, not episodes.";

export const AI_HOLD_TIME_OUT_OF_BOUNDS_MESSAGE: string = `OneUptime AI Hold Time In Minutes is a whole number from ${AI_HOLD_TIME_MIN_IN_MINUTES} to ${AI_HOLD_TIME_MAX_IN_MINUTES}.`;

// What a refusal of a window's day says the rule is (WeeklyWindowDays).
export const WORKING_HOURS_DAYS_RULE: string =
  "A window of working hours is on the days it names";

// Whose zone a refusal names.
export const WORKING_HOURS_TIMEZONE_OWNER: string = "the rule's";

// How a refusal names the hours: the column, as an API write sends it.
export const WORKING_HOURS_FIELD_NAME: string = "workingHours";

export const WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE: string =
  "This update writes working hours to on-call rules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay.";

export const WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE: string =
  "This update gives on-call rules with different working hours a new time zone, which keeps each rule's hours on its clock. Change each rule's time zone on its own, or send workingHours with it.";

export default class OnCallRuleWhenToPageCheck {
  // A new rule, as its create writes it.
  public static checkCreate<TModel extends BaseModel>(
    createBy: CreateBy<TModel>,
    options?: OnCallRuleWhenToPageOptions | undefined,
  ): void {
    this.checkAiHoldTime(createBy.data);

    const written: WhenToPageValues = this.read(createBy.data);

    this.check(written, options);

    // Each weekly window on the days it names, in the rule's zone (#11522).
    if (written.workingHours !== undefined && written.workingHours !== null) {
      const hours: unknown = this.holdHoursToTheirDays({
        hours: written.workingHours,
        timezone: written.workingHoursTimezone,
        heldBefore: [],
      });

      if (hours !== written.workingHours) {
        (createBy.data as unknown as Record<string, unknown>)["workingHours"] =
          hours;
      }
    }
  }

  /*
   * An update, as each rule it writes will be. The rules are read only when
   * what it writes does not say enough on its own: it writes when to page,
   * or the hours, without the rest - or it writes hours, whose days are
   * judged against the windows each rule holds, or a zone alone, which
   * moves the hours each rule holds.
   */
  public static async checkUpdate<TModel extends BaseModel>(data: {
    service: DatabaseService<TModel>;
    updateBy: UpdateBy<TModel>;
    options?: OnCallRuleWhenToPageOptions | undefined;
  }): Promise<void> {
    this.checkAiHoldTime(data.updateBy.data);

    const written: WhenToPageValues = this.read(data.updateBy.data);

    const writes: Array<keyof WhenToPageValues> = WHEN_TO_PAGE_COLUMNS.filter(
      (column: keyof WhenToPageValues): boolean => {
        return written[column] !== undefined;
      },
    );

    if (writes.length === 0) {
      return;
    }

    const isHoursWritten: boolean =
      written.workingHours !== undefined && written.workingHours !== null;

    // A zone OneUptime knows, written without the hours: they move to it.
    const isZoneWrittenAlone: boolean =
      written.workingHours === undefined &&
      written.workingHoursTimezone !== undefined &&
      WorkingHours.isKnownTimezone(written.workingHoursTimezone);

    // Right away, or a value it cannot be - or all of it: judged as written.
    const isJudgedAsWritten: boolean =
      (written.whenToPage !== undefined &&
        written.whenToPage !== null &&
        written.whenToPage !== OnCallRuleWhenToPage.WorkingHours) ||
      writes.length === WHEN_TO_PAGE_COLUMNS.length;

    if (isJudgedAsWritten && !isZoneWrittenAlone) {
      this.check(written, data.options);

      /*
       * Hours written with their zone, whose days all agree, need nothing
       * of the rules either: only a window refused as sent is looked for
       * among the windows the rules hold already.
       */
      if (!isHoursWritten || this.holdAsWritten(data.updateBy, written)) {
        return;
      }
    }

    /*
     * The rules as stored, read the way every hook reads the rows of an
     * update it judges: the rows the update writes, and the update held to
     * them (DatabaseService.findRowsAndHoldUpdateToThem), so the rules judged
     * are the rules written.
     */
    const stored: Array<TModel> =
      await data.service.findRowsAndHoldUpdateToThem(data.updateBy, {
        whenToPage: true,
        workingHours: true,
        workingHoursTimezone: true,
      } as never);

    const rules: Array<WhenToPageValues> = stored.map(
      (rule: TModel): WhenToPageValues => {
        return this.read(rule);
      },
    );

    if (isZoneWrittenAlone) {
      this.keepHoursOnTheClock({
        updateBy: data.updateBy,
        rules: rules,
        timezone: written.workingHoursTimezone!,
      });
    }

    const toWrite: WhenToPageValues = this.read(data.updateBy.data);

    if (isJudgedAsWritten) {
      // Judged above, unless the hours were moved to the zone just now.
      if (isZoneWrittenAlone) {
        this.check(toWrite, data.options);
      }
    } else {
      for (const current of rules) {
        this.check(
          {
            whenToPage:
              toWrite.whenToPage !== undefined
                ? toWrite.whenToPage
                : current.whenToPage,
            workingHours:
              toWrite.workingHours !== undefined
                ? toWrite.workingHours
                : current.workingHours,
            workingHoursTimezone:
              toWrite.workingHoursTimezone !== undefined
                ? toWrite.workingHoursTimezone
                : current.workingHoursTimezone,
          },
          data.options,
        );
      }
    }

    if (isHoursWritten) {
      this.holdWrittenHoursToTheirDays({
        updateBy: data.updateBy,
        written: written,
        rules: rules,
      });
    }
  }

  /*
   * Hours written with their zone, held to their days as sent: whether they
   * are, the days they leave out filled in. False when the zone is not
   * written, or a window is refused as sent - it may be one a rule holds
   * already, which only reading the rules tells.
   */
  private static holdAsWritten<TModel extends BaseModel>(
    updateBy: UpdateBy<TModel>,
    written: WhenToPageValues,
  ): boolean {
    if (written.workingHoursTimezone === undefined) {
      return false;
    }

    let held: unknown;

    try {
      held = this.holdHoursToTheirDays({
        hours: written.workingHours,
        timezone: written.workingHoursTimezone,
        heldBefore: [],
      });
    } catch (err) {
      if (err instanceof BadDataException) {
        return false;
      }

      throw err;
    }

    if (held !== written.workingHours) {
      (updateBy.data as unknown as Record<string, unknown>)["workingHours"] =
        held;
    }

    return true;
  }

  /*
   * The hours an update writes, held to their days in each rule's zone (the
   * one written, else the one it has), with the windows it holds already
   * left unjudged. One value is written to every rule, so a day left out
   * that reads otherwise in another of their zones is named, not guessed.
   */
  private static holdWrittenHoursToTheirDays<TModel extends BaseModel>(data: {
    updateBy: UpdateBy<TModel>;
    written: WhenToPageValues;
    rules: Array<WhenToPageValues>;
  }): void {
    let toStore: unknown = data.written.workingHours;
    let isFirst: boolean = true;

    for (const rule of data.rules) {
      const timezone: string | null | undefined =
        data.written.workingHoursTimezone !== undefined
          ? data.written.workingHoursTimezone
          : rule.workingHoursTimezone;

      const held: unknown = this.holdHoursToTheirDays({
        hours: data.written.workingHours,
        timezone: timezone,
        heldBefore: WeeklyWindowDays.getWindowsHeldBefore({
          stored: rule.workingHours,
          storedTimezone: rule.workingHoursTimezone,
          timezone: timezone,
        }),
      });

      if (!isFirst && JSON.stringify(held) !== JSON.stringify(toStore)) {
        throw new BadDataException(WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE);
      }

      toStore = held;
      isFirst = false;
    }

    if (toStore !== data.written.workingHours) {
      (data.updateBy.data as unknown as Record<string, unknown>)[
        "workingHours"
      ] = toStore;
    }
  }

  /*
   * A new zone written alone: each rule's hours keep their days and their
   * times of day on its clock, as the rule form moves them. A rule with no
   * hours, or whose hours were in no zone OneUptime knows - given its first
   * zone - keeps what it has. One value is written to every rule, so rules
   * whose hours would move to different hours are refused, to be changed
   * one at a time.
   */
  private static keepHoursOnTheClock<TModel extends BaseModel>(data: {
    updateBy: UpdateBy<TModel>;
    rules: Array<WhenToPageValues>;
    timezone: string;
  }): void {
    const moved: Array<RestrictionTimes | null> = data.rules.map(
      (rule: WhenToPageValues): RestrictionTimes | null => {
        const hours: RestrictionTimes | null = WorkingHours.toRestrictionTimes(
          rule.workingHours,
        );

        if (
          !hours ||
          !WorkingHours.isKnownTimezone(rule.workingHoursTimezone) ||
          rule.workingHoursTimezone!.trim() === data.timezone.trim()
        ) {
          return null;
        }

        return WorkingHours.moveToTimezone({
          hours: hours,
          fromTimezone: rule.workingHoursTimezone,
          toTimezone: data.timezone,
        });
      },
    );

    if (
      moved.every((hours: RestrictionTimes | null): boolean => {
        return hours === null;
      })
    ) {
      return;
    }

    const first: string = JSON.stringify(moved[0]?.toDatabaseJSON() || null);

    if (
      moved.some((hours: RestrictionTimes | null): boolean => {
        return JSON.stringify(hours?.toDatabaseJSON() || null) !== first;
      })
    ) {
      throw new BadDataException(WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE);
    }

    (data.updateBy.data as unknown as Record<string, unknown>)["workingHours"] =
      moved[0]!;
  }

  /*
   * Hours held to their days on a zone's clock (#11522), as they are to be
   * stored: as written, with any day left out filled in. Hours in no zone
   * OneUptime knows are on no clock to hold them to, and are left as they
   * are: a rule that waits for them is refused for its zone (getProblem).
   */
  private static holdHoursToTheirDays(data: {
    hours: unknown;
    timezone: string | null | undefined;
    heldBefore: Array<WeeklyResctriction>;
  }): unknown {
    if (!WorkingHours.isKnownTimezone(data.timezone)) {
      return data.hours;
    }

    return WeeklyWindowDays.holdWrittenValueToTheirDays(data.hours, {
      timezone: data.timezone!.trim(),
      storedWindows: data.heldBefore,
      fieldName: WORKING_HOURS_FIELD_NAME,
      timezoneOwner: WORKING_HOURS_TIMEZONE_OWNER,
      daysRule: WORKING_HOURS_DAYS_RULE,
    });
  }

  /*
   * A hold time a write names: whole minutes within the bounds, or empty for
   * the default (getAiHoldTimeInMinutes reads any stored value within them).
   */
  private static checkAiHoldTime(model: unknown): void {
    const value: unknown =
      model && typeof model === "object"
        ? (model as Record<string, unknown>)["aiHoldTimeInMinutes"]
        : undefined;

    if (
      value === undefined ||
      value === null ||
      (typeof value === "string" && value.trim() === "")
    ) {
      return;
    }

    // A form's number field may send its digits as text: "10" is 10.
    const minutes: unknown =
      typeof value === "string" ? Number(value.trim()) : value;

    if (
      typeof minutes !== "number" ||
      !Number.isInteger(minutes) ||
      minutes < AI_HOLD_TIME_MIN_IN_MINUTES ||
      minutes > AI_HOLD_TIME_MAX_IN_MINUTES
    ) {
      throw new BadDataException(AI_HOLD_TIME_OUT_OF_BOUNDS_MESSAGE);
    }
  }

  private static read(model: unknown): WhenToPageValues {
    const values: Record<string, unknown> =
      model && typeof model === "object"
        ? (model as Record<string, unknown>)
        : {};

    return {
      whenToPage: values["whenToPage"] as WhenToPageValues["whenToPage"],
      workingHours: values["workingHours"] as WhenToPageValues["workingHours"],
      workingHoursTimezone: values[
        "workingHoursTimezone"
      ] as WhenToPageValues["workingHoursTimezone"],
    };
  }

  private static check(
    rule: WhenToPageValues,
    options?: OnCallRuleWhenToPageOptions | undefined,
  ): void {
    const whenToPage: string =
      rule.whenToPage || OnCallRuleWhenToPage.RightAway;

    if (
      !(Object.values(OnCallRuleWhenToPage) as Array<string>).includes(
        whenToPage,
      )
    ) {
      throw new BadDataException(
        `When to Page is ${Object.values(OnCallRuleWhenToPage)
          .map((value: string): string => {
            return `"${value}"`;
          })
          .join(" or ")}.`,
      );
    }

    if (
      whenToPage === OnCallRuleWhenToPage.AfterOneUptimeAI &&
      !options?.allowsOneUptimeAI
    ) {
      throw new BadDataException(ONEUPTIME_AI_NOT_FOR_EPISODES_MESSAGE);
    }

    if (whenToPage !== OnCallRuleWhenToPage.WorkingHours) {
      return;
    }

    const problem: string | null = WorkingHours.getProblem({
      hours: rule.workingHours,
      timezone: rule.workingHoursTimezone,
    });

    if (problem) {
      throw new BadDataException(problem);
    }
  }
}
