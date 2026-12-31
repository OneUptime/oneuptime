import Dictionary from "Common/Types/Dictionary";
import ObjectID from "Common/Types/ObjectID";
import EqualToOrNull from "Common/Types/BaseDatabase/EqualToOrNull";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import LessThanOrEqual from "Common/Types/BaseDatabase/LessThanOrEqual";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { UserOverrideTimes } from "Common/Types/OnCallDutyPolicy/UserOverrideOverlap";
import { UserOverrideContext } from "Common/Types/OnCallDutyPolicy/UserOverrideUtil";
import OneUptimeDate from "Common/Types/Date";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyUserOverride from "Common/Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import ProjectMembershipLoader, {
  ProjectMembershipAnswer,
  ProjectMembershipStatus,
} from "../../../Utils/ProjectMembershipLoader";
import { useEffect, useMemo, useState } from "react";

/*
 * Shared resolution of "which user overrides does this schedule's UI have to
 * honour, and whose substitution is it".
 *
 * Every on-call surface answers one question — who is covering — and they must
 * all answer it the same way alert routing does. Routing resolves a schedule
 * through OnCallDutyPolicyScheduleService with the escalating policy's id, so it
 * applies the SCHEDULE'S OWN overrides, that policy's POLICY-SCOPED ones and the
 * GLOBAL ones. Before this module each dashboard surface improvised: the
 * calendar fetched global overrides only, and the per-layer cards fetched none
 * at all, so the same page could name three different people as "on call now".
 * https://github.com/OneUptime/oneuptime/issues/3411
 */

export interface OverrideUserInfo {
  name: string;
  email: string;
}

export enum PolicyContextState {
  // Still discovering which policies escalate to this schedule.
  Resolving = "Resolving",
  // Exactly one policy in service escalates here; its scoped overrides apply.
  SinglePolicy = "SinglePolicy",
  // Zero, or more than one — no policy's own overrides can apply.
  PolicyAgnostic = "PolicyAgnostic",
}

export interface ScheduleOverrideResolution {
  /*
   * Ready to hand straight to UserOverrideUtil.applyOverridesToEvents, already
   * narrowed to overrides that target a user who actually appears in this
   * schedule. Each carries its id and when it was added: the active
   * overrides card edits one by its id, and marks two saved before overlaps
   * were refused (UserOverrideOverlap.getOverlapNotes).
   */
  records: Array<UserOverrideTimes>;
  /*
   * What the schedule is resolved for: itself, whose own overrides apply, and
   * the policy whose scoped overrides apply - none when policy-agnostic.
   * Spread it into the resolver — it drops every override of a schedule or a
   * policy it is not told about, so fetching them is only half the job.
   */
  context: UserOverrideContext;
  policyContextState: PolicyContextState;
  // Distinct policies in service escalating to this schedule. For explanatory copy only.
  attachedPolicyCount: number;
  // userId -> display info, for substitutes and the users they are covering.
  userInfoById: Dictionary<OverrideUserInfo>;
  /*
   * policyId -> policy name, for every POLICY-SCOPED override in `records`.
   *
   * A scoped override only re-routes alerts escalating through its own policy,
   * which is a materially different promise from a global one - so a surface
   * that shows the substitution has to be able to name the policy it is limited
   * to. Absent for a policy the viewer cannot read; callers fall back to the
   * unnamed "policy override" wording rather than claiming global reach.
   */
  policyNameById: Dictionary<string>;
}

/*
 * POLICY CONTEXT
 *
 * A schedule is not owned by a policy: any number of policies can escalate to it
 * through their escalation rules. The server resolves this the only way a single
 * stored roster can — if EXACTLY ONE policy pages whoever is on call in the
 * schedule it resolves in that policy's context (single_attached_policy_id),
 * otherwise it stays policy-agnostic, because one roster row cannot represent
 * divergent per-policy substitutions. An archived policy pages nobody, and a rule
 * that pages the next person in the rotation does not page whoever is on call:
 * neither counts. The dashboard mirrors that rule exactly, so the calendar can
 * never contradict the roster banner printed above it.
 */
