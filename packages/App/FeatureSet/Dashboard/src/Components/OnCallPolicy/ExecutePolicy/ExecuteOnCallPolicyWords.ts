import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { translationKey } from "Common/Types/Translator";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import { EventStanding } from "../../../Utils/EventDuration";

/*
 * EXECUTE ON-CALL POLICY, BY WHERE THE RECORD STANDS (issue #7839).
 *
 * The Actions menu of an incident's, an alert's or an episode's feed starts
 * an on-call policy by hand (OnCallPolicyStartedByHand). Such a run goes on
 * paging, level by level, until somebody it paged answers it or the record
 * is resolved: somebody else acknowledging the record does not stop it -
 * that is how a responder pages another team into a record they are on.
 *
 *   - On a RESOLVED record nothing is started: the server refuses it, in the
 *     words Slack's and Microsoft Teams' own buttons use ("This incident is
 *     resolved, so no on-call policy was started.",
 *     getOnCallPolicyStartedOnResolvedRecordMessage). The menu item says so
 *     before the form is filled in, locked with why, instead of after it is
 *     sent.
 *   - On an ACKNOWLEDGED record, the form says that each policy picked still
 *     pages its people until one of them answers, so whoever starts them
 *     knows that the acknowledgement already there - or another one - will
 *     not stop them.
 *   - On an OPEN record, or one whose state could not be read, the form says
 *     how long each policy pages, and the item is offered as it always was:
 *     the server still has the last word.
 *
 * The form picks one policy or several (ExecuteOnCallPoliciesModal, #13651),
 * and each pages on its own: one of its people answering stops it, not
 * somebody another policy paged. So the sentences say "each policy you
 * pick" and "its people".
 *
 * One table for the four feeds, so they say it in the same words, and every
 * sentence whole for each record: a translation never builds one from
 * pieces.
 */

interface ExecuteOnCallPolicyRecordWords {
  // The form's description on a record nobody acknowledged yet.
  open: string;
  // The form's description on a record somebody acknowledged.
  acknowledged: string;
  // Why the menu item is locked on a resolved record.
  resolved: string;
}

export const EXECUTE_ON_CALL_POLICY_WORDS: Record<
  OnCallPageRecordType,
  ExecuteOnCallPolicyRecordWords
> = {
  [OnCallPageRecordType.Incident]: {
    open: translationKey(
      "Each policy you pick pages its people about this incident, level by level, until one of them answers or the incident is resolved.",
    ),
    acknowledged: translationKey(
      "This incident is acknowledged already. Each policy you pick still pages its people, level by level, until one of them answers or the incident is resolved.",
    ),
    resolved: translationKey(
      "This incident is resolved, so no on-call policy can be started for it.",
    ),
  },
  [OnCallPageRecordType.Alert]: {
    open: translationKey(
      "Each policy you pick pages its people about this alert, level by level, until one of them answers or the alert is resolved.",
    ),
    acknowledged: translationKey(
      "This alert is acknowledged already. Each policy you pick still pages its people, level by level, until one of them answers or the alert is resolved.",
    ),
    resolved: translationKey(
      "This alert is resolved, so no on-call policy can be started for it.",
    ),
  },
  [OnCallPageRecordType.IncidentEpisode]: {
    open: translationKey(
      "Each policy you pick pages its people about this incident episode, level by level, until one of them answers or the episode is resolved.",
    ),
    acknowledged: translationKey(
      "This incident episode is acknowledged already. Each policy you pick still pages its people, level by level, until one of them answers or the episode is resolved.",
    ),
    resolved: translationKey(
      "This incident episode is resolved, so no on-call policy can be started for it.",
    ),
  },
  [OnCallPageRecordType.AlertEpisode]: {
    open: translationKey(
      "Each policy you pick pages its people about this alert episode, level by level, until one of them answers or the episode is resolved.",
    ),
    acknowledged: translationKey(
      "This alert episode is acknowledged already. Each policy you pick still pages its people, level by level, until one of them answers or the episode is resolved.",
    ),
    resolved: translationKey(
      "This alert episode is resolved, so no on-call policy can be started for it.",
    ),
  },
};

// How the Actions menu offers Execute On-Call Policy on a record.
export interface ExecuteOnCallPolicyMenuLock {
  isDisabled: boolean;
  // Why it is locked, as the menu shows it; none while it is offered.
  tooltip: string | undefined;
}

/*
 * Locked with why on a resolved record; offered on every other, and while
 * where the record stands is not known yet (`standing` undefined).
 *
 * Locked with why, too, when the reader may not start an on-call run for
 * the record (`permissionGate`: OnCallDutyPolicyExecutionLog's create,
 * asked with the private record's scope) - on a private incident, alert
 * or episode, a run is started only through a team of theirs that owns it
 * (#8913). Only a definite refusal locks it: while the permission snapshot
 * is still on its way (no reason given), the server decides.
 */
export function getExecuteOnCallPolicyMenuLock(data: {
  recordType: OnCallPageRecordType;
  standing: EventStanding | undefined;
  permissionGate?: PermissionGateResult | undefined;
}): ExecuteOnCallPolicyMenuLock {
  if (data.standing === EventStanding.Resolved) {
    return {
      isDisabled: true,
      tooltip: EXECUTE_ON_CALL_POLICY_WORDS[data.recordType].resolved,
    };
  }

  return getMenuLock(data.permissionGate);
}

/*
 * A record's menu item locked with why by a permission gate's definite
 * refusal - Execute Runbook on an incident or an alert, say - and offered
 * otherwise, also while the permission snapshot is on its way.
 */
export function getMenuLock(
  permissionGate: PermissionGateResult | undefined,
): ExecuteOnCallPolicyMenuLock {
  if (
    permissionGate &&
    !permissionGate.isAllowed &&
    permissionGate.disabledReason
  ) {
    return { isDisabled: true, tooltip: permissionGate.disabledReason };
  }

  return { isDisabled: false, tooltip: undefined };
}

/*
 * The form's description: on an acknowledged record, that each policy
 * picked still pages its people until one of them answers; on a record
 * resolved while the form was open, why nothing will be started; else how
 * long each pages.
 */
export function getExecuteOnCallPolicyDescription(data: {
  recordType: OnCallPageRecordType;
  standing: EventStanding | undefined;
}): string {
  const words: ExecuteOnCallPolicyRecordWords =
    EXECUTE_ON_CALL_POLICY_WORDS[data.recordType];

  switch (data.standing) {
    case EventStanding.Acknowledged:
      return words.acknowledged;
    case EventStanding.Resolved:
      return words.resolved;
    case EventStanding.Open:
    default:
      return words.open;
  }
}
