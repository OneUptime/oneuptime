import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import MonitorCriteriaInstance, {
  MonitorCriteriaInstanceType,
} from "../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../Types/Monitor/MonitorSteps";
import RestrictionTimes, {
  WeeklyResctriction,
} from "../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../Types/OnCallDutyPolicy/WorkingHours";

/*
 * A MONITOR CRITERIA'S ACTIVE HOURS ARE ON THE DAYS THEY NAME (#11522).
 *
 * A criteria judged only on certain days and times keeps them as an on-call
 * rule's working hours are kept (MonitorCriteriaInstance.activeHours, a
 * RestrictionTimes, read in activeHoursTimezone), and they were read the
 * same wrong way: a weekly window that named Monday with a time on a
 * Wednesday, written through the API, Terraform or the MCP server, judged
 * the criteria on Wednesdays, and nothing said so.
 *
 * So the steps a monitor's or a template's write leaves are held to their
 * days here, criteria by criteria, in each criteria's own zone, by the rule
 * schedule layers and on-call rules are held to
 * (WeeklyWindowDays.holdWrittenValueToTheirDays):
 *
 *   - a time on another day than its window names is refused with a 400
 *     that names the criteria, the window and a time on the named day to
 *     send - before anything is written;
 *   - a day a window leaves out is filled in from its time, in place, and
 *     every other key and time stays as sent (Terraform compares what it
 *     sent with what it reads back);
 *   - a window the monitor or its template holds already, in any of their
 *     criteria - read in the zone it is in, or moved to the zone the write
 *     gives the criteria, as the criteria form moves it - is not judged
 *     again, so a save that does not touch the hours, a template's sync and
 *     a monitor made from a template are never refused for a window stored
 *     before this, which the criteria form marks to be checked.
 *
 * Hours in no zone OneUptime knows are left to the criteria's own check,
 * which refuses them (MonitorCriteriaInstance.getActiveHoursError).
 */

// What a refusal of a window's day says the rule is (WeeklyWindowDays).
export const ACTIVE_HOURS_DAYS_RULE: string =
  "A window of active hours is on the days it names";

// Whose zone a refusal names.
export const ACTIVE_HOURS_TIMEZONE_OWNER: string = "the criteria's";

// How a refusal names the hours: the criteria's key, as an API write sends it.
export const ACTIVE_HOURS_FIELD_NAME: string = "activeHours";

// One criteria's hours a write may send back unjudged, with their zone.
interface HeldHours {
  hours: RestrictionTimes | JSONObject;
  timezone: string | undefined;
}

export default class MonitorStepsActiveHoursDays {
  /*
   * The steps' active hours, held to their days, with the days they leave
   * out filled in on the steps themselves. heldBefore: the steps the
   * monitor or template holds now, and its template's - any whose windows
   * are not judged again.
   */
  public static holdToTheirDays(data: {
    monitorSteps: MonitorSteps;
    heldBefore?:
      | Array<MonitorSteps | JSONObject | null | undefined>
      | undefined;
  }): void {
    const held: Array<HeldHours> = MonitorStepsActiveHoursDays.readHeldHours(
      data.heldBefore || [],
    );

    for (const criteria of MonitorStepsActiveHoursDays.readCriteria(
      data.monitorSteps,
    )) {
      MonitorStepsActiveHoursDays.holdCriteriaToItsDays(criteria, held);
    }
  }

  /*
   * Whether the steps' active hours are held to their days as sent - every
   * window on its days, or a day left out - without any held before. What
   * a write's check asks first, so it reads a template only for a window
   * refused as sent.
   */
  public static isHeldAsSent(monitorSteps: MonitorSteps): boolean {
    try {
      for (const criteria of MonitorStepsActiveHoursDays.readCriteria(
        monitorSteps,
      )) {
        MonitorStepsActiveHoursDays.checkCriteria(criteria, []);
      }
    } catch (err) {
      if (err instanceof BadDataException) {
        return false;
      }

      throw err;
    }

    return true;
  }

  // Every criteria of the steps with active hours.
  private static readCriteria(
    monitorSteps: MonitorSteps | JSONObject | null | undefined,
  ): Array<MonitorCriteriaInstanceType> {
    if (!monitorSteps) {
      return [];
    }

    let steps: Array<MonitorStep> = [];

    try {
      steps =
        MonitorSteps.fromJSON(monitorSteps as MonitorSteps | JSONObject).data
          ?.monitorStepsInstanceArray || [];
    } catch {
      return [];
    }

    const criteria: Array<MonitorCriteriaInstanceType> = [];

    for (const step of steps) {
      for (const instance of step?.data?.monitorCriteria?.data
        ?.monitorCriteriaInstanceArray || []) {
        if (
          instance?.data &&
          MonitorCriteriaInstance.hasActiveHours(instance.data)
        ) {
          criteria.push(instance.data);
        }
      }
    }

    return criteria;
  }

  // The active hours of every criteria the steps held before, with their zones.
  private static readHeldHours(
    heldBefore: Array<MonitorSteps | JSONObject | null | undefined>,
  ): Array<HeldHours> {
    const held: Array<HeldHours> = [];

    for (const steps of heldBefore) {
      for (const criteria of MonitorStepsActiveHoursDays.readCriteria(steps)) {
        held.push({
          hours: criteria.activeHours as RestrictionTimes | JSONObject,
          timezone: criteria.activeHoursTimezone,
        });
      }
    }

    return held;
  }

  /*
   * One criteria's hours held to their days in its zone: refused, or the
   * value to store.
   */
  private static checkCriteria(
    criteria: MonitorCriteriaInstanceType,
    held: Array<HeldHours>,
  ): unknown {
    const timezone: string | undefined = criteria.activeHoursTimezone;

    if (!WorkingHours.isKnownTimezone(timezone)) {
      return criteria.activeHours;
    }

    const heldWindows: Array<WeeklyResctriction> = [];

    for (const hours of held) {
      heldWindows.push(
        ...WeeklyWindowDays.getWindowsHeldBefore({
          stored: hours.hours,
          storedTimezone: hours.timezone,
          timezone: timezone,
        }),
      );
    }

    try {
      return WeeklyWindowDays.holdWrittenValueToTheirDays(
        criteria.activeHours,
        {
          timezone: timezone!.trim(),
          storedWindows: heldWindows,
          fieldName: ACTIVE_HOURS_FIELD_NAME,
          timezoneOwner: ACTIVE_HOURS_TIMEZONE_OWNER,
          daysRule: ACTIVE_HOURS_DAYS_RULE,
        },
      );
    } catch (err) {
      if (err instanceof BadDataException) {
        // Which criteria's hours, in a sentence, then the refusal's own: what is wrong and what to write instead.
        throw new BadDataException(
          `The active hours of criteria "${criteria.name}" were not saved. ${err.message}`,
        );
      }

      throw err;
    }
  }

  private static holdCriteriaToItsDays(
    criteria: MonitorCriteriaInstanceType,
    held: Array<HeldHours>,
  ): void {
    const toStore: unknown = MonitorStepsActiveHoursDays.checkCriteria(
      criteria,
      held,
    );

    if (toStore !== criteria.activeHours) {
      criteria.activeHours = toStore as RestrictionTimes | JSONObject;
    }
  }
}
