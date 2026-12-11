import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertGroupingRule from "../../../Models/DatabaseModels/AlertGroupingRule";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentGroupingRule from "../../../Models/DatabaseModels/IncidentGroupingRule";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import ObjectID from "../../../Types/ObjectID";
import AcknowledgedStateUtil from "../../../Utils/AcknowledgedState";
import {
  EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
  EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
} from "../../../Utils/Monitor/StatusChangeNotes";
import ResolvedStateUtil from "../../../Utils/ResolvedState";
import { StateListType } from "../../../Utils/StateOrder";
import AlertEpisodeMemberService from "../../Services/AlertEpisodeMemberService";
import AlertEpisodeService from "../../Services/AlertEpisodeService";
import AlertGroupingRuleService from "../../Services/AlertGroupingRuleService";
import AlertStateService from "../../Services/AlertStateService";
import IncidentEpisodeMemberService from "../../Services/IncidentEpisodeMemberService";
import IncidentEpisodeService from "../../Services/IncidentEpisodeService";
import IncidentGroupingRuleService from "../../Services/IncidentGroupingRuleService";
import IncidentStateService from "../../Services/IncidentStateService";
import logger, { LogAttributes } from "../Logger";
import EpisodeMembershipLock, {
  EpisodeMembershipLockKind,
} from "./EpisodeMembershipLock";

/*
 * EPISODES THAT ACKNOWLEDGE THEMSELVES ONCE EVERY MEMBER IS ACKNOWLEDGED (#13511).
 *
 * State changes on an episode cascade down to its alerts (incidents), and
 * EpisodeAutoResolve resolves an open episode once every member is resolved.
 * Acknowledging every member of an episode left the episode itself
 * unacknowledged, so an on-call policy triggered by the episode kept paging
 * and escalating as if nobody had answered.
 *
 * This module closes the gap symmetrically for alert episodes and incident
 * episodes right when a member moves into an acknowledged (or resolved) state,
 * while EpisodeAutoResolve also carries a safety-net check for deleted/removed
 * members or missed hooks:
 *
 *   1. One indexed query finds open episodes containing the changed member(s).
 *      If none exist (the common case for standalone alerts/incidents), we
 *      return immediately.
 *   2. Any episode already in an acknowledged or resolved state is skipped
 *      before taking a lock.
 *   3. Each remaining candidate is re-checked under EpisodeMembershipLock
 *      (the same lock the grouping engine holds while adding/reopening members
 *      in #13294), using one aggregate SQL query to count members,
 *      unacknowledged members, and unresolved members.
 *   4. When every member is acknowledged and at least one is still unresolved
 *      - OR every member is resolved while a resolve delay holds the episode
 *      open - the episode is acknowledged with system attribution and a clear
 *      StatusChangeNotes reason. When every member is already resolved with no
 *      resolve delay, we do not emit a spurious Acknowledged row right before
 *      AutoResolve resolves the episode directly.
 */

export interface EpisodeAutoAcknowledgeState {
  id?: ObjectID | null | undefined;
  order?: number | undefined;
  isAcknowledgedState?: boolean | undefined;
  isResolvedState?: boolean | undefined;
}

export interface EpisodeAutoAcknowledgeCandidate {
  episodeId: ObjectID;
  currentStateId: ObjectID | null;
  groupingRuleId: ObjectID | null;
}

export interface EpisodeAutoAcknowledgeSnapshot {
  resolvedAt: Date | null;
  currentStateId: ObjectID | null;
  groupingRuleId: ObjectID | null;
}

export interface EpisodeAutoAcknowledgeMemberCounts {
  memberCount: number;
  unacknowledgedCount: number;
  unresolvedCount: number;
}

export interface EpisodeAutoAcknowledgeTables {
  episodeTable: "AlertEpisode" | "IncidentEpisode";
  episodeStateColumn: "currentAlertStateId" | "currentIncidentStateId";
  episodeRuleColumn: "alertGroupingRuleId" | "incidentGroupingRuleId";
  memberTable: "AlertEpisodeMember" | "IncidentEpisodeMember";
  memberEpisodeColumn: "alertEpisodeId" | "incidentEpisodeId";
  memberRecordColumn: "alertId" | "incidentId";
  recordTable: "Alert" | "Incident";
  recordStateColumn: "currentAlertStateId" | "currentIncidentStateId";
  stateTable: "AlertState" | "IncidentState";
}

