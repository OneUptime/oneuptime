import { forEachKeysetPage, forEachWithConcurrency } from "./BatchedWork";
import CronRunReport from "./CronRunReport";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { isAlreadyHandledAckRefusal } from "Common/Server/Utils/Episode/EpisodeAutoAcknowledge";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import AcknowledgedStateUtil from "Common/Utils/AcknowledgedState";
import ResolvedStateUtil from "Common/Utils/ResolvedState";
import { getEffectiveResolveDelayMinutes } from "Common/Utils/Episode/EpisodeFlapping";
import { StateListType } from "Common/Utils/StateOrder";

/*
 * EPISODES THAT RESOLVE THEMSELVES ONCE EVERY MEMBER IS RESOLVED.
 *
 * Every minute, each open alert or incident episode is checked: once every
 * alert (incident) in it is resolved - and its grouping rule's resolve
 * delay, if it has one, has passed - the episode is resolved.
 *
 * The jobs used to read "the first 1,000" open episodes every minute - the
 * same 1,000 each time, so past 1,000 the rest never resolved - and start
 * the check of all of them at once, two queries each. Now they go a page at
 * a time in _id order (forEachKeysetPage), every open episode each run; a
 * page costs one query for its rules, one for the states of projects not
 * seen yet this run, and ONE aggregate query that counts each episode's
 * members and how many of them are unresolved. Only the episodes that
 * change are written, a few at a time (forEachWithConcurrency), and the
 * ones whose write failed are told to the run's report: the run ends as
 * failed (#13052), and they are tried again next minute.
 *
 * An episode that is written is counted again first, on its own, holding
 * the membership lock the grouping engine holds while it adds a member to
 * it (writeEpisode, #13294): an incident (alert) that reopened the episode
 * or joined it since its page was counted keeps it open, rather than being
 * resolved with it.
 */

export const EPISODE_AUTO_RESOLVE_PAGE_SIZE: number = 200;
export const EPISODE_AUTO_RESOLVE_WRITE_CONCURRENCY: number = 5;

// An open episode, as the check reads it.
export interface AutoResolveEpisode {
  id: ObjectID | null;
  projectId: ObjectID | null;
  groupingRuleId: ObjectID | null;
  // When every member was last found resolved; null while one is not.
  allMembersResolvedAt: Date | null;
  // The episode's own current state, to see whether it is already acknowledged.
  currentStateId?: ObjectID | null | undefined;
  // True while the episode is marked flapping (extends resolve delay by rule cooldown).
  isFlapping?: boolean | undefined;
}

export interface AutoResolveRule {
  enableResolveDelay: boolean;
  resolveDelayMinutes: number;
  enableFlappingDetection?: boolean | undefined;
  flappingCooldownMinutes?: number | undefined;
}

/*
 * A state of a project's list, as ResolvedStateUtil and AcknowledgedStateUtil
 * read it: an AlertState or an IncidentState, or anything shaped like one.
 */
export interface AutoResolveState {
  id?: ObjectID | null | undefined;
  projectId?: ObjectID | undefined;
  order?: number | undefined;
  isAcknowledgedState?: boolean | undefined;
  isResolvedState?: boolean | undefined;
}

// What the aggregate query says of one episode's members.
export interface EpisodeMemberCounts {
  // Member rows: what "an episode with no alerts" is read from.
  memberCount: number;
  // Members whose record exists and is in a state above the resolved one.
  unresolvedCount: number;
  // Members whose record exists and is in a state above the acknowledged one.
  unacknowledgedCount?: number | undefined;
}

/*
 * The tables of one kind of episode, for the aggregate query. Every name is
 * one of the literals below - never anything a caller types - so they are
 * written into the SQL as they are.
 */
export interface EpisodeMemberTables {
  memberTable: "AlertEpisodeMember" | "IncidentEpisodeMember";
  memberEpisodeColumn: "alertEpisodeId" | "incidentEpisodeId";
  memberRecordColumn: "alertId" | "incidentId";
  recordTable: "Alert" | "Incident";
  recordStateColumn: "currentAlertStateId" | "currentIncidentStateId";
  stateTable: "AlertState" | "IncidentState";
}

