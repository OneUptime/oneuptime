/*
 * A page measured during service hours (the query's serviceHours=1), as the
 * server sends one (#1599): a shop in Detroit, open Monday to Saturday from
 * 08:00 to 20:00 but for Labor Day. The page's settings say the hours, and
 * each monitor's days, cut in the shop's time zone, count the time inside
 * them alone: `serviceSeconds` is how much of a day that is, 0 on a closed
 * one, and is left out before anything was recorded.
 */
import WorkingHours from "Common/Types/OnCallDutyPolicy/WorkingHours";
import DayUptimeGraphUtil from "Common/Utils/Uptime/DayUptimeGraphUtil";

const HOUR = 60 * 60 * 1000;
const TIMEZONE = "America/Detroit";
const OPENS_AT = 8;
const CLOSES_AT = 20;
const LABOR_DAY = {
  name: "Labor Day",
  startsOn: "2026-09-07",
  endsOn: "2026-09-07",
};

const hours = WorkingHours.fromRows({
  rows: [{ days: [0, 1, 2, 3, 4, 5], from: "08:00", to: "20:00" }],
  timezone: TIMEZONE,
});

export const SERVICE_HOURS = {
  serviceHours: hours.toJSON(),
  serviceHoursTimezone: TIMEZONE,
  // Which calendar the holidays are from is not said.
  serviceHoursExceptHolidays: true,
};

const secondsShared = (from, to, otherFrom, otherTo) => {
  return Math.max(0, Math.min(to, otherTo) - Math.max(from, otherFrom)) / 1000;
};

/*
 * The days of each monitor from its timeline rows, for the days between
 * `start` and `now`. The clocks change on Sundays, when the shop is closed,
 * so its hours are the same distance from midnight on every open day.
 */
export const dailyAggregateInServiceHours = ({
  monitors,
  timelines,
  start,
  now,
}) => {
  const days = DayUptimeGraphUtil.getDays({
    startDate: new Date(start),
    endDate: new Date(now),
    timezone: TIMEZONE,
  });

  const bucketOf = (rows, day, index) => {
    const midnight = day.startOfDay.getTime();
    const nextDay = days[index + 1]?.startOfDay.getTime() ?? now;
    const from = Math.max(midnight, start);
    const isOpen = WorkingHours.isWithin({
      hours,
      timezone: TIMEZONE,
      at: new Date(midnight + 12 * HOUR),
      holidays: [LABOR_DAY],
    });
    const opens = Math.max(midnight + OPENS_AT * HOUR, from);
    const closes = isOpen
      ? Math.min(midnight + CLOSES_AT * HOUR, nextDay)
      : opens;
    const secondsIn = {};

    for (const row of rows) {
      const seconds = secondsShared(
        row.startsAt.getTime(),
        row.endsAt?.getTime() ?? now,
        opens,
        closes,
      );

      if (seconds > 0) {
        const statusId = row.monitorStatusId.toString();
        secondsIn[statusId] = (secondsIn[statusId] || 0) + seconds;
      }
    }

    const isRecorded = rows.some((row) => {
      return row.startsAt.getTime() < nextDay;
    });

    return {
      bucketStart: new Date(from).toISOString(),
      bucketEnd: new Date(nextDay).toISOString(),
      daySeconds: (nextDay - from) / 1000,
      coveredSeconds: Object.values(secondsIn).reduce((sum, seconds) => {
        return sum + seconds;
      }, 0),
      statusDurations: Object.entries(secondsIn).map(([statusId, seconds]) => {
        return { monitorStatusId: statusId, seconds };
      }),
      ...(isRecorded
        ? { serviceSeconds: secondsShared(opens, closes, from, nextDay) }
        : {}),
    };
  };

  return {
    monitors: monitors.map((monitor) => {
      const rows = timelines.filter((row) => {
        return row.monitorId.toString() === monitor.id.toString();
      });

      return {
        monitorId: monitor.id.toString(),
        buckets: days.map((day, index) => {
          return bucketOf(rows, day, index);
        }),
      };
    }),
    isComplete: true,
    completeFrom: null,
    timezone: TIMEZONE,
  };
};
