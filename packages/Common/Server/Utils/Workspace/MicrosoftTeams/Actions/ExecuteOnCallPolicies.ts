import { TurnContext } from "../Botbuilder";
import MicrosoftTeamsActionAnswer from "../MicrosoftTeamsActionAnswer";
import MicrosoftTeamsReplies from "../MicrosoftTeamsReplies";
import OnCallDutyPolicyExecutionLog from "../../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../../Types/ObjectID";
import OnCallDutyPolicyService from "../../../../Services/OnCallDutyPolicyService";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import { WorkspaceLatePress } from "../../WorkspaceActionAnswers";
import { WorkspaceActionResource } from "../../WorkspaceActionAuthorization";
import {
  WorkspaceOnCallPoliciesExecution,
  getOnCallPoliciesNotStartedAnswer,
  getOnCallPoliciesStartedMarkdown,
  logOnCallPolicyFaults,
} from "../../WorkspaceExecuteOnCallPolicyForm";
import { mdText } from "../../../../../Utils/Markdown/FeedMarkdown";
import WorkspaceMemberActions, {
  WorkspaceEvent,
  WorkspaceEventRecord,
} from "../../WorkspaceMemberActions";

/*
 * MICROSOFT TEAMS' EXECUTE ON-CALL POLICY, SENT (#13651).
 *
 * The card of an incident's, an alert's or an episode's Execute On-Call
 * Policy picks one policy or several, and each record's actions hand what
 * was picked here, so the four start them the same way:
 *
 *   - The member is asked first, as for any press: may they start a run
 *     for this record, and read every policy picked. A refusal is thrown,
 *     for the card's press to answer as it answers any (nobody is paged).
 *   - On a record that is resolved already, they are told who resolved it
 *     (WorkspaceLatePress.ExecuteOnCallPolicy), as Slack tells them, and
 *     nobody is paged: not one refusal per policy picked.
 *   - Then each policy is started, as the member
 *     (WorkspaceMemberActions.executeOnCallPolicies).
 *   - Every one started: "✅ On-call policy started." or "✅ 3 on-call
 *     policies started.", and the card is taken away: the action is done.
 *   - One picked and refused: the refusal is thrown, answered as it always
 *     was, and the card stays to pick another.
 *   - Several picked and some refused: those not started are named, each
 *     with why, and how many others were (WorkspaceExecuteOnCallPolicyForm).
 *     Once one of them started, the card is taken away, so pressing it
 *     again cannot start that one twice; with none started, it stays.
 */
export default class MicrosoftTeamsExecuteOnCallPolicies {
  @CaptureSpan()
  public static async execute(data: {
    turnContext: TurnContext;
    props: DatabaseCommonInteractionProps;
    // The record the policies page about.
    event: WorkspaceEvent;
    // Completes "You do not have permission to ...": "execute an on-call policy for this alert".
    action: string;
    // The policies picked, each once (readPickedOnCallPolicyIds).
    policyIds: Array<ObjectID>;
  }): Promise<void> {
    const event: WorkspaceEventRecord = await WorkspaceMemberActions.authorize({
      props: data.props,
      modelType: OnCallDutyPolicyExecutionLog,
      action: data.action,
      event: data.event,
      resources: data.policyIds.map(
        (policyId: ObjectID): WorkspaceActionResource => {
          return { service: OnCallDutyPolicyService, id: policyId };
        },
      ),
    });

    // Resolved already: nobody is paged, and the person is told why.
    if ((await WorkspaceMemberActions.getStanding(event)).isResolved) {
      await MicrosoftTeamsActionAnswer.replyAlready({
        turnContext: data.turnContext,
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
    const execution: WorkspaceOnCallPoliciesExecution =
      await WorkspaceMemberActions.executeOnCallPolicies({
        event: event,
        onCallDutyPolicyIds: data.policyIds,
        props: data.props,
      });

    // One policy picked: its refusal, as the card always answered it.
    if (data.policyIds.length === 1 && execution.notStarted.length === 1) {
      throw execution.notStarted[0]!.error;
    }

    logOnCallPolicyFaults({ execution: execution, chat: "Microsoft Teams" });

    if (execution.notStarted.length === 0) {
      await MicrosoftTeamsReplies.sendBestEffort(
        data.turnContext,
        mdText`✅ ${getOnCallPoliciesStartedMarkdown(
          execution.started.length,
        )}`.toString(),
      );
    } else {
      // Placed as text: the names are the project's.
      await MicrosoftTeamsActionAnswer.reply({
        turnContext: data.turnContext,
        answer: getOnCallPoliciesNotStartedAnswer(execution),
      });
    }

    // Nothing started: the card stays, as after any refusal.
    if (execution.started.length === 0) {
      return;
    }

    /*
     * The action is done: a refused reply or a failed delete of the
     * form must not read as a failed action, which invites a repeat.
     */
    await MicrosoftTeamsReplies.deleteBestEffort(
      data.turnContext,
      data.turnContext.activity.replyToId,
    );
  }
}
