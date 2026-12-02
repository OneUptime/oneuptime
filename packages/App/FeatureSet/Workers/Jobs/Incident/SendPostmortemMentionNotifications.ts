import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import PostmortemMentionNotifications from "Common/Server/Utils/Incident/PostmortemMentionNotifications";

/*
 * THE PEOPLE A COMMENT ON A POSTMORTEM MENTIONS, TOLD (#12074).
 *
 * A comment that mentions someone - written, or edited to mention someone
 * new - is marked as having mentions to tell. Once a minute the comments so
 * marked are taken, each by one run alone and marked told before anything
 * is sent, and the people they mention newly are told through their
 * notification settings (PostmortemMentionNotifications): members of the
 * project who can read the incident, never the person who wrote it.
 */

// The most comments one run takes; the rest are taken the next minute.
export const MAX_COMMENTS_PER_RUN: number = 200;

RunCron(
  "PostmortemComment:SendMentionNotifications",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (): Promise<void> => {
    await PostmortemMentionNotifications.sendPendingCommentMentions(
      MAX_COMMENTS_PER_RUN,
    );
  },
);
