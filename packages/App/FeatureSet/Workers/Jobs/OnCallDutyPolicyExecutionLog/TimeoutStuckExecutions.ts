import ObjectID from "Common/Types/ObjectID";
import RunCron from "../../Utils/Cron";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OnCallDutyPolicyStatus from "Common/Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import OnCallDutyPolicyExecutionLogService from "Common/Server/Services/OnCallDutyPolicyExecutionLogService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import {
  ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE,
  ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE,
  isOnCallDirectPage,
} from "Common/Types/OnCallDutyPolicy/OnCallDirectPage";
import { isOnCallTestPage } from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import OnCallAcknowledgementTimeout from "Common/Server/Utils/OnCall/OnCallAcknowledgementTimeout";
import OnCallPageAgainClaimsInFlight, {
  OnCallPageAgainClaim,
} from "Common/Server/Utils/OnCall/OnCallPageAgainClaimsInFlight";
import OnCallRunStartedFeedPending, {
  OnCallRunStartedFeedKind,
} from "Common/Server/Utils/OnCall/OnCallRunStartedFeedPending";
import {
  ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
  ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
} from "Common/Types/OnCallDutyPolicy/OnCallRunStart";

const BATCH_SIZE: number = 500;

/*
 * What a run that cannot be handed over ends with, as it always did: kept
 * with the lines a run starts with (OnCallRunStart), where the on-call logs
 * read them back to word them in the reader's language (#8434).
 */
export {
  ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
  ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
};

/**
 * Runs move from Scheduled to Started to Executing in seconds. One still
 * Scheduled or Started after 5 minutes did not finish starting.
 */

