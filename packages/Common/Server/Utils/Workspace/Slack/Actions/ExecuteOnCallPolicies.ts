import SlackActionAnswer, { SlackAnswerPlace } from "./Answer";
import { SlackRequest } from "./Auth";
import SlackActionAuthorization, {
  SlackAuthorizedEvent,
} from "./Authorization";
import OnCallDutyPolicyExecutionLog from "../../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import ObjectID from "../../../../../Types/ObjectID";
import OnCallDutyPolicyService from "../../../../Services/OnCallDutyPolicyService";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { WorkspaceLatePress } from "../../WorkspaceActionAnswers";
import { WorkspaceActionResource } from "../../WorkspaceActionAuthorization";
import {
  WorkspaceOnCallPoliciesExecution,
  getOnCallPoliciesNotStartedAnswer,
  logOnCallPolicyFaults,
} from "../../WorkspaceExecuteOnCallPolicyForm";
import WorkspaceMemberActions, {
  WorkspaceEvent,
} from "../../WorkspaceMemberActions";

/*
 * SLACK'S EXECUTE ON-CALL POLICY, SENT (#13651).
 *
 * The modal of an incident's, an alert's or an episode's Execute On-Call
 * Policy picks one policy or several, and each record's actions hand what
 * was picked here, so the four start them the same way:
 *
 *   - The member is asked first, as for any press: may they start a run
 *     for this record, and read every policy picked. A refusal is told to
 *     them in place, and nobody is paged.
 *   - On a record that is resolved already, they are told so
 *     (WorkspaceLatePress.ExecuteOnCallPolicy), and nobody is paged.
 *   - Then each policy is started, as the member
 *     (WorkspaceMemberActions.executeOnCallPolicies). With every one
 *     started, nothing more is said, as for any form Slack closes. With
 *     one picked and refused, the refusal is told as it always was:
 *     "Could not execute the on-call policy: ...". With several, those
 *     not started are named, each with why, and how many others were
 *     (WorkspaceExecuteOnCallPolicyForm).
 */
export default class SlackExecuteOnCallPolicies {
  @CaptureSpan()
  public static async execute(data: {
    requester: SlackRequest;
    // The record the policies page about.
    event: WorkspaceEvent;
    // Completes "You do not have permission to ...": "execute an on-call policy for this alert".
    action: string;
    // The policies picked, each once (readPickedOnCallPolicyIds).
    policyIds: Array<ObjectID>;
  }): Promise<void> {
    const authorized: SlackAuthorizedEvent | null =
      await SlackActionAuthorization.authorizeEvent({
        requester: data.requester,
        modelType: OnCallDutyPolicyExecutionLog,
        action: data.action,
        event: data.event,
        resources: data.policyIds.map(
          (policyId: ObjectID): WorkspaceActionResource => {
            return { service: OnCallDutyPolicyService, id: policyId };
          },
        ),
      });

    if (!authorized) {
      return;
    }

    const { props, event } = authorized;

    // Resolved already: nobody is paged, and the person is told why.
    if ((await WorkspaceMemberActions.getStanding(event)).isResolved) {
      await SlackActionAnswer.answerAlready({
        source: data.requester,
        event: event,
        press: WorkspaceLatePress.ExecuteOnCallPolicy,
      });

      return;
    }

    /*
     * Executed by the member, as the dashboard's Execute On-Call Policy
     * executes them for them: an execution log per policy, triggered by
     * the record.
     */
    await SlackActionAuthorization.runForRequester({
      requester: data.requester,
      action: "execute the on-call policy",
      run: async (): Promise<void> => {
        const execution: WorkspaceOnCallPoliciesExecution =
          await WorkspaceMemberActions.executeOnCallPolicies({
            event: event,
            onCallDutyPolicyIds: data.policyIds,
            props: props,
          });

        if (execution.notStarted.length === 0) {
          return;
        }

        // One policy picked: its refusal, as the form always told it.
        if (data.policyIds.length === 1) {
          throw execution.notStarted[0]!.error;
        }

        logOnCallPolicyFaults({ execution: execution, chat: "Slack" });

        const place: SlackAnswerPlace | null = SlackActionAnswer.getPlace(
          data.requester,
        );

        if (!place) {
          return;
        }

        await SlackActionAnswer.answer({
          place: place,
          answer: getOnCallPoliciesNotStartedAnswer(execution),
        });
      },
    });
  }
}