/*
 * One aggregate query for a page of episodes: for each, how many members it
 * has, and how many of those are records that still exist in a state above
 * their project's resolved state. A record whose state cannot be read
 * counts as order 0, as the check always read it - unresolved. A member
 * whose record is gone counts as a member but not as unresolved, as the
 * check always skipped it.
 */
export function getEpisodeMemberCountsSql(tables: EpisodeMemberTables): string {
  return `SELECT "page"."episodeId"::text AS "episodeId", COUNT("member"."_id")::int AS "memberCount", (COUNT("record"."_id") FILTER (WHERE "page"."resolvedOrder" > 0 AND COALESCE("state"."order", 0) < "page"."resolvedOrder"))::int AS "unresolvedCount", (COUNT("record"."_id") FILTER (WHERE "page"."acknowledgedOrder" > 0 AND COALESCE("state"."order", 0) < "page"."acknowledgedOrder"))::int AS "unacknowledgedCount" FROM unnest($1::uuid[], $2::int[], $3::int[]) AS "page"("episodeId", "resolvedOrder", "acknowledgedOrder") JOIN "${tables.memberTable}" AS "member" ON "member"."${tables.memberEpisodeColumn}" = "page"."episodeId" AND "member"."deletedAt" IS NULL AND "member"."${tables.memberRecordColumn}" IS NOT NULL LEFT JOIN "${tables.recordTable}" AS "record" ON "record"."_id" = "member"."${tables.memberRecordColumn}" AND "record"."deletedAt" IS NULL LEFT JOIN "${tables.stateTable}" AS "state" ON "state"."_id" = "record"."${tables.recordStateColumn}" AND "state"."deletedAt" IS NULL GROUP BY "page"."episodeId"`;
}

export interface EpisodeAutoResolveKind {
  jobName: string;
  // The kind's list of states, for its project's resolved and acknowledged states.
  stateList: StateListType.AlertState | StateListType.IncidentState;
  tables: EpisodeMemberTables;
  // A keyset page of open episodes: sorted by _id, after `afterId`.
  readOpenEpisodes: (data: {
    afterId: ObjectID | null;
    limit: number;
  }) => Promise<Array<AutoResolveEpisode>>;
  readRules: (
    ruleIds: Array<ObjectID>,
  ) => Promise<Map<string, AutoResolveRule>>;
  readStates: (projectIds: Array<ObjectID>) => Promise<Array<AutoResolveState>>;
  // Runs a read-only statement (the aggregate query).
  query: (sql: string, params: Array<unknown>) => Promise<Array<unknown>>;
  setAllMembersResolvedAt: (data: {
    episodeId: ObjectID;
    at: Date | null;
  }) => Promise<void>;
  resolveEpisode: (episodeId: ObjectID) => Promise<void>;
  // Auto-acknowledges an unacknowledged open episode once all its members are acknowledged (#13511).
  acknowledgeEpisode?: ((episodeId: ObjectID) => Promise<void>) | undefined;
  /*
   * Runs `work` holding the episode's membership lock
   * (Common/Server/Utils/Episode/EpisodeMembershipLock), the one the
   * grouping engine holds while it reopens an episode and adds a new member
   * to it, or adds one to an open episode.
   */
  withEpisodeLock: <T>(
    episodeId: ObjectID,
    work: () => Promise<T>,
  ) => Promise<T>;
}

export interface EpisodeAutoResolveDecision {
  // A new "every member resolved" moment to write: a Date, or null to clear it.
  setAllMembersResolvedAt?: Date | null | undefined;
  resolve: boolean;
  // True when the episode is not resolving yet, is still unacknowledged, and every member is acknowledged.
  acknowledge?: boolean | undefined;
}

/*
 * What to do with one episode, as the check has always decided it - plus
 * bottom-up auto-acknowledgement when every member is acknowledged (#13511).
 * Kept apart so it can be read, and pinned, without a database.
 */
