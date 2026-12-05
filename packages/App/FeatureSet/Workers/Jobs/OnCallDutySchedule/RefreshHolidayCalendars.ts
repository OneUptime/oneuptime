import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import HolidayCalendarRefresher from "Common/Server/Utils/OnCall/HolidayCalendarRefresher";

/*
 * The links of the holiday calendars (On-Call Duty > Holiday Calendars,
 * #12639). Every minute, each calendar whose link is due - a new link at
 * once, then once a day, an hour after a read that failed - is read through
 * the egress guard and worked out in a worker thread, and its all-day events
 * kept as the calendar's holidays: one at a time, batch after batch for at
 * most 45 seconds (HolidayCalendarRefresher).
 */
RunCron(
  "OnCallDutySchedule:RefreshHolidayCalendars",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    await HolidayCalendarRefresher.readDueCalendars();
  },
);
