import {
  ConcurrencyResult,
  KeysetPagesResult,
  forEachKeysetPage,
  forEachWithConcurrency,
} from "./BatchedWork";
import CronRunReport from "./CronRunReport";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";

/*
 * EPISODES THAT RESOLVE THEMSELVES ONCE NOTHING NEW JOINS THEM.
 *
 * A grouping rule can resolve its open episodes, and every alert (incident)
 * still open in them, once no new one has joined them for its inactivity
 * timeout (Resolve quiet episodes: enableInactivityTimeout, off by default).
 * Every five minutes AlertEpisode:ResolveInactiveEpisodes and
 * IncidentEpisode:ResolveInactiveEpisodes look for them.
 *
 * The jobs used to read the newest 1,000 open episodes of every project -
 * every rule's, with a timeout or without - judge each in JavaScript, and
 * start the resolve of every one that was due at the same moment. Past
 * 1,000 open episodes the older ones, the ones most likely to be quiet, were
 * never read: they stayed open for ever, taking in new alerts. And a run
 * could start a thousand resolves at once, each cascading to every member,
 * in the worker that also pages on-call.
 *
 * Now one query a page reads only the episodes that are due
 * (getInactiveEpisodesSql: open, of a rule with a timeout, quiet for at
 * least as long), a keyset page at a time in _id order (forEachKeysetPage),
 * every due episode each run; and they are resolved a few at a time
 * (forEachWithConcurrency). Each one is read again just before it is
 * resolved, so an episode a new alert joined since its page was read stays
 * open - with its new alert. One whose resolve failed stays open, is tried
 * again next run, and is told to the run's report: the run ends as failed
 * (#13052).
 */

export const EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE: number = 200;
export const EPISODE_INACTIVITY_RESOLVE_CONCURRENCY: number = 5;

/*
 * The tables of one kind of episode. Every name is one of the literals
 * below - never anything a caller types - so they are written into the SQL
 * as they are.
 */
export interface EpisodeInactivityTables {
  episodeTable: "AlertEpisode" | "IncidentEpisode";
  episodeRuleColumn: "alertGroupingRuleId" | "incidentGroupingRuleId";
  // When the last alert (incident) joined the episode.
  episodeLastMemberAddedColumn: "lastAlertAddedAt" | "lastIncidentAddedAt";
  ruleTable: "AlertGroupingRule" | "IncidentGroupingRule";
}

/*
 * Which episodes the query reads: the first page, the page after an id
 * ($3), or the one episode with an id ($3), read again before its resolve.
 */
export type InactiveEpisodesRead = "first-page" | "after-id" | "one-episode";

/*
 * Open episodes of a grouping rule that resolves quiet episodes, quiet at
 * $1 (now) for at least the rule's timeout, in _id order, at most $2.
 *
 * "Quiet for at least the timeout" is the check the job always made - the
 * whole minutes since the last alert joined at or past the timeout - as one
 * comparison: when the last one joined (when the episode opened, if that
 * is not recorded) is at or before now less the timeout. A rule that is
 * deleted, has the timeout off or set to 0 resolves nothing, as before;
 * whether the rule still groups new alerts (isEnabled) never mattered to
 * it, and does not now: its open episodes are the quietest of all.
 */
export function getInactiveEpisodesSql(data: {
  tables: EpisodeInactivityTables;
  read: InactiveEpisodesRead;
}): string {
  const { tables } = data;

  const lastMemberAddedAt: string = `COALESCE("episode"."${tables.episodeLastMemberAddedColumn}", "episode"."createdAt")`;

  const idCondition: string =
    data.read === "after-id"
      ? ` AND "episode"."_id" > $3::uuid`
      : data.read === "one-episode"
        ? ` AND "episode"."_id" = $3::uuid`
        : "";

  return `SELECT "episode"."_id"::text AS "episodeId", "episode"."projectId"::text AS "projectId", ${lastMemberAddedAt} AS "lastMemberAddedAt", "rule"."inactivityTimeoutMinutes" AS "inactivityTimeoutMinutes" FROM "${tables.episodeTable}" AS "episode" JOIN "${tables.ruleTable}" AS "rule" ON "rule"."_id" = "episode"."${tables.episodeRuleColumn}" AND "rule"."deletedAt" IS NULL AND "rule"."enableInactivityTimeout" = true AND "rule"."inactivityTimeoutMinutes" > 0 WHERE "episode"."resolvedAt" IS NULL AND "episode"."deletedAt" IS NULL AND ${lastMemberAddedAt} <= $1::timestamptz - "rule"."inactivityTimeoutMinutes" * INTERVAL '1 minute'${idCondition} ORDER BY "episode"."_id" ASC LIMIT $2`;
}

// A row of getInactiveEpisodesSql, as the driver hands it back.
interface InactiveEpisodeRow {
  episodeId: string;
  projectId: string;
  lastMemberAddedAt: Date | string;
  inactivityTimeoutMinutes: number | string;
}

// An episode the query found due.
export interface InactiveEpisode {
  id: ObjectID;
  projectId: ObjectID;
  lastMemberAddedAt: Date;
  inactivityTimeoutMinutes: number;
}