export function decideEpisodeAutoResolve(data: {
  counts: EpisodeMemberCounts;
  hasResolvedState: boolean;
  allMembersResolvedAt: Date | null;
  rule: AutoResolveRule | null;
  now: Date;
  hasAcknowledgedState?: boolean | undefined;
  isEpisodeAcknowledged?: boolean | undefined;
  isFlapping?: boolean | undefined;
}): EpisodeAutoResolveDecision {
  // An episode with no members is left as it is.
  if (data.counts.memberCount === 0) {
    return { resolve: false };
  }

  const shouldAcknowledgeIfNotResolving: boolean = Boolean(
    data.hasAcknowledgedState &&
      !data.isEpisodeAcknowledged &&
      data.counts.unacknowledgedCount === 0,
  );

  // A project with no resolved state has nothing to resolve to, though it may still acknowledge.
  if (!data.hasResolvedState) {
    return shouldAcknowledgeIfNotResolving
      ? { resolve: false, acknowledge: true }
      : { resolve: false };
  }

  const delayMinutes: number = getEffectiveResolveDelayMinutes({
    enableResolveDelay: data.rule?.enableResolveDelay,
    resolveDelayMinutes: data.rule?.resolveDelayMinutes,
    enableFlappingDetection: data.rule?.enableFlappingDetection,
    flappingCooldownMinutes: data.rule?.flappingCooldownMinutes,
    isFlapping: data.isFlapping,
  });

  if (data.counts.unresolvedCount > 0) {
    // A member is open again: the episode is not all resolved any more.
    return {
      ...(data.allMembersResolvedAt ? { setAllMembersResolvedAt: null } : {}),
      resolve: false,
      ...(shouldAcknowledgeIfNotResolving ? { acknowledge: true } : {}),
    };
  }

  if (!data.allMembersResolvedAt) {
    // Every member resolved just now: the resolve delay starts here.
    const resolveNow: boolean = delayMinutes === 0;
    return {
      setAllMembersResolvedAt: data.now,
      resolve: resolveNow,
      ...(!resolveNow && shouldAcknowledgeIfNotResolving
        ? { acknowledge: true }
        : {}),
    };
  }

  if (
    delayMinutes > 0 &&
    OneUptimeDate.getDifferenceInMinutes(data.allMembersResolvedAt, data.now) <
      delayMinutes
  ) {
    return shouldAcknowledgeIfNotResolving
      ? { resolve: false, acknowledge: true }
      : { resolve: false };
  }

  return { resolve: true };
}

export interface EpisodeAutoResolveResult {
  episodesChecked: number;
  episodesResolved: number;
  episodesAcknowledged?: number | undefined;
  pages: number;
  stoppedAtDeadline: boolean;
}

