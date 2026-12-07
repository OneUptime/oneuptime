import RunCron from "../../Utils/Cron";
import runEpisodeInactivityResolve, {
  EpisodeInactivityResolveKind,
  EpisodeInactivityResolveResult,
} from "../../Utils/EpisodeInactivityResolve";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import IncidentEpisodeService from "Common/Server/Services/IncidentEpisodeService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { EPISODE_RESOLVED_NO_NEW_INCIDENT } from "Common/Utils/Monitor/StatusChangeNotes";

/*
 * Open incident episodes of a grouping rule that resolves quiet episodes
 * are resolved, with every incident still open in them, once no new
 * incident has joined them for the rule's inactivity timeout
 * (EpisodeInactivityResolve, which AlertEpisode:ResolveInactiveEpisodes
 * shares). Every such episode, a page at a time; episodes of rules without
 * the timeout are never read.
 */
export const INCIDENT_EPISODE_RESOLVE_INACTIVE: EpisodeInactivityResolveKind = {
  jobName: "IncidentEpisode:ResolveInactiveEpisodes",
  memberName: "incident",
  tables: {
    episodeTable: "IncidentEpisode",
    episodeRuleColumn: "incidentGroupingRuleId",
    episodeLastMemberAddedColumn: "lastIncidentAddedAt",
    ruleTable: "IncidentGroupingRule",
  },
  query: async (
    sql: string,
    params: Array<unknown>,
  ): Promise<Array<unknown>> => {
    return await IncidentEpisodeService.getRepository().manager.query(
      sql,
      params,
    );
  },
  resolveEpisode: async (episodeId: ObjectID): Promise<void> => {
    await IncidentEpisodeService.resolveEpisode(
      episodeId,
      undefined, // No user - auto-resolved due to inactivity
      true, // Cascade to incidents - resolve all member incidents as well
      EPISODE_RESOLVED_NO_NEW_INCIDENT,
    );
  },
};

RunCron(
  "IncidentEpisode:ResolveInactiveEpisodes",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    try {
      const result: EpisodeInactivityResolveResult =
        await runEpisodeInactivityResolve({
          kind: INCIDENT_EPISODE_RESOLVE_INACTIVE,
          deadline: deadline,
        });

      logger.debug(
        `IncidentEpisode:ResolveInactiveEpisodes - Found ${result.episodesFound} inactive episodes in ${result.pages} pages, resolved ${result.episodesResolved}, ${result.episodesNoLongerDue} no longer inactive, ${result.episodesFailed} failed${
          result.stoppedAtDeadline ? ", stopped at the job's deadline" : ""
        }`,
      );
    } catch (error) {
      logger.error(`IncidentEpisode:ResolveInactiveEpisodes - Error: ${error}`);
      throw error;
    }
  },
);