async function resolvePolicyContext(
  scheduleId: string,
): Promise<{ policyContextId: string; attachedPolicyCount: number }> {
  const result: ListResult<OnCallDutyPolicyEscalationRuleSchedule> =
    await ModelAPI.getList<OnCallDutyPolicyEscalationRuleSchedule>({
      modelType: OnCallDutyPolicyEscalationRuleSchedule,
      query: {
        onCallDutyPolicyScheduleId: new ObjectID(scheduleId),
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        onCallDutyPolicyId: true,
        onCallDutyPolicy: {
          isArchived: true,
        },
        pageNextInRotation: true,
      },
      sort: {},
    });

  /*
   * A policy can reference the same schedule from several escalation rules (a
   * first-page rule and a re-page rule, say). That is still ONE policy context,
   * so count DISTINCT policies — counting rows would misread an ordinary
   * two-rule policy as ambiguous and silently drop its overrides.
   */
  const distinctPolicyIds: Set<string> = new Set<string>();
  for (const join of result.data) {
    if (join.pageNextInRotation || join.onCallDutyPolicy?.isArchived) {
      continue;
    }

    const policyId: string | undefined = join.onCallDutyPolicyId?.toString();
    if (policyId) {
      distinctPolicyIds.add(policyId);
    }
  }

  return {
    policyContextId:
      distinctPolicyIds.size === 1 ? Array.from(distinctPolicyIds)[0]! : "",
    attachedPolicyCount: distinctPolicyIds.size,
  };
}

/*
 * Mirrors OnCallDutyPolicyScheduleService.fetchOverridesForSchedule: overrides
 * overlapping the window, in scope for the schedule and the policy context, and
 * targeting a user who is actually on this schedule.
 */
async function fetchOverrides(params: {
  projectId: ObjectID;
  scheduleId: string;
  policyContextId: string;
  scheduleUserIds: Set<string>;
  windowStart: Date;
  windowEnd: Date;
}): Promise<Array<OnCallDutyPolicyUserOverride>> {
  const result: ListResult<OnCallDutyPolicyUserOverride> =
    await ModelAPI.getList<OnCallDutyPolicyUserOverride>({
      modelType: OnCallDutyPolicyUserOverride,
      query: {
        projectId: params.projectId,
        startsAt: new LessThanOrEqual<Date>(params.windowEnd),
        endsAt: new GreaterThanOrEqual<Date>(params.windowStart),
        /*
         * With a policy context: that policy's overrides PLUS the global ones.
         * Without one: global only. Never another policy's overrides — those
         * apply when that policy escalates, not here.
         */
        onCallDutyPolicyId: params.policyContextId
          ? new EqualToOrNull<string>(params.policyContextId)
          : new IsNull(),
        /*
         * And the schedule's own, never another schedule's: an override on a
         * schedule names no policy either, so the filter above lets every one
         * of them through.
         */
        onCallDutyPolicyScheduleId: params.scheduleId
          ? new EqualToOrNull<string>(params.scheduleId)
          : new IsNull(),
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        _id: true,
        createdAt: true,
        startsAt: true,
        endsAt: true,
        overrideUserId: true,
        routeAlertsToUserId: true,
        onCallDutyPolicyId: true,
        onCallDutyPolicyScheduleId: true,
        // Named on screen so a scoped override can say WHICH policy it covers.
        onCallDutyPolicy: {
          name: true,
        },
        overrideUser: {
          name: true,
          email: true,
        },
        routeAlertsToUser: {
          name: true,
          email: true,
        },
      },
      /*
       * Of two saved before overlaps were refused, the one used is the one
       * that starts first, then the one added first - the order the server
       * reads them in (OnCallDutyPolicyScheduleService), which
       * applyOverridesToEvents follows.
       */
      sort: {
        startsAt: SortOrder.Ascending,
        createdAt: SortOrder.Ascending,
      },
    });

  return result.data.filter((override: OnCallDutyPolicyUserOverride) => {
    return params.scheduleUserIds.has(
      override.overrideUserId?.toString() || "",
    );
  });
}

/*
 * The overrides whose cover nothing pages, because they are not a member of
 * the project: only invited to it, or gone from it. The person away keeps
 * their turns then, as they do when a page goes out (#22214). An override
 * that is over keeps the cover it had, though they have left since.
 */
