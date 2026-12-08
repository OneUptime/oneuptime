import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import runEpisodeInactivityResolve, {
  EpisodeInactivityResolveKind,
  EpisodeInactivityResolveResult,
} from "../../Utils/EpisodeInactivityResolve";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import AlertEpisodeService from "Common/Server/Services/AlertEpisodeService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "Common/Server/Utils/Episode/EpisodeMembershipLock";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { EPISODE_RESOLVED_NO_NEW_ALERT } from "Common/Utils/Monitor/StatusChangeNotes";

/*
 * Open alert episodes of a grouping rule that resolves quiet episodes are
 * resolved, with every alert still open in them, once no new alert has
 * joined them for the rule's inactivity timeout (EpisodeInactivityResolve,
 * which IncidentEpisode:ResolveInactiveEpisodes shares). Every such
 * episode, a page at a time; episodes of rules without the timeout are
 * never read.
 */
export const ALERT_EPISODE_RESOLVE_INACTIVE: EpisodeInactivityResolveKind = {
  jobName: "AlertEpisode:ResolveInactiveEpisodes",
  memberName: "alert",
  tables: {
    episodeTable: "AlertEpisode",
    episodeRuleColumn: "alertGroupingRuleId",
    episodeLastMemberAddedColumn: "lastAlertAddedAt",
    ruleTable: "AlertGroupingRule",
  },
  query: async (
    sql: string,
    params: Array<unknown>,
  ): Promise<Array<unknown>> => {
    return await AlertEpisodeService.getRepository().manager.query(sql, params);
  },
  resolveEpisode: async (episodeId: ObjectID): Promise<void> => {
    await AlertEpisodeService.resolveEpisode(
      episodeId,
      undefined, // No user - auto-resolved due to inactivity
      true, // Cascade to alerts - resolve all member alerts as well
      EPISODE_RESOLVED_NO_NEW_ALERT,
    );
  },
  withEpisodeLock: async <T>(
    episodeId: ObjectID,
    work: () => Promise<T>,
  ): Promise<T> => {
    return await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Alert,
      episodeId: episodeId,
      work: work,
    });
  },
};

RunCron(
  "AlertEpisode:ResolveInactiveEpisodes",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    try {
      /*
       * An episode whose resolve failed is told to the report, and the run
       * ends as failed once every other episode was worked on (#13052).
       */
      const result: EpisodeInactivityResolveResult =
        await runEpisodeInactivityResolve({
          kind: ALERT_EPISODE_RESOLVE_INACTIVE,
          deadline: deadline,
          report: report,
        });

      logger.debug(
        `AlertEpisode:ResolveInactiveEpisodes - Found ${result.episodesFound} inactive episodes in ${result.pages} pages, resolved ${result.episodesResolved}, ${result.episodesNoLongerDue} no longer inactive, ${result.episodesFailed} failed${
          result.stoppedAtDeadline ? ", stopped at the job's deadline" : ""
        }`,
      );
    } catch (error) {
      logger.error(`AlertEpisode:ResolveInactiveEpisodes - Error: ${error}`);
      throw error;
    }
  },
);
