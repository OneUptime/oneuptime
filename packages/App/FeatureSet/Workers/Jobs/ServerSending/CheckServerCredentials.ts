import RunCron from "../../Utils/Cron";
import ServerCredentialsCheckService, {
  SERVER_CREDENTIALS_CHECK_JOB_NAME,
  SERVER_CREDENTIALS_CHECK_JOB_TIMEOUT_MS,
} from "../../../Notification/Services/ServerCredentialsCheckService";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * Asks each of the server's own sending channels' providers whether they
 * still take its credentials, without sending anything (#12949): once a
 * day, within five minutes of a channel's settings being saved, and every
 * hour while a check finds them refused.
 *
 * Everything that decides anything lives in
 * Notification/Services/ServerCredentialsCheckService. This file only says
 * when it runs.
 *
 * Every five minutes: a run with nothing due is one read of the server's
 * settings. Not on startup: what was due during a restart is checked by
 * the next run.
 */
RunCron(
  SERVER_CREDENTIALS_CHECK_JOB_NAME,
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: SERVER_CREDENTIALS_CHECK_JOB_TIMEOUT_MS,
  },
  async () => {
    await ServerCredentialsCheckService.checkDue();
  },
);