async function getOverridesWithoutTheirCover(params: {
  projectId: ObjectID;
  overrides: Array<OnCallDutyPolicyUserOverride>;
}): Promise<Set<OnCallDutyPolicyUserOverride>> {
  const now: Date = OneUptimeDate.getCurrentDate();

  const memberships: Array<ProjectMembershipAnswer> = await Promise.all(
    params.overrides.map((override: OnCallDutyPolicyUserOverride) => {
      return ProjectMembershipLoader.getMembership({
        projectId: params.projectId,
        userId: override.routeAlertsToUserId,
      });
    }),
  );

  return new Set<OnCallDutyPolicyUserOverride>(
    params.overrides.filter(
      (override: OnCallDutyPolicyUserOverride, index: number) => {
        return (
          memberships[index] === ProjectMembershipStatus.Invited ||
          (memberships[index] === ProjectMembershipStatus.NotMember &&
            OneUptimeDate.isAfter(override.endsAt!, now))
        );
      },
    ),
  );
}

/*
 * Nothing resolved, and nothing to resolve: no project, or a schedule with
 * nobody on any layer. There is no policy context to discover, so this is a
 * final answer rather than a pending one.
 */
const NOTHING_TO_RESOLVE: ScheduleOverrideResolution = {
  records: [],
  context: {},
  policyContextState: PolicyContextState.PolicyAgnostic,
  attachedPolicyCount: 0,
  userInfoById: {},
  policyNameById: {},
};

/*
 * The initial state, before the first effect runs. Deliberately Resolving and
 * not PolicyAgnostic: a caller that renders an explanation of which overrides
 * were applied would otherwise print the global-only wording for one frame and
 * then replace it, which reads as the screen changing its mind.
 */
const PENDING_RESOLUTION: ScheduleOverrideResolution = {
  ...NOTHING_TO_RESOLVE,
  policyContextState: PolicyContextState.Resolving,
};

/*
 * An override changed from a part of the page that does not hold the
 * schedule's refresh key - Edit on the active overrides card: every
 * schedule on the page reads its overrides again
 * (notifyScheduleUserOverridesChanged).
 */
let scheduleOverridesChangeCount: number = 0;
const scheduleOverridesListeners: Set<() => void> = new Set<() => void>();

export function notifyScheduleUserOverridesChanged(): void {
  scheduleOverridesChangeCount++;

  for (const listener of Array.from(scheduleOverridesListeners)) {
    listener();
  }
}

// How many times the overrides were changed so (notifyScheduleUserOverridesChanged).
function useScheduleOverridesChangeCount(): number {
  const [count, setCount] = useState<number>(scheduleOverridesChangeCount);

  useEffect(() => {
    const listener: () => void = (): void => {
      setCount(scheduleOverridesChangeCount);
    };

    scheduleOverridesListeners.add(listener);

    return () => {
      scheduleOverridesListeners.delete(listener);
    };
  }, []);

  return count;
}

export interface UseScheduleUserOverridesParams {
  /*
   * The schedule being displayed. Without it (an unsaved schedule, say) there
   * are no overrides of its own and nothing to resolve a policy context
   * against, and only global overrides can be claimed to apply.
   */
  onCallDutyPolicyScheduleId?: ObjectID | undefined;
  // Users appearing on the schedule's layers; overrides for anyone else are noise.
  scheduleUserIds: Set<string>;
  windowStart: Date;
  windowEnd: Date;
  /*
   * Changed by the caller when it knows the overrides changed - somebody was
   * just skipped from this page - so they are read again at once.
   */
  refreshKey?: number | undefined;
}

/**
 * Resolve the overrides in force for a schedule over a time window.
 *
 * Returns a policy-agnostic empty resolution while the policy context is still
 * being discovered, so callers never render a global-only answer that a later
 * render contradicts — a roster screen that names one person and then swaps in
 * another a moment later is worse than one that renders a beat late.
 */
