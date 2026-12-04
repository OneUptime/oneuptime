import { FindWhereProperty } from "../../../Types/BaseDatabase/Query";
import nextQueryParameterName from "../../Types/Database/QueryParameterName";
import { Raw } from "typeorm";

/*
 * WHEN THE SWEEP LOOKS FOR A DOMAIN'S CNAME RECORD (#12165).
 *
 * The status page, dashboard and form domain sweeps checked every domain
 * whose CNAME record was not verified yet on every run, every 15 minutes,
 * forever: a domain someone typed and never pointed at OneUptime was looked
 * up 96 times a day - a DNS lookup and up to two requests to its
 * verification address each time - and the same "not found" written back
 * to its row.
 *
 * Now how often a domain is checked depends on how long the sweep has been
 * looking for its record: since its row last changed (updatedAt). Nothing
 * else writes the row of a domain whose record was never found but these:
 * adding or editing the domain, a check that finds the record, a check
 * that finds it gone from a domain that had it, and Verify or Check now,
 * which write what they find. The sweep's own checks write only a change.
 * So the time since the row last changed is the time the record has been
 * missing, or since someone last asked:
 *
 *   - in the first hour, on every run: every 15 minutes;
 *   - in the first day, on the first run of each hour;
 *   - in the first 30 days, once a day: on the first run of the hour of
 *     the day it started in;
 *   - after that, once a week: on that run, on the weekday it started on.
 *
 * No column keeps this schedule, so a check whose answer is the one the
 * row already holds writes nothing. The hour and the weekday a domain
 * started in spread its daily and weekly checks over the day and the
 * week. Verify and Check now look at once, whatever the schedule, and a
 * domain that fails either starts again at every 15 minutes. A write this
 * list does not name would only start the schedule again: more checks,
 * never fewer.
 *
 * isDue says it in TypeScript; dueOn says the same as a condition on the
 * column, so the sweep reads only the domains it checks.
 */

// How often the sweeps run (their crons' EVERY_FIFTEEN_MINUTE).
export const CNAME_CHECK_RUN_INTERVAL_IN_MINUTES: number = 15;

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

// From then on, a domain is checked once a day; after the last, once a week.
export const CNAME_CHECK_HOURLY_AFTER_IN_MS: number = HOUR_IN_MS;
export const CNAME_CHECK_DAILY_AFTER_IN_MS: number = DAY_IN_MS;
export const CNAME_CHECK_WEEKLY_AFTER_IN_MS: number = 30 * DAY_IN_MS;

function before(date: Date, ms: number): Date {
  return new Date(date.getTime() - ms);
}

export default class CnameCheckSchedule {
  /*
   * Whether a run at runAt is the first of its hour: the one that checks
   * the domains checked once an hour, a day or a week.
   */
  public static isFirstRunOfHour(runAt: Date): boolean {
    return runAt.getUTCMinutes() < CNAME_CHECK_RUN_INTERVAL_IN_MINUTES;
  }

  // Whether the sweep's run at runAt checks a domain looked for since `since`.
  public static isDue(data: { since: Date; runAt: Date }): boolean {
    const lookingFor: number = data.runAt.getTime() - data.since.getTime();

    if (lookingFor < CNAME_CHECK_HOURLY_AFTER_IN_MS) {
      return true;
    }

    if (!CnameCheckSchedule.isFirstRunOfHour(data.runAt)) {
      return false;
    }

    if (lookingFor < CNAME_CHECK_DAILY_AFTER_IN_MS) {
      return true;
    }

    if (data.since.getUTCHours() !== data.runAt.getUTCHours()) {
      return false;
    }

    if (lookingFor < CNAME_CHECK_WEEKLY_AFTER_IN_MS) {
      return true;
    }

    return data.since.getUTCDay() === data.runAt.getUTCDay();
  }

  /*
   * isDue as a condition on the updatedAt column, for the sweep's run at
   * runAt. Hours and weekdays are UTC's on both sides.
   */
  public static dueOn(runAt: Date): FindWhereProperty<any> {
    if (!CnameCheckSchedule.isFirstRunOfHour(runAt)) {
      const hourAgo: string = nextQueryParameterName();

      return Raw(
        (alias: string) => {
          return `(${alias} > :${hourAgo})`;
        },
        {
          [hourAgo]: before(runAt, CNAME_CHECK_HOURLY_AFTER_IN_MS),
        },
      );
    }

    const dayAgo: string = nextQueryParameterName();
    const monthAgo: string = nextQueryParameterName();
    const hour: string = nextQueryParameterName();
    const weekday: string = nextQueryParameterName();

    return Raw(
      (alias: string) => {
        const inUtc: string = `(${alias} AT TIME ZONE 'UTC')`;

        return (
          `(${alias} > :${dayAgo} OR (` +
          `EXTRACT(HOUR FROM ${inUtc}) = :${hour} AND (` +
          `${alias} > :${monthAgo} OR EXTRACT(DOW FROM ${inUtc}) = :${weekday})))`
        );
      },
      {
        [dayAgo]: before(runAt, CNAME_CHECK_DAILY_AFTER_IN_MS),
        [monthAgo]: before(runAt, CNAME_CHECK_WEEKLY_AFTER_IN_MS),
        [hour]: runAt.getUTCHours(),
        [weekday]: runAt.getUTCDay(),
      },
    );
  }
}
