import type { JobsOptions } from "bullmq";

/*
 * ONE RUN OF A RUNBOOK EXECUTION AT A TIME (#12161).
 *
 * A run no longer holds its queue job while a step waits on a Runner: it
 * parks, and is queued again when the Runner's result comes in
 * (RunnerJobService.submitResult) or when the step is next due a look (its
 * claim window, its Runner's lease, its whole window). So an execution is
 * queued from several places, and two of its runs at once would each go on
 * to the next step. Every job of an execution carries the execution as its
 * deduplication id:
 *
 *   - while one of its jobs runs, one more queued is kept and starts when
 *     the running one ends (keepLastIfActive), never beside it - the last
 *     one queued meanwhile;
 *   - one queued while its next look waits (a delayed job) takes that one's
 *     place (replace): a result does not wait for the look;
 *   - one queued while one already waits to start adds nothing: that one
 *     reads the execution as it is when it starts.
 */

export const RUNBOOK_EXECUTION_JOB_NAME: string = "RunbookExecution";

export function getRunbookExecutionDeduplicationId(
  runbookExecutionId: string,
): string {
  return `runbook-execution-${runbookExecutionId}`;
}

export function getRunbookExecutionJobOptions(data: {
  runbookExecutionId: string;
  // From now: a step's next look at its Runner job. None to start now.
  delayInMs?: number | undefined;
}): JobsOptions {
  const options: JobsOptions = {
    removeOnComplete: { age: 60 * 60 * 24, count: 500 },
    removeOnFail: { age: 60 * 60 * 24 * 7, count: 200 },
    attempts: 1,
    deduplication: {
      id: getRunbookExecutionDeduplicationId(data.runbookExecutionId),
      keepLastIfActive: true,
      replace: true,
    },
  };

  if (data.delayInMs && data.delayInMs > 0) {
    options.delay = Math.ceil(data.delayInMs);
  }

  return options;
}