export default async function runEpisodeAutoResolve(data: {
  kind: EpisodeAutoResolveKind;
  deadline?: JobDeadline | undefined;
  // The run's report: the episodes whose write failed are told to it.
  report: CronRunReport;
}): Promise<EpisodeAutoResolveResult> {
  const { kind } = data;

  // Each project's states and resolved/acknowledged orders, read once a run.
  const resolvedOrderByProject: Map<string, number | null> = new Map();
  const acknowledgedOrderByProject: Map<string, number | null> = new Map();
  const statesByProjectCache: Map<string, Array<AutoResolveState>> = new Map();

  const result: EpisodeAutoResolveResult = {
    episodesChecked: 0,
    episodesResolved: 0,
    episodesAcknowledged: 0,
    pages: 0,
    stoppedAtDeadline: false,
  };

  const pages: {
    pages: number;
    rows: number;
    stoppedAtDeadline: boolean;
  } = await forEachKeysetPage<AutoResolveEpisode>({
    jobName: kind.jobName,
    pageSize: EPISODE_AUTO_RESOLVE_PAGE_SIZE,
    deadline: data.deadline,
    readPage: (
      afterId: ObjectID | null,
    ): Promise<Array<AutoResolveEpisode>> => {
      return kind.readOpenEpisodes({
        afterId: afterId,
        limit: EPISODE_AUTO_RESOLVE_PAGE_SIZE,
      });
    },
    getId: (episode: AutoResolveEpisode): ObjectID | null => {
      return episode.id;
    },
    onPage: async (page: Array<AutoResolveEpisode>): Promise<void> => {
      const episodes: Array<AutoResolveEpisode> = page.filter(
        (episode: AutoResolveEpisode): boolean => {
          return Boolean(episode.id && episode.projectId);
        },
      );

      if (episodes.length === 0) {
        return;
      }

      await readProjectStateOrders({
        kind,
        episodes,
        resolvedOrderByProject,
        acknowledgedOrderByProject,
        statesByProjectCache,
      });

      const rulesById: Map<string, AutoResolveRule> = await readRulesOfPage(
        kind,
        episodes,
      );

      const canAutoAcknowledge: boolean = Boolean(kind.acknowledgeEpisode);

      /*
       * Only an episode of a project with a resolved state (or an acknowledged
       * state when auto-acknowledge is wired) can change; the others are not
       * counted at all.
       */
      const countable: Array<AutoResolveEpisode> = episodes.filter(
        (episode: AutoResolveEpisode): boolean => {
          const projectKey: string = episode.projectId!.toString();
          return (
            typeof resolvedOrderByProject.get(projectKey) === "number" ||
            (canAutoAcknowledge &&
              typeof acknowledgedOrderByProject.get(projectKey) === "number")
          );
        },
      );

      const countsByEpisode: Map<string, EpisodeMemberCounts> =
        countable.length > 0
          ? await countMembers({
              kind,
              episodes: countable,
              resolvedOrderByProject,
              acknowledgedOrderByProject,
            })
          : new Map();

      const now: Date = OneUptimeDate.getCurrentDate();

      const toWrite: Array<EpisodeToWrite> = [];

      for (const episode of episodes) {
        const projectKey: string = episode.projectId!.toString();
        const resolvedOrder: number | null | undefined =
          resolvedOrderByProject.get(projectKey);
        const acknowledgedOrder: number | null | undefined =
          acknowledgedOrderByProject.get(projectKey);
        const projectStates: Array<AutoResolveState> =
          statesByProjectCache.get(projectKey) || [];
        const isEpisodeAcknowledged: boolean =
          AcknowledgedStateUtil.isAcknowledged({
            list: kind.stateList,
            states: projectStates,
            stateId: episode.currentStateId,
          });

        const rule: AutoResolveRule | null = episode.groupingRuleId
          ? rulesById.get(episode.groupingRuleId.toString()) || null
          : null;

        const decision: EpisodeAutoResolveDecision = decideEpisodeAutoResolve({
          counts: countsByEpisode.get(episode.id!.toString()) || {
            memberCount: 0,
            unresolvedCount: 0,
          },
          hasResolvedState: typeof resolvedOrder === "number",
          hasAcknowledgedState:
            canAutoAcknowledge && typeof acknowledgedOrder === "number",
          isEpisodeAcknowledged: isEpisodeAcknowledged,
          allMembersResolvedAt: episode.allMembersResolvedAt,
          rule: rule,
          now: now,
          isFlapping: episode.isFlapping,
        });

        if (
          decision.resolve ||
          decision.acknowledge ||
          decision.setAllMembersResolvedAt !== undefined
        ) {
          toWrite.push({
            episode,
            rule,
            now,
            hasResolvedState: typeof resolvedOrder === "number",
            hasAcknowledgedState:
              canAutoAcknowledge && typeof acknowledgedOrder === "number",
            isEpisodeAcknowledged,
          });
        }
      }

      result.episodesChecked += episodes.length;

      await forEachWithConcurrency({
        items: toWrite,
        concurrency: EPISODE_AUTO_RESOLVE_WRITE_CONCURRENCY,
        /*
         * Past the deadline no more episodes are written: each episode's
         * writes are made whole or not at all, and the ones left are still
         * open for the next run.
         */
        deadline: data.deadline,
        report: data.report,
        what: "episodes",
        work: async (item: EpisodeToWrite): Promise<void> => {
          const outcome: { resolved: boolean; acknowledged: boolean } =
            await writeEpisode({
              kind,
              item,
              resolvedOrderByProject,
              acknowledgedOrderByProject,
            });

          if (outcome.resolved) {
            result.episodesResolved++;
          }

          if (outcome.acknowledged) {
            result.episodesAcknowledged =
              (result.episodesAcknowledged || 0) + 1;
          }
        },
        onError: (item: EpisodeToWrite, error: unknown): void => {
          logger.error(
            `${kind.jobName} - Error processing episode ${item.episode.id}: ${error}`,
          );
        },
      });
    },
  });

  result.pages = pages.pages;
  result.stoppedAtDeadline = pages.stoppedAtDeadline;

  return result;
}

