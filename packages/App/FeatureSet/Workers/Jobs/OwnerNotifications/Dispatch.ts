import RunCron from "../../Utils/Cron";
import OwnerNotificationDispatch from "../../Utils/OwnerNotificationDispatch";
import { OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME } from "../../Utils/OwnerNotificationJobs";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

/*
 * Every minute, the owner notification jobs that have something to tell -
 * a new owner, a record created, a note, a state change, a reminder due, a
 * notification a stopped run left part way - each queued to run, in one
 * look for all 65 of them (Utils/OwnerNotificationJobs, #12153). The jobs
 * have no schedules of their own.
 */
RunCron(
  OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (): Promise<void> => {
    await OwnerNotificationDispatch.dispatch({
      now: OneUptimeDate.getCurrentDate(),
    });
  },
);
