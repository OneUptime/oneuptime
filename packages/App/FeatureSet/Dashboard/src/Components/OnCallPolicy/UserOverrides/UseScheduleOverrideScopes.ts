import {
  GlobalUserOverrideShortcut,
  GlobalUserOverrideShortcutKind,
  getGlobalUserOverrideShortcut,
} from "./GlobalUserOverrideLock";
import {
  ScheduleOverrideScope,
  getScheduleOverrideScopes,
} from "./ScheduleOverrideScopes";
import {
  UserOverridePolicy,
  fetchSchedulePolicies,
  fetchUserOverrideAddAccess,
} from "./UserOverridePolicies";
import ObjectID from "Common/Types/ObjectID";
import { UserOverrideAddAccess } from "Common/Types/OnCallDutyPolicy/UserOverrideAddAccess";
import ProjectUtil from "Common/UI/Utils/Project";
import { useEffect, useState } from "react";

/*
 * WHERE THE READER MAY ADD AN OVERRIDE FROM ONE SCHEDULE
 * (ScheduleOverrideScopes), as a page needs it: what its dialog offers, and
 * why its button is locked.
 *
 * Somebody who may add overrides anywhere may add one on the schedule and
 * one on every policy at once; the policies that use the schedule join the
 * choice once they are read. For somebody whose permission covers only some
 * policies and schedules the server is asked as well, and until it has
 * answered - or when it could not - the button is locked: only the server
 * weighs what such a permission reaches.
 */

export interface ScheduleOverrideScopes {
  // Where the reader may add one, the one a dialog starts on first.
  scopes: Array<ScheduleOverrideScope>;
  // Why they may add none, in English for the shared components to translate.
  lockedReason: string | null;
  // The server has been asked and has not answered yet: locked until it does.
  isAsking: boolean;
}

interface ScheduleOverrideAnswer {
  onCallDutyPolicyScheduleId: string;
  policies: Array<UserOverridePolicy>;
  // Null for a reader who may add one anywhere: the server is not asked.
  access: UserOverrideAddAccess | null;
}

const NOWHERE: UserOverrideAddAccess = {
  global: false,
  onCallDutyPolicyIds: [],
  onCallDutyPolicyScheduleIds: [],
};

// `scheduleId` is null while there is no schedule to ask about.
const useScheduleOverrideScopes: (
  scheduleId: string | null,
) => ScheduleOverrideScopes = (
  scheduleId: string | null,
): ScheduleOverrideScopes => {
  // Read on every render: the permissions can land after the page first draws.
  const shortcut: GlobalUserOverrideShortcut = getGlobalUserOverrideShortcut();
  const mayAddAnywhere: boolean =
    shortcut.kind === GlobalUserOverrideShortcutKind.Global;
  const isServerAsked: boolean =
    shortcut.kind === GlobalUserOverrideShortcutKind.SomePolicies;

  const [answer, setAnswer] = useState<ScheduleOverrideAnswer | null>(null);

  const mayAddSomewhere: boolean = mayAddAnywhere || isServerAsked;

  useEffect(() => {
    if (!scheduleId || !mayAddSomewhere) {
      return;
    }

    let isCurrent: boolean = true;

    const read: () => Promise<ScheduleOverrideAnswer> =
      async (): Promise<ScheduleOverrideAnswer> => {
        const policies: Array<UserOverridePolicy> = await fetchSchedulePolicies(
          new ObjectID(scheduleId),
        );

        return {
          onCallDutyPolicyScheduleId: scheduleId,
          policies: policies,
          access: isServerAsked
            ? await fetchUserOverrideAddAccess({
                projectId: ProjectUtil.getCurrentProjectId()?.toString() || "",
                onCallDutyPolicyScheduleIds: [scheduleId],
                onCallDutyPolicyIds: policies.map(
                  (policy: UserOverridePolicy): string => {
                    return policy.id;
                  },
                ),
              })
            : null,
        };
      };

    read()
      .then((next: ScheduleOverrideAnswer) => {
        if (isCurrent) {
          setAnswer(next);
        }
      })
      .catch(() => {
        // Not known: no policy is offered, and what is locked stays locked.
        if (isCurrent) {
          setAnswer({
            onCallDutyPolicyScheduleId: scheduleId,
            policies: [],
            access: isServerAsked ? NOWHERE : null,
          });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [scheduleId, mayAddSomewhere, isServerAsked]);

  if (!scheduleId || !mayAddSomewhere) {
    return { scopes: [], lockedReason: shortcut.reason, isAsking: false };
  }

  // An answer about another schedule, or to another question, says nothing here.
  const known: ScheduleOverrideAnswer | null =
    answer &&
    answer.onCallDutyPolicyScheduleId === scheduleId &&
    Boolean(answer.access) === isServerAsked
      ? answer
      : null;

  if (isServerAsked && !known) {
    return { scopes: [], lockedReason: shortcut.reason, isAsking: true };
  }

  const scopes: Array<ScheduleOverrideScope> = getScheduleOverrideScopes({
    onCallDutyPolicyScheduleId: scheduleId,
    policies: known?.policies || [],
    access: known?.access || null,
  });

  return {
    scopes: scopes,
    lockedReason: scopes.length > 0 ? null : shortcut.reason,
    isAsking: false,
  };
};

export default useScheduleOverrideScopes;
