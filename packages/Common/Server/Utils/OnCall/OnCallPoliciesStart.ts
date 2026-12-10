import OnCallDutyPolicyExecutionLog from "../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import OnCallDutyPolicyStatus from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import OnCallDutyPolicyExecutionLogService from "../../Services/OnCallDutyPolicyExecutionLogService";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * WHETHER A NEW INCIDENT'S OR ALERT'S ON-CALL POLICIES WERE STARTED BEFORE,
 * SO THAT NONE OF THEM RUNS TWICE FOR IT (#12323). A new incident or alert
 * episode's too (#12531).
 *
 * A record's create pages its on-call policies once, in its create's steps.
 * Those steps can run again for the same record. The follow-up job
 * (RecordCreatedFollowUp) runs them when the server that created the record
 * stopped before it got that far, and runs them again when its own run
 * stops part-way. So before anything is paged, the steps claim the record's
 * onCallPoliciesStartedAt, in one write that sets it only while it is
 * empty:
 *
 *   - The run that sets it pages every policy, as a create always has.
 *   - A run that finds it set comes after one that started paging and may
 *     have stopped before every policy ran. It pages only the policies that
 *     no execution log for the record names yet. A policy that ran is never
 *     run again, and one that the earlier run never reached still runs.
 *
 * When the mark cannot be written, because the database failed, the run
 * pages as if it had written it: a page is never skipped for want of the
 * mark. When the mark is set but the execution logs cannot be read, the
 * run throws instead of guessing. The follow-up job then runs again later.
 * The server that created the record finds the mark set only when the job
 * has already taken over from it.
 */

export interface OnCallPoliciesStarted {
  // An earlier run of the record's create steps started its policies.
  startedBefore: boolean;
  // Lowercase ids of the policies an execution log for the record names.
  policiesRun: Set<string>;
}

// The record, by the execution log column that names it.
export type OnCallPoliciesStartRecord =
  | { triggeredByIncidentId: ObjectID }
  | { triggeredByAlertId: ObjectID }
  | { triggeredByIncidentEpisodeId: ObjectID }
  | { triggeredByAlertEpisodeId: ObjectID };

export default class OnCallPoliciesStart {
  /*
   * Claims the start of the record's on-call policies with `claim`, the
   * record service's write that sets onCallPoliciesStartedAt only while it
   * is empty. It is true when this call set it.
   */
  @CaptureSpan()
  public static async claim(data: {
    claim: () => Promise<boolean>;
    record: OnCallPoliciesStartRecord;
    logAttributes: LogAttributes;
  }): Promise<OnCallPoliciesStarted> {
    try {
      if (await data.claim()) {
        return this.firstStart();
      }
    } catch (err) {
      logger.warn(
        `Could not mark that a new record's on-call policies started. They are paged anyway, as if the mark had been written: ${err}`,
        data.logAttributes,
      );

      return this.firstStart();
    }

    const policiesRun: Set<string> = await this.getPoliciesRun(data.record);

    logger.info(
      `A new record's on-call policies were started by an earlier run of its create's steps. ${policiesRun.size} of them ran already, and only the others are paged now.`,
      data.logAttributes,
    );

    return { startedBefore: true, policiesRun: policiesRun };
  }

  // Whether the policy is one that ran for the record already.
  public static hasRun(
    started: OnCallPoliciesStarted,
    policyId: ObjectID | string,
  ): boolean {
    return started.policiesRun.has(policyId.toString().toLowerCase());
  }

  private static firstStart(): OnCallPoliciesStarted {
    return { startedBefore: false, policiesRun: new Set<string>() };
  }

  // The policies an execution log for the record names. Throws on a failed read.
  private static async getPoliciesRun(
    record: OnCallPoliciesStartRecord,
  ): Promise<Set<string>> {
    const logs: Array<OnCallDutyPolicyExecutionLog> =
      await OnCallDutyPolicyExecutionLogService.findBy({
        query: { ...record },
        select: {
          _id: true,
          onCallDutyPolicyId: true,
          status: true,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

    /*
     * A waiting run whose creating server stopped right after inserting it
     * never wrote its "is not paging yet" entry, and TimeoutStuckExecutions
     * does not sweep Waiting runs (#13627). Ensure its waiting entry is in
     * the record's feed now; never throws so other policies still page.
     */
    for (const log of logs) {
      if (log.id && log.status === OnCallDutyPolicyStatus.Waiting) {
        await OnCallDutyPolicyExecutionLogService.recoverWaitingFeedEntry(
          log.id,
        );
      }
    }

    return new Set<string>(
      logs
        .map((log: OnCallDutyPolicyExecutionLog): string => {
          return log.onCallDutyPolicyId?.toString().toLowerCase() || "";
        })
        .filter((policyId: string): boolean => {
          return Boolean(policyId);
        }),
    );
  }
}
