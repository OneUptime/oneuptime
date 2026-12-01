import { QueueJob } from "./Queue";
import { DelayedError, UnrecoverableError } from "bullmq";

/*
 * The two outcomes of a queue job that are neither "done" nor "failed, try
 * again", for job handlers outside Common (which does not depend on BullMQ
 * directly): handing a job back to its queue, and failing it for good.
 */
export default class QueueJobOutcome {
  /*
   * Puts a running job back in its queue, due in `delayInMs`, without using
   * one of its attempts, and returns BullMQ's DelayedError for the handler
   * to throw: the worker then leaves the job where it was put
   * (QueueWorker.isMovedBackToQueue). `token` is the lock the worker holds
   * on the job.
   */
  public static async handBack(input: {
    job: QueueJob;
    token: string;
    delayInMs: number;
    now?: number | undefined;
  }): Promise<Error> {
    const now: number = input.now ?? Date.now();

    await input.job.moveToDelayed(
      now + Math.max(0, input.delayInMs),
      input.token,
    );

    return new DelayedError();
  }

  // An error that fails its job for good: BullMQ does not try it again.
  public static failForGood(message: string): Error {
    return new UnrecoverableError(message);
  }

  // Whether `err` fails its job for good (BullMQ's UnrecoverableError).
  public static isFailedForGood(err: unknown): boolean {
    return (
      err instanceof UnrecoverableError ||
      (err as { name?: unknown } | null)?.name === "UnrecoverableError"
    );
  }
}