export interface EpisodeAutoAcknowledgeKind {
  label: "alert episode" | "incident episode";
  stateList: StateListType.AlertState | StateListType.IncidentState;
  tables: EpisodeAutoAcknowledgeTables;
  findOpenEpisodesForRecords: (data: {
    projectId: ObjectID;
    recordIds: Array<ObjectID>;
  }) => Promise<Array<EpisodeAutoAcknowledgeCandidate>>;
  readProjectStates: (
    projectId: ObjectID,
  ) => Promise<Array<EpisodeAutoAcknowledgeState>>;
  readEpisodeSnapshot: (
    episodeId: ObjectID,
  ) => Promise<EpisodeAutoAcknowledgeSnapshot | null>;
  countEpisodeMembers: (data: {
    episodeId: ObjectID;
    acknowledgedOrder: number;
    resolvedOrder: number;
  }) => Promise<EpisodeAutoAcknowledgeMemberCounts>;
  hasResolveDelay: (groupingRuleId: ObjectID) => Promise<boolean>;
  acknowledgeEpisode: (episodeId: ObjectID) => Promise<void>;
  withEpisodeLock: <T>(
    episodeId: ObjectID,
    work: () => Promise<T>,
  ) => Promise<T>;
}

const ALERT_TABLES: EpisodeAutoAcknowledgeTables = {
  episodeTable: "AlertEpisode",
  episodeStateColumn: "currentAlertStateId",
  episodeRuleColumn: "alertGroupingRuleId",
  memberTable: "AlertEpisodeMember",
  memberEpisodeColumn: "alertEpisodeId",
  memberRecordColumn: "alertId",
  recordTable: "Alert",
  recordStateColumn: "currentAlertStateId",
  stateTable: "AlertState",
};

const INCIDENT_TABLES: EpisodeAutoAcknowledgeTables = {
  episodeTable: "IncidentEpisode",
  episodeStateColumn: "currentIncidentStateId",
  episodeRuleColumn: "incidentGroupingRuleId",
  memberTable: "IncidentEpisodeMember",
  memberEpisodeColumn: "incidentEpisodeId",
  memberRecordColumn: "incidentId",
  recordTable: "Incident",
  recordStateColumn: "currentIncidentStateId",
  stateTable: "IncidentState",
};

export function getOpenEpisodesForRecordsSql(
  tables: EpisodeAutoAcknowledgeTables,
): string {
  return `SELECT DISTINCT "episode"."_id"::text AS "episodeId", "episode"."${tables.episodeStateColumn}"::text AS "currentStateId", "episode"."${tables.episodeRuleColumn}"::text AS "groupingRuleId" FROM "${tables.memberTable}" AS "member" JOIN "${tables.episodeTable}" AS "episode" ON "episode"."_id" = "member"."${tables.memberEpisodeColumn}" AND "episode"."deletedAt" IS NULL AND "episode"."projectId" = $1::uuid AND "episode"."resolvedAt" IS NULL WHERE "member"."deletedAt" IS NULL AND "member"."projectId" = $1::uuid AND "member"."${tables.memberRecordColumn}" = ANY($2::uuid[])`;
}

export function getEpisodeAckCountsSql(
  tables: EpisodeAutoAcknowledgeTables,
): string {
  return `SELECT COUNT("member"."_id")::int AS "memberCount", (COUNT("record"."_id") FILTER (WHERE COALESCE("state"."order", 0) < $2::int))::int AS "unacknowledgedCount", (COUNT("record"."_id") FILTER (WHERE $3::int > 0 AND COALESCE("state"."order", 0) < $3::int))::int AS "unresolvedCount" FROM "${tables.memberTable}" AS "member" LEFT JOIN "${tables.recordTable}" AS "record" ON "record"."_id" = "member"."${tables.memberRecordColumn}" AND "record"."deletedAt" IS NULL LEFT JOIN "${tables.stateTable}" AS "state" ON "state"."_id" = "record"."${tables.recordStateColumn}" AND "state"."deletedAt" IS NULL WHERE "member"."${tables.memberEpisodeColumn}" = $1::uuid AND "member"."deletedAt" IS NULL AND "member"."${tables.memberRecordColumn}" IS NOT NULL`;
}

/*
 * Pure decision rule for whether an open episode should auto-acknowledge now.
 * Kept pure so every edge case can be pinned without a database.
 */