// An episode the page's check found something to write for.
interface EpisodeToWrite {
  episode: AutoResolveEpisode;
  rule: AutoResolveRule | null;
  // The moment the page was checked at: "every member resolved" from then.
  now: Date;
  hasResolvedState: boolean;
  hasAcknowledgedState: boolean;
  isEpisodeAcknowledged: boolean;
}

/*
 * Writes what the check decided for one episode - holding its membership
 * lock, and deciding again there from its members counted again (#13294).
 *
 * The page's count was read before the lock, a moment or a page of writes
 * ago. Meanwhile the grouping engine may have reopened the episode and
 * added a new incident (alert) to it, or added one to it while it was
 * open: resolving or acknowledging it on the page's count would move the
 * new member with it seconds after it was created, or leave a resolved
 * episode with an open member in it. The engine adds members holding the
 * same lock, so the count read here stays true until the lock is given back.
 */
async function writeEpisode(data: {
  kind: EpisodeAutoResolveKind;
  item: EpisodeToWrite;
  resolvedOrderByProject: Map<string, number | null>;
  acknowledgedOrderByProject: Map<string, number | null>;
}): Promise<{ resolved: boolean; acknowledged: boolean }> {
  const { kind, item } = data;
  const episodeId: ObjectID = item.episode.id!;

  return await kind.withEpisodeLock(
    episodeId,
    async (): Promise<{ resolved: boolean; acknowledged: boolean }> => {
      const countsByEpisode: Map<string, EpisodeMemberCounts> =
        await countMembers({
          kind,
          episodes: [item.episode],
          resolvedOrderByProject: data.resolvedOrderByProject,
          acknowledgedOrderByProject: data.acknowledgedOrderByProject,
        });

      const decision: EpisodeAutoResolveDecision = decideEpisodeAutoResolve({
        counts: countsByEpisode.get(episodeId.toString()) || {
          memberCount: 0,
          unresolvedCount: 0,
        },
        hasResolvedState: item.hasResolvedState,
        hasAcknowledgedState: item.hasAcknowledgedState,
        isEpisodeAcknowledged: item.isEpisodeAcknowledged,
        allMembersResolvedAt: item.episode.allMembersResolvedAt,
        rule: item.rule,
        now: item.now,
        isFlapping: item.episode.isFlapping,
      });

      if (decision.setAllMembersResolvedAt !== undefined) {
        await kind.setAllMembersResolvedAt({
          episodeId: episodeId,
          at: decision.setAllMembersResolvedAt,
        });
      }

      if (decision.resolve) {
        logger.info(
          `${kind.jobName} - Resolving episode ${episodeId.toString()} as all its members are resolved`,
        );

        await kind.resolveEpisode(episodeId);

        return { resolved: true, acknowledged: false };
      }

      if (decision.acknowledge && kind.acknowledgeEpisode) {
        logger.info(
          `${kind.jobName} - Acknowledging episode ${episodeId.toString()} as all its members are acknowledged`,
        );

        try {
          await kind.acknowledgeEpisode(episodeId);
          return { resolved: false, acknowledged: true };
        } catch (error: unknown) {
          if (isAlreadyHandledAckRefusal(error)) {
            return { resolved: false, acknowledged: false };
          }
          throw error;
        }
      }

      return { resolved: false, acknowledged: false };
    },
  );
}

