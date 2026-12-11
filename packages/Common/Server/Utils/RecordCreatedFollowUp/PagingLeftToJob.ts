import { JSONObject } from "../../../Types/JSON";
import { OnCallRulesPaging } from "../OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../OnCall/OnCallRulePagingHold";

/*
 * A NEW RECORD'S PAGING STEP, LEFT TO ITS FOLLOW-UP JOB BY THE SERVER THAT
 * MADE THE RECORD WHEN IT FAILED THERE (#13595).
 *
 * A new incident's, alert's or episode's paging step - its on-call rules,
 * then its on-call fan-out - runs where the record was made, among its
 * first steps (RecordCreatedFollowUp). The fan-out throws when it cannot
 * finish: an entry its feed must have that could not be written - "No one
 * was paged" (#13554), "Alert notifications suppressed" (#13540), an
 * episode's "On-Call Policy Executed" (#13595) - or the execution logs it
 * could not read. Where the record was made, that failure was only logged:
 * the step counted as done, the job that runs the rest never ran it again,
 * and on a server that kept running the entry was lost. (A server that
 * stopped left every step not done to the job, which takes them over.)
 *
 * So the step that fails there is left to the job
 * (RecordCreatedFollowUpHandle.leaveToJob): handed over with the rest,
 * under its name, with what the record's on-call rules paged there
 * (toJSON). The job runs it again before the rest
 * (CreatedFollowUpSteps.runLeft), as its take-over runs it - paging only
 * what has not run (OnCallPoliciesStart), writing only the entries its feed
 * lacks - with that same paging (fromJSON): each hold kept, and the
 * policies paged as observers, rather than worked out again from on-call
 * rules that would find the policies they added on the record already, and
 * page those right away.
 */

// The name of an incident's or alert's paging step, where it was made and in its job.
export const PAGING_STEP: string = "paging";

export default class PagingLeftToJob {
  // What the hand-over carries with the step: what the on-call rules paged.
  public static toJSON(paging: OnCallRulesPaging): JSONObject {
    const holds: JSONObject = {};

    for (const [policyId, hold] of paging.holds) {
      const pagingStartsAt: Date = new Date(hold.pagingStartsAt);

      // A hold without a moment holds nothing: it is not kept.
      if (isNaN(pagingStartsAt.getTime())) {
        continue;
      }

      holds[policyId] = {
        pagingStartsAt: pagingStartsAt.toISOString(),
        waitingStatusMessage: hold.waitingStatusMessage,
        ...(hold.isAiHold ? { isAiHold: true } : {}),
      };
    }

    return {
      addedPolicyIds: [...paging.addedPolicyIds],
      observerPolicyIds: [...paging.observerPolicyIds],
      holds: holds,
    };
  }

  /*
   * What the hand-over carries with an episode's paging step when it failed
   * before its on-call rules could run - reading a grouping-rule episode's
   * rule inputs under its membership lock failed (#13653). The follow-up job
   * works out its on-call rules once (OnCallRulesPagingOfCreate.getForTakeOver)
   * before paging.
   */
  public static withOnCallRulesToRun(): JSONObject {
    return {
      onCallRulesToRun: true,
    };
  }

  /*
   * Whether the paging step left to the job still needs its on-call rules
   * worked out before paging (#13653). False for every step left once its
   * on-call rules had already run (#13595).
   */
  public static needsOnCallRules(value: JSONObject): boolean {
    return value["onCallRulesToRun"] === true;
  }

  /*
   * The paging, as the job reads it back. What cannot be read is left out:
   * a list of ids that is not one is empty, and a hold without a moment or
   * a message is dropped.
   */
  public static fromJSON(value: JSONObject): OnCallRulesPaging {
    const holds: Map<string, OnCallRulePagingHold> = new Map<
      string,
      OnCallRulePagingHold
    >();

    const heldPolicies: unknown = value["holds"];

    if (
      heldPolicies &&
      typeof heldPolicies === "object" &&
      !Array.isArray(heldPolicies)
    ) {
      for (const [policyId, hold] of Object.entries(heldPolicies)) {
        const read: OnCallRulePagingHold | null = this.readHold(hold);

        if (read) {
          holds.set(policyId, read);
        }
      }
    }

    return {
      addedPolicyIds: this.readIds(value["addedPolicyIds"]),
      observerPolicyIds: this.readIds(value["observerPolicyIds"]),
      holds: holds,
    };
  }

  private static readIds(value: unknown): Array<string> {
    if (!Array.isArray(value)) {
      return [];
    }

    return value.filter((id: unknown): id is string => {
      return typeof id === "string" && Boolean(id);
    });
  }

  private static readHold(value: unknown): OnCallRulePagingHold | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const hold: JSONObject = value as JSONObject;
    const pagingStartsAt: Date = new Date(String(hold["pagingStartsAt"]));
    const waitingStatusMessage: unknown = hold["waitingStatusMessage"];

    if (
      typeof hold["pagingStartsAt"] !== "string" ||
      isNaN(pagingStartsAt.getTime()) ||
      typeof waitingStatusMessage !== "string"
    ) {
      return null;
    }

    return {
      pagingStartsAt: pagingStartsAt,
      waitingStatusMessage: waitingStatusMessage,
      ...(hold["isAiHold"] === true ? { isAiHold: true } : {}),
    };
  }
}
