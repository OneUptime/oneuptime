import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import BadDataException from "Common/Types/Exception/BadDataException";
import ObjectID from "Common/Types/ObjectID";
import { OnCallPageRecordType } from "Common/Types/OnCallDutyPolicy/OnCallPagePassOn";
import { translationKey } from "Common/Types/Translator";
import UserNotificationEventType from "Common/Types/UserNotification/UserNotificationEventType";

/*
 * EXECUTE SEVERAL ON-CALL POLICIES AT ONCE (#13651).
 *
 * In a major incident a NOC pages several teams - the checkout team, the
 * payments team, the database team - and the Execute On-Call Policy dialog
 * of an incident, an alert or an episode picked one policy at a time: it was
 * opened once per team. It now picks several, and starts each of them.
 *
 * Starting several is starting each one as the dialog started its one
 * policy before: one run (OnCallDutyPolicyExecutionLog) per policy, created
 * with the same request, so the same permissions and the same checks on the
 * server decide each. One after the other, in the order they were picked;
 * one that is refused does not stop the next. Nothing is shared between
 * them: a person on call in two of them is paged by each, as when the
 * policies were started one at a time.
 *
 * Pure, and handed the request (createRun) and the way an error is worded
 * (getErrorMessage), so the dialog's rules are tested without a network.
 */

// What the dialog's form holds: the policies picked, and how they page.
export interface ExecuteOnCallPoliciesFormValues {
  onCallDutyPolicies: Array<string>;
  // Kept informed rather than asked to respond (OnCallObserverPage).
  isObserverPage: boolean;
}

// A policy picked in the dialog: its id, and its name as the picker shows it.
export interface OnCallPolicyToExecute {
  id: string;
  name: string;
}

// A policy whose run was refused, and why, in the server's words.
export interface OnCallPolicyExecutionFailure {
  policy: OnCallPolicyToExecute;
  message: string;
}

// What starting the picked policies came to, each in the order picked.
export interface OnCallPoliciesExecution {
  executed: Array<OnCallPolicyToExecute>;
  failed: Array<OnCallPolicyExecutionFailure>;
}

/*
 * Said when nothing is picked. The dialog's field is required, so nobody
 * meets it there: this is for a caller that hands over no policy at all.
 */
export const NO_ON_CALL_POLICY_PICKED_MESSAGE: string = translationKey(
  "Pick at least one on-call policy.",
);

/*
 * What a run started from a record's feed says about the record: the record
 * that triggered it, and what its notifications are about. As each feed's
 * Execute On-Call Policy form set them, and as Slack's and Microsoft Teams'
 * Execute On-Call Policy set them (WorkspaceMemberActions).
 */
const RUN_TRIGGERS: Record<
  OnCallPageRecordType,
  (run: OnCallDutyPolicyExecutionLog, recordId: ObjectID) => void
> = {
  [OnCallPageRecordType.Incident]: (
    run: OnCallDutyPolicyExecutionLog,
    recordId: ObjectID,
  ): void => {
    run.triggeredByIncidentId = recordId;
    run.userNotificationEventType = UserNotificationEventType.IncidentCreated;
  },
  [OnCallPageRecordType.Alert]: (
    run: OnCallDutyPolicyExecutionLog,
    recordId: ObjectID,
  ): void => {
    run.triggeredByAlertId = recordId;
    run.userNotificationEventType = UserNotificationEventType.AlertCreated;
  },
  [OnCallPageRecordType.IncidentEpisode]: (
    run: OnCallDutyPolicyExecutionLog,
    recordId: ObjectID,
  ): void => {
    run.triggeredByIncidentEpisodeId = recordId;
    run.userNotificationEventType =
      UserNotificationEventType.IncidentEpisodeCreated;
  },
  [OnCallPageRecordType.AlertEpisode]: (
    run: OnCallDutyPolicyExecutionLog,
    recordId: ObjectID,
  ): void => {
    run.triggeredByAlertEpisodeId = recordId;
    run.userNotificationEventType =
      UserNotificationEventType.AlertEpisodeCreated;
  },
};

// One policy's run about a record, as the dialog sends it.
export function buildOnCallPolicyRun(data: {
  recordType: OnCallPageRecordType;
  recordId: ObjectID;
  policyId: string;
  // Kept informed rather than asked to respond (OnCallObserverPage).
  isObserverPage: boolean;
}): OnCallDutyPolicyExecutionLog {
  const run: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();

  run.onCallDutyPolicyId = new ObjectID(data.policyId);
  run.isObserverPage = data.isObserverPage;
  RUN_TRIGGERS[data.recordType](run, data.recordId);

  return run;
}

/*
 * Starts each picked policy, one after the other, and says which started
 * and which were refused, with why. A policy picked twice is started once.
 * Throws, starting nothing, when no policy is picked.
 */
export async function executeOnCallPolicies(data: {
  recordType: OnCallPageRecordType;
  recordId: ObjectID;
  policies: Array<OnCallPolicyToExecute>;
  isObserverPage: boolean;
  createRun: (run: OnCallDutyPolicyExecutionLog) => Promise<unknown>;
  getErrorMessage: (error: unknown) => string;
}): Promise<OnCallPoliciesExecution> {
  const policies: Array<OnCallPolicyToExecute> = data.policies.filter(
    (policy: OnCallPolicyToExecute, index: number): boolean => {
      return (
        data.policies.findIndex((other: OnCallPolicyToExecute): boolean => {
          return other.id === policy.id;
        }) === index
      );
    },
  );

  if (policies.length === 0) {
    throw new BadDataException(NO_ON_CALL_POLICY_PICKED_MESSAGE);
  }

  const execution: OnCallPoliciesExecution = { executed: [], failed: [] };

  for (const policy of policies) {
    try {
      await data.createRun(
        buildOnCallPolicyRun({
          recordType: data.recordType,
          recordId: data.recordId,
          policyId: policy.id,
          isObserverPage: data.isObserverPage,
        }),
      );
      execution.executed.push(policy);
    } catch (error) {
      execution.failed.push({
        policy: policy,
        message: data.getErrorMessage(error),
      });
    }
  }

  return execution;
}

/*
 * What the dialog keeps picked after a run: the policies that were refused,
 * in the order they were picked, so trying again starts only those.
 */
export function getOnCallPoliciesToTryAgain(
  execution: OnCallPoliciesExecution,
): Array<string> {
  return execution.failed.map(
    (failure: OnCallPolicyExecutionFailure): string => {
      return failure.policy.id;
    },
  );
}