// Reads the resolved and acknowledged states of every project of the page not seen yet this run.
async function readProjectStateOrders(data: {
  kind: EpisodeAutoResolveKind;
  episodes: Array<AutoResolveEpisode>;
  resolvedOrderByProject: Map<string, number | null>;
  acknowledgedOrderByProject: Map<string, number | null>;
  statesByProjectCache: Map<string, Array<AutoResolveState>>;
}): Promise<void> {
  const unseen: Map<string, ObjectID> = new Map();

  for (const episode of data.episodes) {
    const key: string = episode.projectId!.toString();

    if (!data.resolvedOrderByProject.has(key)) {
      unseen.set(key, episode.projectId!);
    }
  }

  if (unseen.size === 0) {
    return;
  }

  const states: Array<AutoResolveState> = await data.kind.readStates([
    ...unseen.values(),
  ]);

  const statesByProject: Map<string, Array<AutoResolveState>> = new Map();

  for (const state of states) {
    const key: string | undefined = state.projectId?.toString();

    if (!key) {
      continue;
    }

    const projectStates: Array<AutoResolveState> =
      statesByProject.get(key) || [];
    projectStates.push(state);
    statesByProject.set(key, projectStates);
  }

  for (const key of unseen.keys()) {
    const projectStates: Array<AutoResolveState> =
      statesByProject.get(key) || [];
    data.statesByProjectCache.set(key, projectStates);

    /*
     * The first from the top flagged resolved (Common/Utils/ResolvedState).
     * A member at or below it is resolved. No order, as no resolved state:
     * nothing can resolve to it.
     */
    const resolvedState: AutoResolveState | null =
      ResolvedStateUtil.getResolvedState({
        list: data.kind.stateList,
        states: projectStates,
      }) as AutoResolveState | null;

    data.resolvedOrderByProject.set(
      key,
      resolvedState && resolvedState.order ? resolvedState.order : null,
    );

    const acknowledgedState: AutoResolveState | null =
      AcknowledgedStateUtil.getAcknowledgedState({
        list: data.kind.stateList,
        states: projectStates,
      }) as AutoResolveState | null;

    data.acknowledgedOrderByProject.set(
      key,
      acknowledgedState && acknowledgedState.order
        ? acknowledgedState.order
        : null,
    );
  }
}

async function readRulesOfPage(
  kind: EpisodeAutoResolveKind,
  episodes: Array<AutoResolveEpisode>,
): Promise<Map<string, AutoResolveRule>> {
  const ruleIds: Map<string, ObjectID> = new Map();

  for (const episode of episodes) {
    if (episode.groupingRuleId) {
      ruleIds.set(episode.groupingRuleId.toString(), episode.groupingRuleId);
    }
  }

  if (ruleIds.size === 0) {
    return new Map();
  }

  return await kind.readRules([...ruleIds.values()]);
}

async function countMembers(data: {
  kind: EpisodeAutoResolveKind;
  episodes: Array<AutoResolveEpisode>;
  resolvedOrderByProject: Map<string, number | null>;
  acknowledgedOrderByProject: Map<string, number | null>;
}): Promise<Map<string, EpisodeMemberCounts>> {
  const rows: Array<unknown> = await data.kind.query(
    getEpisodeMemberCountsSql(data.kind.tables),
    [
      data.episodes.map((episode: AutoResolveEpisode): string => {
        return episode.id!.toString();
      }),
      data.episodes.map((episode: AutoResolveEpisode): number => {
        return (
          data.resolvedOrderByProject.get(episode.projectId!.toString()) || 0
        );
      }),
      data.episodes.map((episode: AutoResolveEpisode): number => {
        return (
          data.acknowledgedOrderByProject.get(episode.projectId!.toString()) ||
          0
        );
      }),
    ],
  );

  const countsByEpisode: Map<string, EpisodeMemberCounts> = new Map();

  for (const row of rows as Array<{
    episodeId: string;
    memberCount: number | string;
    unresolvedCount: number | string;
    unacknowledgedCount?: number | string | undefined;
  }>) {
    countsByEpisode.set(String(row.episodeId), {
      memberCount: Number(row.memberCount) || 0,
      unresolvedCount: Number(row.unresolvedCount) || 0,
      ...(row.unacknowledgedCount !== undefined
        ? { unacknowledgedCount: Number(row.unacknowledgedCount) || 0 }
        : {}),
    });
  }

  return countsByEpisode;
}