export function useScheduleUserOverrides(
  params: UseScheduleUserOverridesParams,
): ScheduleOverrideResolution {
  const [resolution, setResolution] =
    useState<ScheduleOverrideResolution>(PENDING_RESOLUTION);

  const changeCount: number = useScheduleOverridesChangeCount();

  const scheduleIdString: string =
    params.onCallDutyPolicyScheduleId?.toString() || "";

  /*
   * Effects key on primitives, not on the Set / Date objects themselves: those
   * are rebuilt on every render by the callers, and a reference dependency
   * would refetch forever.
   */
  const userIdKey: string = useMemo(() => {
    return Array.from(params.scheduleUserIds).sort().join(",");
  }, [params.scheduleUserIds]);

  const windowStartMs: number = params.windowStart.getTime();
  const windowEndMs: number = params.windowEnd.getTime();

  useEffect(() => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId || params.scheduleUserIds.size === 0) {
      setResolution(NOTHING_TO_RESOLVE);
      return;
    }

    let isCancelled: boolean = false;

    setResolution((previous: ScheduleOverrideResolution) => {
      return { ...previous, policyContextState: PolicyContextState.Resolving };
    });

    const load: () => Promise<void> = async (): Promise<void> => {
      let policyContextId: string = "";
      let attachedPolicyCount: number = 0;

      if (scheduleIdString) {
        try {
          const context: {
            policyContextId: string;
            attachedPolicyCount: number;
          } = await resolvePolicyContext(scheduleIdString);
          policyContextId = context.policyContextId;
          attachedPolicyCount = context.attachedPolicyCount;
        } catch {
          /*
           * Fail closed to global-only. Showing fewer substitutions than really
           * apply is a smaller lie than inventing one from a policy we could
           * not confirm.
           */
          policyContextId = "";
          attachedPolicyCount = 0;
        }
      }

      if (isCancelled) {
        return;
      }

      let overrides: Array<OnCallDutyPolicyUserOverride> = [];

      try {
        overrides = await fetchOverrides({
          projectId: projectId,
          scheduleId: scheduleIdString,
          policyContextId: policyContextId,
          scheduleUserIds: params.scheduleUserIds,
          windowStart: new Date(windowStartMs),
          windowEnd: new Date(windowEndMs),
        });
      } catch {
        overrides = [];
      }

      const withoutTheirCover: Set<OnCallDutyPolicyUserOverride> =
        await getOverridesWithoutTheirCover({
          projectId: projectId,
          overrides: overrides,
        });

      if (isCancelled) {
        return;
      }

      const userInfoById: Dictionary<OverrideUserInfo> = {};
      const policyNameById: Dictionary<string> = {};
      for (const override of overrides) {
        const overridePolicyId: string =
          override.onCallDutyPolicyId?.toString() || "";
        const overridePolicyName: string =
          override.onCallDutyPolicy?.name?.toString() || "";
        if (overridePolicyId && overridePolicyName) {
          policyNameById[overridePolicyId] = overridePolicyName;
        }

        const overriddenId: string = override.overrideUserId?.toString() || "";
        const substituteId: string =
          override.routeAlertsToUserId?.toString() || "";

        if (
          overriddenId &&
          override.overrideUser &&
          !userInfoById[overriddenId]
        ) {
          userInfoById[overriddenId] = {
            name: override.overrideUser.name?.toString() || "",
            email: override.overrideUser.email?.toString() || "",
          };
        }

        if (
          substituteId &&
          override.routeAlertsToUser &&
          !userInfoById[substituteId]
        ) {
          userInfoById[substituteId] = {
            name: override.routeAlertsToUser.name?.toString() || "",
            email: override.routeAlertsToUser.email?.toString() || "",
          };
        }
      }

      setResolution({
        records: overrides.map(
          (override: OnCallDutyPolicyUserOverride): UserOverrideTimes => {
            return {
              id: override._id?.toString() || null,
              createdAt: override.createdAt
                ? OneUptimeDate.fromString(override.createdAt)
                : null,
              overrideUserId: override.overrideUserId?.toString() || "",
              // None for a skip: the next person in the rotation covers.
              routeAlertsToUserId:
                override.routeAlertsToUserId?.toString() || null,
              isCoverNotAMember: withoutTheirCover.has(override),
              startsAt: override.startsAt!,
              endsAt: override.endsAt!,
              onCallDutyPolicyId:
                override.onCallDutyPolicyId?.toString() || null,
              onCallDutyPolicyScheduleId:
                override.onCallDutyPolicyScheduleId?.toString() || null,
            };
          },
        ),
        context: {
          currentOnCallDutyPolicyScheduleId: scheduleIdString || undefined,
          currentOnCallDutyPolicyId: policyContextId || undefined,
        },
        policyContextState: policyContextId
          ? PolicyContextState.SinglePolicy
          : PolicyContextState.PolicyAgnostic,
        attachedPolicyCount,
        userInfoById,
        policyNameById,
      });
    };

    load();

    return () => {
      isCancelled = true;
    };
    /*
     * params.scheduleUserIds is read in the body but absent here on purpose:
     * userIdKey is its stable, order-independent projection, and depending on
     * the Set itself would refetch on every render.
     */
  }, [
    scheduleIdString,
    userIdKey,
    windowStartMs,
    windowEndMs,
    params.refreshKey || 0,
    changeCount,
  ]);

  return resolution;
}