export function shouldAutoAcknowledgeEpisode(data: {
  counts: EpisodeAutoAcknowledgeMemberCounts;
  hasAcknowledgedState: boolean;
  isEpisodeAcknowledged: boolean;
  hasResolvedState: boolean;
  hasResolveDelay: boolean;
}): boolean {
  if (!data.hasAcknowledgedState || data.isEpisodeAcknowledged) {
    return false;
  }

  // An empty episode has no acknowledged members.
  if (data.counts.memberCount <= 0) {
    return false;
  }

  // At least one live member is still unacknowledged.
  if (data.counts.unacknowledgedCount > 0) {
    return false;
  }

  /*
   * Every member is acknowledged or resolved. If every member is already
   * resolved AND no resolve delay holds the episode open, leave it for
   * AutoResolve to resolve directly (Created -> Resolved) rather than
   * recording a spurious Acknowledged transition right before it resolves.
   * When a resolve delay IS active, acknowledge immediately so on-call stops
   * paging during the resolve-delay grace window.
   */
  if (
    data.hasResolvedState &&
    data.counts.unresolvedCount === 0 &&
    !data.hasResolveDelay
  ) {
    return false;
  }

  return true;
}

export function isAlreadyHandledAckRefusal(error: unknown): boolean {
  const message: string =
    error instanceof Error
      ? error.message
      : typeof error === "string"
        ? error
        : "";

  return (
    message.includes("already acknowledged") ||
    message.includes("already resolved")
  );
}