RunCron(
  "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions",
  {
    schedule: IsDevelopment ? EVERY_MINUTE : EVERY_MINUTE,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    // get all pending on-call executions in bounded keyset pages.
    const fiveMinsAgo: Date = OneUptimeDate.getSomeMinutesAgo(5);

    let pagesAgainInFlight: Map<string, OnCallPageAgainClaim> | null = null;
    const getPagesAgainInFlight: () => Promise<
      Map<string, OnCallPageAgainClaim>
    > = async (): Promise<Map<string, OnCallPageAgainClaim>> => {
      if (!pagesAgainInFlight) {
        pagesAgainInFlight = await OnCallPageAgainClaimsInFlight.readAll();
      }
      return pagesAgainInFlight;
    };

    /*
     * A log sits in "Started" only for the brief moment between creation and the
     * first rule beginning to execute. If it is still "Started" after 5 minutes
     * it is genuinely stuck.
     *
     * We deliberately DO NOT time out "Executing" logs on wall-clock alone.
     */
    let startedAfterId: string | null = null;

    while (!deadline.hasPassed()) {
      const startedExecutions: Array<OnCallDutyPolicyExecutionLog> =
        await OnCallDutyPolicyExecutionLogService.findAllBy({
          query: {
            status: OnCallDutyPolicyStatus.Started,
            createdAt: QueryHelper.lessThan(fiveMinsAgo),
            ...(startedAfterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(startedAfterId)) }
              : {}),
          },
          select: {
            _id: true,
            createdAt: true,
            // Whether it is a policy's run or a direct page, for what it is told.
            onCallDutyPolicyId: true,
            pagingStartsAt: true,
            // Whether it is a test page, which is not handed over.
            userNotificationEventType: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (startedExecutions.length === 0) {
        break;
      }

      /*
       * A run that waited to page (OnCallDutyPolicyRunWait) is stuck only five
       * minutes after its pagingStartsAt, not at once.
       */
      const stuckExecutions: Array<OnCallDutyPolicyExecutionLog> =
        startedExecutions.filter(
          (executionLog: OnCallDutyPolicyExecutionLog): boolean => {
            return isStartedLongerThan(executionLog, fiveMinsAgo);
          },
        );

      if (stuckExecutions.length > 0) {
        const claims: Map<string, OnCallPageAgainClaim> =
          await getPagesAgainInFlight();

        for (const executionLog of stuckExecutions) {
          if (deadline.hasPassed()) {
            break;
          }

          await settleStuckRun({
            run: executionLog,
            status: OnCallDutyPolicyStatus.Started,
            statusMessage: isOnCallDirectPage(executionLog)
              ? ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE
              : ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
            pagesAgainInFlight: claims,
          });
        }
      }

      const lastId: string | undefined =
        startedExecutions[startedExecutions.length - 1]?.id?.toString() ||
        startedExecutions[startedExecutions.length - 1]?._id?.toString();

      if (startedExecutions.length < BATCH_SIZE || !lastId) {
        break;
      }

      startedAfterId = lastId;
    }

    /*
     * A log stuck in "Scheduled" past 5 minutes failed during its create hook
     * before flipping to Started (audit F14).
     */
    let scheduledAfterId: string | null = null;

    while (!deadline.hasPassed()) {
      const scheduledStuckExecutions: Array<OnCallDutyPolicyExecutionLog> =
        await OnCallDutyPolicyExecutionLogService.findAllBy({
          query: {
            status: OnCallDutyPolicyStatus.Scheduled,
            createdAt: QueryHelper.lessThan(fiveMinsAgo),
            ...(scheduledAfterId
              ? { _id: QueryHelper.greaterThan(new ObjectID(scheduledAfterId)) }
              : {}),
          },
          select: {
            _id: true,
            createdAt: true,
            onCallDutyPolicyId: true,
            userNotificationEventType: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: BATCH_SIZE,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (scheduledStuckExecutions.length === 0) {
        break;
      }

      const claims: Map<string, OnCallPageAgainClaim> =
        await getPagesAgainInFlight();

      for (const executionLog of scheduledStuckExecutions) {
        if (deadline.hasPassed()) {
          break;
        }

        await settleStuckRun({
          run: executionLog,
          status: OnCallDutyPolicyStatus.Scheduled,
          statusMessage: isOnCallDirectPage(executionLog)
            ? ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE
            : ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
          pagesAgainInFlight: claims,
        });
      }

      const lastId: string | undefined =
        scheduledStuckExecutions[
          scheduledStuckExecutions.length - 1
        ]?.id?.toString() ||
        scheduledStuckExecutions[
          scheduledStuckExecutions.length - 1
        ]?._id?.toString();

      if (scheduledStuckExecutions.length < BATCH_SIZE || !lastId) {
        break;
      }

      scheduledAfterId = lastId;
    }
  },
);

/*
 * Keeps the start of a stuck page again whose process stopped before it
 * kept it (issue #8549), from its page again in flight, before it is
 * handed over: its escalation then starts it from the rule it starts at,
 * the person who acknowledged first - not from the policy's first level.
 * Only the run's own start is written; the page again in flight is left
 * to the page-again tick, which forgets it. One that cannot be kept is
 * handed over all the same, as any stuck run is.
 */
async function keepPageAgainStart(data: {
  run: OnCallDutyPolicyExecutionLog;
  pageAgain: OnCallPageAgainClaim;
}): Promise<void> {
  try {
    const isKept: boolean =
      await OnCallDutyPolicyExecutionLogService.keepPageAgainStartIfMissing({
        runId: data.run.id!,
        startAtRuleId: data.pageAgain.startAtRuleId,
        acknowledgedByUserId: data.pageAgain.acknowledgedByUserId,
        minutes: data.pageAgain.minutes,
        dueAt: data.pageAgain.dueAt,
      });

    if (isKept) {
      logger.warn(
        `On-call execution log ${data.run.id?.toString()}: its page again's process stopped before it kept its start; kept now, before it is handed over.`,
      );
    }
  } catch (err) {
    logger.error(
      `Could not keep the start of the page again of on-call execution log ${data.run.id?.toString()}; handed over from its policy's first level.`,
    );
    logger.error(err as Error);
  }
}

/*
 * A run that did not finish starting (issue #8405).
 *
 * A policy's run is handed to its escalation (Executing): its start was
 * cut short - the process stopped as it started, a database error the
 * create hook could not hand over - and it used to be ended in Error here,
 * having paged nobody, with none of its later rules paged either. Its
 * escalation pages what the start did not: from its first rule at once,
 * due when its page was, when no rule was recorded on it, or on from the
 * rule recorded, the way every run moves on (OnCallEscalationAdvance) -
 * claimed, so nobody is paged twice. The worker checks first that its
 * record still needs somebody, and ends a run that keeps failing, saying
 * why (OnCallPolicyRunRetry).
 *
 * A direct page has no escalation to hand it to, and a test page of a
 * policy's first level must not walk on to its later levels: each is
 * ended in Error, as it always was. So is a run that cannot be handed
 * over: one that moved on since it was read is left as it is.
 */
async function settleStuckRun(data: {
  run: OnCallDutyPolicyExecutionLog;
  status: OnCallDutyPolicyStatus;
  statusMessage: string;
  // Every page again in flight: one of them may be this run's, whose start was never kept (issues #8549, #8590).
  pagesAgainInFlight: Map<string, OnCallPageAgainClaim>;
}): Promise<void> {
  const run: OnCallDutyPolicyExecutionLog = data.run;

  if (!isOnCallDirectPage(run) && !isOnCallTestPage(run)) {
    const pageAgain: OnCallPageAgainClaim | null =
      data.pagesAgainInFlight.size > 0
        ? await OnCallAcknowledgementTimeout.findPageAgainInFlightOfRun({
            runId: run.id!,
            pagesAgainInFlight: data.pagesAgainInFlight,
          })
        : null;

    if (pageAgain) {
      await keepPageAgainStart({ run: run, pageAgain: pageAgain });
    }

    const handedOver: boolean =
      await OnCallDutyPolicyExecutionLogService.handStartedRunToEscalation({
        executionLogId: run.id!,
        dueAt: getPagingDueAt(run),
        fromStatuses: [data.status],
      });

    if (handedOver) {
      logger.warn(
        `On-call execution log ${run.id?.toString()} was still ${data.status} five minutes after it started; handed to its escalation, which pages what its start did not.`,
      );

      /*
       * A run whose start never finished (the server stopped right after its
       * row was written or after claiming it from Waiting) may have missed
       * its "started" entry in its record's feed (#13627). Marking it
       * pending lets ExecutePendingExecutions write the entry once if
       * missing (even if the record is acknowledged before escalation starts
       * Level 1); OnCallEscalationAdvance also checks before Level 1 even
       * without Redis.
       */
      if (!pageAgain) {
        await OnCallRunStartedFeedPending.remember(run.id, {
          kind: OnCallRunStartedFeedKind.Started,
          failedTries: 0,
          since: getPagingDueAt(run),
        });
      }
    }

    return;
  }

  await OnCallDutyPolicyExecutionLogService.updateOneById({
    id: run.id!,
    data: {
      status: OnCallDutyPolicyStatus.Error,
      statusMessage: data.statusMessage,
    },
    props: {
      isRoot: true,
    },
  });
}

// When a stuck run's page was due: when its paging started, or when it was created.
function getPagingDueAt(run: OnCallDutyPolicyExecutionLog): Date {
  const pagingStartsAt: Date | null = run.pagingStartsAt
    ? OneUptimeDate.fromString(run.pagingStartsAt)
    : null;

  if (pagingStartsAt && !isNaN(pagingStartsAt.getTime())) {
    return pagingStartsAt;
  }

  return run.createdAt
    ? OneUptimeDate.fromString(run.createdAt)
    : OneUptimeDate.getCurrentDate();
}

/*
 * Whether a run in Started began starting before `before`: when it was
 * created, or - for a run that waited to page - when its paging started.
 */
function isStartedLongerThan(
  executionLog: OnCallDutyPolicyExecutionLog,
  before: Date,
): boolean {
  if (!executionLog.pagingStartsAt) {
    return true;
  }

  const pagingStartedAt: Date = OneUptimeDate.fromString(
    executionLog.pagingStartsAt,
  );

  if (isNaN(pagingStartedAt.getTime())) {
    return true;
  }

  return OneUptimeDate.isBefore(pagingStartedAt, before);
}
