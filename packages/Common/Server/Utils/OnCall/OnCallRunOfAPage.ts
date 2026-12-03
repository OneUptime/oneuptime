import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyExecutionLogService from "../../Services/OnCallDutyPolicyExecutionLogService";
import Select from "../../Types/Database/Select";
import SharedReads from "../SharedReads";

/*
 * THE RUN A PAGE IS PART OF, AS EVERYBODY WHO PAGES WITH IT READS IT.
 *
 * A level that pages its people reads its run as it starts, to tell which
 * pages may be merged into a person's open page from another run
 * (OnCallPageMerge.findCovers: a page again? a person's page? an
 * observer's? a test?), and each page's messages read it again
 * (UserNotificationRuleService): a page again and its policy's timeout,
 * who paged and why, whether it pages observers. One select holds what
 * each of them asks, so one read answers them all: once for a pass that
 * shares its reads (SharedReads) - a level, a direct page, a delivery the
 * worker sends later - where the merge read it apart before every message
 * read it again (#12333). Outside a pass, each read reads.
 *
 * A read that fails is not kept: each reader's own fallback stands (the
 * merge pages everybody, a message is worded as a first page or a
 * responder's page), and the next reader reads again.
 */
export const RUN_OF_A_PAGE_SELECT: Select<OnCallDutyPolicyExecutionLog> = {
  _id: true,
  onCallDutyPolicyId: true,
  onCallDutyPolicy: {
    name: true,
    acknowledgementTimeoutInMinutes: true,
  },
  triggeredByUserId: true,
  triggeredByWorkflowId: true,
  triggeredByUser: {
    name: true,
    email: true,
  },
  pageMessage: true,
  pageAgainNumber: true,
  isObserverPage: true,
  userNotificationEventType: true,
};

export default class OnCallRunOfAPage {
  public static async read(
    executionLogId: ObjectID,
  ): Promise<OnCallDutyPolicyExecutionLog | null> {
    return await SharedReads.once(
      `OnCallRunOfAPage:${executionLogId.toString().toLowerCase()}`,
      (): Promise<OnCallDutyPolicyExecutionLog | null> => {
        return OnCallDutyPolicyExecutionLogService.findOneById({
          id: executionLogId,
          select: RUN_OF_A_PAGE_SELECT,
          props: {
            isRoot: true,
          },
        });
      },
    );
  }
}