export async function acknowledgeEpisodesIfAllMembersAcknowledged(data: {
  kind: EpisodeAutoAcknowledgeKind;
  projectId: ObjectID;
  recordIds: Array<ObjectID>;
}): Promise<number> {
  if (data.recordIds.length === 0) {
    return 0;
  }

  const candidates: Array<EpisodeAutoAcknowledgeCandidate> =
    await data.kind.findOpenEpisodesForRecords({
      projectId: data.projectId,
      recordIds: data.recordIds,
    });

  if (candidates.length === 0) {
    return 0;
  }

  const states: Array<EpisodeAutoAcknowledgeState> =
    await data.kind.readProjectStates(data.projectId);

  const acknowledgedState: EpisodeAutoAcknowledgeState | null =
    AcknowledgedStateUtil.getAcknowledgedState({
      list: data.kind.stateList,
      states: states,
    }) as EpisodeAutoAcknowledgeState | null;

  if (!acknowledgedState || !acknowledgedState.order) {
    return 0;
  }

  const resolvedState: EpisodeAutoAcknowledgeState | null =
    ResolvedStateUtil.getResolvedState({
      list: data.kind.stateList,
      states: states,
    }) as EpisodeAutoAcknowledgeState | null;

  const acknowledgedOrder: number = acknowledgedState.order;
  const resolvedOrder: number =
    resolvedState && resolvedState.order ? resolvedState.order : 0;
  const hasResolvedState: boolean = resolvedOrder > 0;

  const unacknowledgedCandidates: Array<EpisodeAutoAcknowledgeCandidate> =
    candidates.filter((candidate: EpisodeAutoAcknowledgeCandidate): boolean => {
      return !AcknowledgedStateUtil.isAcknowledged({
        list: data.kind.stateList,
        states: states,
        stateId: candidate.currentStateId,
      });
    });

  if (unacknowledgedCandidates.length === 0) {
    return 0;
  }

  let acknowledgedCount: number = 0;

  for (const candidate of unacknowledgedCandidates) {
    try {
      const didAcknowledge: boolean = await data.kind.withEpisodeLock(
        candidate.episodeId,
        async (): Promise<boolean> => {
          const snapshot: EpisodeAutoAcknowledgeSnapshot | null =
            await data.kind.readEpisodeSnapshot(candidate.episodeId);

          if (!snapshot || snapshot.resolvedAt) {
            return false;
          }

          const isAlreadyAcknowledged: boolean =
            AcknowledgedStateUtil.isAcknowledged({
              list: data.kind.stateList,
              states: states,
              stateId: snapshot.currentStateId,
            });

          if (isAlreadyAcknowledged) {
            return false;
          }

          const counts: EpisodeAutoAcknowledgeMemberCounts =
            await data.kind.countEpisodeMembers({
              episodeId: candidate.episodeId,
              acknowledgedOrder,
              resolvedOrder,
            });

          const hasResolveDelay: boolean =
            hasResolvedState &&
            counts.memberCount > 0 &&
            counts.unacknowledgedCount === 0 &&
            counts.unresolvedCount === 0 &&
            Boolean(snapshot.groupingRuleId)
              ? await data.kind.hasResolveDelay(snapshot.groupingRuleId!)
              : false;

          if (
            !shouldAutoAcknowledgeEpisode({
              counts,
              hasAcknowledgedState: true,
              isEpisodeAcknowledged: false,
              hasResolvedState,
              hasResolveDelay,
            })
          ) {
            return false;
          }

          await data.kind.acknowledgeEpisode(candidate.episodeId);
          return true;
        },
      );

      if (didAcknowledge) {
        acknowledgedCount++;
      }
    } catch (error: unknown) {
      if (isAlreadyHandledAckRefusal(error)) {
        continue;
      }

      logger.error(
        `EpisodeAutoAcknowledge: failed to auto-acknowledge ${data.kind.label} ${candidate.episodeId.toString()}: ${error}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );
    }
  }

  return acknowledgedCount;
}

function parseCandidateRows(
  rows: Array<unknown>,
): Array<EpisodeAutoAcknowledgeCandidate> {
  const candidates: Array<EpisodeAutoAcknowledgeCandidate> = [];

  for (const row of rows as Array<{
    episodeId?: string | null | undefined;
    currentStateId?: string | null | undefined;
    groupingRuleId?: string | null | undefined;
  }>) {
    if (!row.episodeId) {
      continue;
    }

    candidates.push({
      episodeId: new ObjectID(String(row.episodeId)),
      currentStateId: row.currentStateId
        ? new ObjectID(String(row.currentStateId))
        : null,
      groupingRuleId: row.groupingRuleId
        ? new ObjectID(String(row.groupingRuleId))
        : null,
    });
  }

  return candidates;
}

function parseCountsRow(
  rows: Array<unknown>,
): EpisodeAutoAcknowledgeMemberCounts {
  const row:
    | {
        memberCount?: number | string | undefined;
        unacknowledgedCount?: number | string | undefined;
        unresolvedCount?: number | string | undefined;
      }
    | undefined = (
    rows as Array<{
      memberCount?: number | string | undefined;
      unacknowledgedCount?: number | string | undefined;
      unresolvedCount?: number | string | undefined;
    }>
  )[0];

  if (!row) {
    return {
      memberCount: 0,
      unacknowledgedCount: 0,
      unresolvedCount: 0,
    };
  }

  return {
    memberCount: Number(row.memberCount) || 0,
    unacknowledgedCount: Number(row.unacknowledgedCount) || 0,
    unresolvedCount: Number(row.unresolvedCount) || 0,
  };
}

export const ALERT_EPISODE_AUTO_ACKNOWLEDGE: EpisodeAutoAcknowledgeKind = {
  label: "alert episode",
  stateList: StateListType.AlertState,
  tables: ALERT_TABLES,
  findOpenEpisodesForRecords: async (data: {
    projectId: ObjectID;
    recordIds: Array<ObjectID>;
  }): Promise<Array<EpisodeAutoAcknowledgeCandidate>> => {
    const rows: Array<unknown> =
      await AlertEpisodeMemberService.getRepository().manager.query(
        getOpenEpisodesForRecordsSql(ALERT_TABLES),
        [
          data.projectId.toString(),
          data.recordIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        ],
      );

    return parseCandidateRows(rows);
  },
  readProjectStates: async (
    projectId: ObjectID,
  ): Promise<Array<EpisodeAutoAcknowledgeState>> => {
    return (await AlertStateService.getAllAlertStates({
      projectId: projectId,
      props: {
        isRoot: true,
      },
    })) as Array<AlertState>;
  },
  readEpisodeSnapshot: async (
    episodeId: ObjectID,
  ): Promise<EpisodeAutoAcknowledgeSnapshot | null> => {
    const episode: AlertEpisode | null = await AlertEpisodeService.findOneById({
      id: episodeId,
      select: {
        _id: true,
        resolvedAt: true,
        currentAlertStateId: true,
        alertGroupingRuleId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!episode) {
      return null;
    }

    return {
      resolvedAt: episode.resolvedAt || null,
      currentStateId: episode.currentAlertStateId || null,
      groupingRuleId: episode.alertGroupingRuleId || null,
    };
  },
  countEpisodeMembers: async (data: {
    episodeId: ObjectID;
    acknowledgedOrder: number;
    resolvedOrder: number;
  }): Promise<EpisodeAutoAcknowledgeMemberCounts> => {
    const rows: Array<unknown> =
      await AlertEpisodeMemberService.getRepository().manager.query(
        getEpisodeAckCountsSql(ALERT_TABLES),
        [data.episodeId.toString(), data.acknowledgedOrder, data.resolvedOrder],
      );

    return parseCountsRow(rows);
  },
  hasResolveDelay: async (groupingRuleId: ObjectID): Promise<boolean> => {
    const rule: AlertGroupingRule | null =
      await AlertGroupingRuleService.findOneById({
        id: groupingRuleId,
        select: {
          enableResolveDelay: true,
          resolveDelayMinutes: true,
        },
        props: {
          isRoot: true,
        },
      });

    return Boolean(
      rule?.enableResolveDelay && (rule.resolveDelayMinutes || 0) > 0,
    );
  },
  acknowledgeEpisode: async (episodeId: ObjectID): Promise<void> => {
    await AlertEpisodeService.acknowledgeEpisode(
      episodeId,
      undefined,
      false,
      EPISODE_ACKNOWLEDGED_ALL_ALERTS_ACKNOWLEDGED,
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

export const INCIDENT_EPISODE_AUTO_ACKNOWLEDGE: EpisodeAutoAcknowledgeKind = {
  label: "incident episode",
  stateList: StateListType.IncidentState,
  tables: INCIDENT_TABLES,
  findOpenEpisodesForRecords: async (data: {
    projectId: ObjectID;
    recordIds: Array<ObjectID>;
  }): Promise<Array<EpisodeAutoAcknowledgeCandidate>> => {
    const rows: Array<unknown> =
      await IncidentEpisodeMemberService.getRepository().manager.query(
        getOpenEpisodesForRecordsSql(INCIDENT_TABLES),
        [
          data.projectId.toString(),
          data.recordIds.map((id: ObjectID): string => {
            return id.toString();
          }),
        ],
      );

    return parseCandidateRows(rows);
  },
  readProjectStates: async (
    projectId: ObjectID,
  ): Promise<Array<EpisodeAutoAcknowledgeState>> => {
    return (await IncidentStateService.getAllIncidentStates({
      projectId: projectId,
      props: {
        isRoot: true,
      },
    })) as Array<IncidentState>;
  },
  readEpisodeSnapshot: async (
    episodeId: ObjectID,
  ): Promise<EpisodeAutoAcknowledgeSnapshot | null> => {
    const episode: IncidentEpisode | null =
      await IncidentEpisodeService.findOneById({
        id: episodeId,
        select: {
          _id: true,
          resolvedAt: true,
          currentIncidentStateId: true,
          incidentGroupingRuleId: true,
        },
        props: {
          isRoot: true,
        },
      });

    if (!episode) {
      return null;
    }

    return {
      resolvedAt: episode.resolvedAt || null,
      currentStateId: episode.currentIncidentStateId || null,
      groupingRuleId: episode.incidentGroupingRuleId || null,
    };
  },
  countEpisodeMembers: async (data: {
    episodeId: ObjectID;
    acknowledgedOrder: number;
    resolvedOrder: number;
  }): Promise<EpisodeAutoAcknowledgeMemberCounts> => {
    const rows: Array<unknown> =
      await IncidentEpisodeMemberService.getRepository().manager.query(
        getEpisodeAckCountsSql(INCIDENT_TABLES),
        [data.episodeId.toString(), data.acknowledgedOrder, data.resolvedOrder],
      );

    return parseCountsRow(rows);
  },
  hasResolveDelay: async (groupingRuleId: ObjectID): Promise<boolean> => {
    const rule: IncidentGroupingRule | null =
      await IncidentGroupingRuleService.findOneById({
        id: groupingRuleId,
        select: {
          enableResolveDelay: true,
          resolveDelayMinutes: true,
        },
        props: {
          isRoot: true,
        },
      });

    return Boolean(
      rule?.enableResolveDelay && (rule.resolveDelayMinutes || 0) > 0,
    );
  },
  acknowledgeEpisode: async (episodeId: ObjectID): Promise<void> => {
    await IncidentEpisodeService.acknowledgeEpisode(
      episodeId,
      undefined,
      false,
      EPISODE_ACKNOWLEDGED_ALL_INCIDENTS_ACKNOWLEDGED,
    );
  },
  withEpisodeLock: async <T>(
    episodeId: ObjectID,
    work: () => Promise<T>,
  ): Promise<T> => {
    return await EpisodeMembershipLock.run({
      kind: EpisodeMembershipLockKind.Incident,
      episodeId: episodeId,
      work: work,
    });
  },
};

export default class EpisodeAutoAcknowledge {
  public static async acknowledgeAlertEpisodesIfAllAlertsAcknowledged(data: {
    projectId: ObjectID;
    alertIds: Array<ObjectID>;
  }): Promise<number> {
    return await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind: ALERT_EPISODE_AUTO_ACKNOWLEDGE,
      projectId: data.projectId,
      recordIds: data.alertIds,
    });
  }

  public static async acknowledgeIncidentEpisodesIfAllIncidentsAcknowledged(data: {
    projectId: ObjectID;
    incidentIds: Array<ObjectID>;
  }): Promise<number> {
    return await acknowledgeEpisodesIfAllMembersAcknowledged({
      kind: INCIDENT_EPISODE_AUTO_ACKNOWLEDGE,
      projectId: data.projectId,
      recordIds: data.incidentIds,
    });
  }
}
