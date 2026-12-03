import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import GitHubRunOutcomeSweep from "Common/Server/Utils/CodeRepository/GitHub/GitHubRunOutcomeSweep";
import OneUptimeDate from "Common/Types/Date";

/**
 * Tells a GitHub thread how its run turned out.
 *
 * A run started from GitHub owes the person who asked exactly one answer, and
 * this is the only thing that delivers it. That is on purpose. A run reaches a
 * terminal state from five different places — the worker reporting in, the
 * stale-heartbeat sweeper, the orphaned-queue sweeper, the claim-time
 * executability guard, and an explicit cancel — and posting from each of them
 * would mean the reply is missing in precisely the cases where something went
 * wrong and the user most needs to hear it. Sweeping for terminal-but-unreported
 * runs covers every one of those paths, including any added later.
 *
 * It is also what makes a GitHub outage survivable: `reportedToGitHubAt` is
 * only written after GitHub accepts the write, so a failed post is simply
 * tried again, a little later each time, instead of being lost; a post GitHub
 * refuses for good is not tried again (#12613, GitHubRunOutcomeSweep).
 *
 * The cost is up to a minute of latency on the final comment, against runs
 * that take minutes to tens of minutes. That is not a trade worth complicating
 * five call sites for.
 *
 * A tick reads only the runs still owed an answer and due a try, the longest
 * waiting first, through a partial index of exactly those runs (#12369,
 * GitHubRunReply.findRunsAwaitingReport): once every run is answered, it reads
 * nothing, however many runs the day had.
 */
RunCron(
  "AIAgent:ReportGitHubRunOutcomes",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
  },
  async () => {
    await GitHubRunOutcomeSweep.sweepOnce({
      now: OneUptimeDate.getCurrentDate(),
    });
  },
);
