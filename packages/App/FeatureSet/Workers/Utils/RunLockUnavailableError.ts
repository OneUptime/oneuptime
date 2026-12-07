/*
 * A RUN THAT COULD NOT TAKE ITS LOCK, FOR ANY REASON BUT ANOTHER RUN
 * HOLDING IT (#13050).
 *
 * Jobs that keep their runs apart with a lock of their own (Semaphore.lock,
 * one try) skip a run that finds the lock held: the run that holds it does
 * the work (SemaphoreLockTimeoutError). A lock that could not be taken for
 * any other reason - Valkey not reached, a command it failed - left the run
 * with nothing done, and the run used to end as one that went fine: the
 * queue counted it completed, oneuptime.cron.run.count a success, and only a
 * log line said otherwise. Such a run throws this now, naming the job and
 * its lock, and RunCron ends it as failed; the next run is the retry.
 *
 * A lock can also keep one item of a run apart - an export, a purchase -
 * and a class a job shares with other callers takes it (#13242). Its error
 * then says what was left undone (`left`), and may leave the job out: the
 * run that counts the item as failed names its job.
 */
export default class RunLockUnavailableError extends Error {
  // Why Valkey could not be asked, in one line: "Redis client is not connected".
  public readonly reason: string;

  public constructor(data: {
    // The job whose run it is; left out by a class other callers share too.
    jobName?: string | undefined;
    // The lock, as a sentence names it: "the sweep lock".
    lock: string;
    /*
     * What was left undone, when the lock is one item's: "it was not sent
     * this run". All of the run's work, when not given.
     */
    left?: string | undefined;
    // Why it could not be taken: what Semaphore.lock threw.
    error: unknown;
  }) {
    const reason: string = describe(data.error);

    super(
      `${data.jobName ? `${data.jobName}: ` : ""}could not take ${data.lock} in Valkey, so ${data.left || "this run did none of its work"}: ${reason}`,
    );
    this.name = "RunLockUnavailableError";
    this.reason = reason;
  }
}

function describe(error: unknown): string {
  const message: string =
    error instanceof Error ? error.message : String(error ?? "");

  return (message.split("\n")[0] || "").trim() || "an error with no message";
}
