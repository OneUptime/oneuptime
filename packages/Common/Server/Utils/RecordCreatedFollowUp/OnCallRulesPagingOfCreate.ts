import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import logger from "../Logger";
import { OnCallRulesPaging } from "../OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../OnCall/OnCallRulePagingHold";
import CreatedFollowUpSteps from "./CreatedFollowUpSteps";
import PagingLeftToJob from "./PagingLeftToJob";
import { RecordCreatedFollowUpHandle } from "./RecordCreatedFollowUp";

/*
 * WHAT A NEW RECORD'S ON-CALL RULES PAGED, WORKED OUT ONCE FOR ITS CREATE
 * (#13626).
 *
 * A new incident's, alert's or episode's on-call rules run among its first
 * steps, right before its pages. They add the responder policies they match
 * to the record, saved on it, write their "On-Call Rule Executed" entry, and
 * hand its fan-out what they page (OnCallRulesPaging): the policies they
 * added, those they page as observers, and the holds of those that may not
 * page yet - a working-hours rule matched outside its hours, or OneUptime AI
 * looking first.
 *
 * Its follow-up job takes the first steps over when the server that made the
 * record stops before they are done (RecordCreatedFollowUp), and it worked
 * the rules out again. By then the policies they added are on the record,
 * and the rules hold only a policy they add: one held on the first run paged
 * right away, a person paged at night by a rule that pages only in working
 * hours. And they matched their observers again, so their entry - and the
 * one saying why OneUptime AI did not hold a page - was written twice.
 *
 * So the rules' paging is worked out once:
 *   - Where the record was made, it is told to the job with its first steps'
 *     progress as soon as the rules have run (tellJob), never waited for: no
 *     page waits on Valkey.
 *   - A take-over pages with it (getForTakeOver), as a job pages with the
 *     paging left to it (PagingLeftToJob, #13595). It puts the policies the
 *     rules added back on the record it read, in memory, as the rules would
 *     have put them: one whose save failed is still paged, as it would have
 *     been where the record was made.
 *   - Only when nothing was told - the server stopped before its rules ran,
 *     or the progress never reached Valkey - does a take-over work the rules
 *     out. It keeps what they paged at once, so a later run of the job, after
 *     one that failed or stopped, does not work them out a second time.
 *
 * A paging of nothing is neither told nor kept: rules that page nothing add
 * nothing, and write nothing, that working them out again could repeat.
 */

// The value of the job's progress the paging is kept under.
export const ON_CALL_RULES_PAGING_VALUE: string = "on-call rules paging";

// A record whose on-call policies its fan-out pages: what the rules added goes on it.
export interface RecordWithOnCallPolicies {
  onCallDutyPolicies?: Array<OnCallDutyPolicy> | undefined;
}

export default class OnCallRulesPagingOfCreate {
  /*
   * Where the record was made, as soon as its on-call rules have run: tells
   * its follow-up job what they paged, with its first steps' progress
   * (saveFirstStepsProgress), for a job that takes the first steps over.
   * Never waited for, and never throws. Without a job, nothing is told.
   */
  public static tellJob(data: {
    followUp: RecordCreatedFollowUpHandle;
    paging: OnCallRulesPaging;
  }): void {
    // On the way to the record's pages: nothing here may stop them.
    try {
      const paging: OnCallRulesPaging = this.whole(data.paging);

      if (!this.pagesAnything(paging)) {
        return;
      }

      void data.followUp
        .saveFirstStepsProgress({
          done: [],
          values: {
            [ON_CALL_RULES_PAGING_VALUE]: PagingLeftToJob.toJSON(paging),
          },
        })
        .catch((err: unknown): void => {
          this.logNotTold(err);
        });
    } catch (err) {
      this.logNotTold(err);
    }
  }

  /*
   * What a take-over pages with: what the record's on-call rules paged where
   * it was made, or in an earlier run of this job, as the job's progress
   * keeps it - the policies they added put back on `record`. When nothing is
   * kept, `workOut` runs the rules now, and what they page is kept at once
   * for a later run of the job. Throws only as `workOut` does.
   */
  public static async getForTakeOver(data: {
    steps: CreatedFollowUpSteps;
    record: RecordWithOnCallPolicies;
    workOut: () => Promise<OnCallRulesPaging>;
  }): Promise<OnCallRulesPaging> {
    const kept: JSONValue | undefined = data.steps.get(
      ON_CALL_RULES_PAGING_VALUE,
    );

    if (kept && typeof kept === "object" && !Array.isArray(kept)) {
      const paging: OnCallRulesPaging = PagingLeftToJob.fromJSON(
        kept as JSONObject,
      );

      this.addPolicies(data.record, paging.addedPolicyIds);

      return paging;
    }

    const paging: OnCallRulesPaging = this.whole(await data.workOut());

    if (this.pagesAnything(paging)) {
      await data.steps.keep(
        ON_CALL_RULES_PAGING_VALUE,
        PagingLeftToJob.toJSON(paging),
      );
    }

    return paging;
  }

  // Whether the rules page anything: a policy they added, or observers.
  private static pagesAnything(paging: OnCallRulesPaging): boolean {
    return (
      paging.addedPolicyIds.length > 0 ||
      paging.observerPolicyIds.length > 0 ||
      paging.holds.size > 0
    );
  }

  // The paging with each of its parts, an empty one for a part it lacks.
  private static whole(
    paging: Partial<OnCallRulesPaging> | null | undefined,
  ): OnCallRulesPaging {
    return {
      addedPolicyIds: paging?.addedPolicyIds || [],
      observerPolicyIds: paging?.observerPolicyIds || [],
      holds: paging?.holds || new Map<string, OnCallRulePagingHold>(),
    };
  }

  private static logNotTold(err: unknown): void {
    logger.debug(
      `Could not tell a new record's follow-up job what its on-call rules paged. A job that takes its steps over works them out again: ${err}`,
    );
  }

  /*
   * The policies the rules added, on the record as they put them there
   * themselves: in memory, after those it lists, each once.
   */
  private static addPolicies(
    record: RecordWithOnCallPolicies,
    policyIds: Array<string>,
  ): void {
    const policies: Array<OnCallDutyPolicy> = [
      ...(record.onCallDutyPolicies || []),
    ];
    const listed: Set<string> = new Set<string>(
      policies.map((policy: OnCallDutyPolicy): string => {
        return (policy.id?.toString() || policy._id?.toString() || "")
          .toLowerCase()
          .trim();
      }),
    );

    for (const policyId of policyIds) {
      const id: string = policyId.toLowerCase().trim();

      if (!id || listed.has(id)) {
        continue;
      }

      const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
      policy._id = policyId;
      policies.push(policy);
      listed.add(id);
    }

    record.onCallDutyPolicies = policies;
  }
}