export interface EpisodeInactivityResolveKind {
  jobName: string;
  // What joins an episode of this kind, for the log: "alert" or "incident".
  memberName: "alert" | "incident";
  tables: EpisodeInactivityTables;
  // Runs a read-only statement (getInactiveEpisodesSql).
  query: (sql: string, params: Array<unknown>) => Promise<Array<unknown>>;
  // Resolves the episode, and every member still open in it.
  resolveEpisode: (episodeId: ObjectID) => Promise<void>;
  /*
   * Runs `work` holding the episode's membership lock
   * (Common/Server/Utils/Episode/EpisodeMembershipLock), the one the
   * grouping engine holds while it adds a new member to the episode.
   */
  withEpisodeLock: <T>(
    episodeId: ObjectID,
    work: () => Promise<T>,
  ) => Promise<T>;
}

export interface EpisodeInactivityResolveResult {
  // Episodes the pages found due.
  episodesFound: number;
  episodesResolved: number;
  /*
   * Found due on their page, but not when read again just before their
   * resolve: a new alert (incident) joined, the episode was resolved
   * another way, or its rule changed. Left as they are.
   */
  episodesNoLongerDue: number;
  // Episodes whose resolve threw: left open, and tried again next run.
  episodesFailed: number;
  pages: number;
  stoppedAtDeadline: boolean;
}

export default async function runEpisodeInactivityResolve(data: {
  kind: EpisodeInactivityResolveKind;
  deadline?: JobDeadline | undefined;
  // The run's report: the episodes whose resolve failed are told to it.
  report: CronRunReport;
}): Promise<EpisodeInactivityResolveResult> {
  const { kind } = data;

  const result: EpisodeInactivityResolveResult = {
    episodesFound: 0,
    episodesResolved: 0,
    episodesNoLongerDue: 0,
    episodesFailed: 0,
    pages: 0,
    stoppedAtDeadline: false,
  };

  const pages: KeysetPagesResult = await forEachKeysetPage<InactiveEpisode>({
    jobName: kind.jobName,
    pageSize: EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
    deadline: data.deadline,
    readPage: (afterId: ObjectID | null): Promise<Array<InactiveEpisode>> => {
      return readInactiveEpisodes({
        kind,
        read: afterId ? "after-id" : "first-page",
        id: afterId,
        limit: EPISODE_INACTIVITY_RESOLVE_PAGE_SIZE,
      });
    },
    getId: (episode: InactiveEpisode): ObjectID => {
      return episode.id;
    },
    onPage: async (page: Array<InactiveEpisode>): Promise<void> => {
      result.episodesFound += page.length;

      const outcome: ConcurrencyResult = await forEachWithConcurrency({
        items: page,
        concurrency: EPISODE_INACTIVITY_RESOLVE_CONCURRENCY,
        /*
         * Past the deadline no more episodes are resolved: the ones left
         * are still open, and still due, for the next run.
         */
        deadline: data.deadline,
        report: data.report,
        what: "episodes",
        work: async (episode: InactiveEpisode): Promise<void> => {
          /*
           * The page was read a while ago - up to a page of resolves, each
           * cascading to its members. An alert that joined the episode
           * since must not be resolved with it. So it is read again, and
           * resolved, holding the membership lock the grouping engine holds
           * while it adds an alert to the episode (EpisodeMembershipLock,
           * #13294): one that joins it meanwhile waits for the resolve, and
           * then finds it resolved, rather than being resolved with it.
           */
          const resolved: boolean = await kind.withEpisodeLock(
            episode.id,
            async (): Promise<boolean> => {
              const [current]: Array<InactiveEpisode> =
                await readInactiveEpisodes({
                  kind,
                  read: "one-episode",
                  id: episode.id,
                  limit: 1,
                });

              if (!current) {
                return false;
              }

              logger.info(
                `${kind.jobName} - Resolving episode ${current.id.toString()} due to inactivity (no new ${kind.memberName} for ${OneUptimeDate.getDifferenceInMinutes(
                  current.lastMemberAddedAt,
                  OneUptimeDate.getCurrentDate(),
                )} minutes, timeout: ${current.inactivityTimeoutMinutes} minutes)`,
              );

              await kind.resolveEpisode(current.id);

              return true;
            },
          );

          if (resolved) {
            result.episodesResolved++;
          } else {
            result.episodesNoLongerDue++;
          }
        },
        onError: (episode: InactiveEpisode, error: unknown): void => {
          logger.error(
            `${kind.jobName} - Error processing episode ${episode.id.toString()}: ${error}`,
          );
        },
      });

      result.episodesFailed += outcome.failed;
    },
  });

  result.pages = pages.pages;
  result.stoppedAtDeadline = pages.stoppedAtDeadline;

  return result;
}

async function readInactiveEpisodes(data: {
  kind: EpisodeInactivityResolveKind;
  read: InactiveEpisodesRead;
  id: ObjectID | null;
  limit: number;
}): Promise<Array<InactiveEpisode>> {
  const params: Array<unknown> = [OneUptimeDate.getCurrentDate(), data.limit];

  // The first page names no id, and Postgres takes no parameter it is not asked for.
  if (data.read !== "first-page") {
    params.push(data.id!.toString());
  }

  const rows: Array<unknown> = await data.kind.query(
    getInactiveEpisodesSql({ tables: data.kind.tables, read: data.read }),
    params,
  );

  return (rows as Array<InactiveEpisodeRow>).map(
    (row: InactiveEpisodeRow): InactiveEpisode => {
      return {
        id: new ObjectID(String(row.episodeId)),
        projectId: new ObjectID(String(row.projectId)),
        lastMemberAddedAt: new Date(row.lastMemberAddedAt),
        inactivityTimeoutMinutes: Number(row.inactivityTimeoutMinutes),
      };
    },
  );
}
