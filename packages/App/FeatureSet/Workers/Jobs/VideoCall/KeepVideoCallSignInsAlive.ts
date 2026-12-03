import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_DAY } from "Common/Utils/CronTime";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import VideoCallOAuthTokenStore from "Common/Server/Utils/VideoCall/OAuth/VideoCallOAuthTokenStore";

/*
 * A video call connection made by signing in to Zoom, Google or Microsoft
 * holds a refresh token that expires when it goes unused - after 90 days
 * for Zoom and Microsoft, six months for Google - and a project can easily
 * go that long without an incident. So every sign-in not refreshed for a
 * week is refreshed here, and one that can no longer be shows its error on
 * its connections today rather than at the next incident.
 *
 * No sign-in is started once the run's time limit has passed, and the next
 * run starts with the sign-ins this one did not reach (JobRotation, #12154).
 */
export const KEEP_VIDEO_CALL_SIGN_INS_ALIVE_JOB_NAME: string =
  "VideoCall:KeepVideoCallSignInsAlive";

export const KEEP_VIDEO_CALL_SIGN_INS_ALIVE_TIME_LIMIT_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(30);

RunCron(
  KEEP_VIDEO_CALL_SIGN_INS_ALIVE_JOB_NAME,
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: KEEP_VIDEO_CALL_SIGN_INS_ALIVE_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    await VideoCallOAuthTokenStore.keepAllAlive({
      jobRun: {
        jobName: KEEP_VIDEO_CALL_SIGN_INS_ALIVE_JOB_NAME,
        deadline: deadline,
      },
    });
  },
);
