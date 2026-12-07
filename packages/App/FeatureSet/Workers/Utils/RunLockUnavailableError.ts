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
 */
export default class RunLockUnavailableError extends Error {
  public constructor(data: {
    jobName: string;
    // The lock, as a sentence names it: "the sweep lock".
    lock: string;
    // Why it could not be taken: what Semaphore.lock threw.
    error: unknown;
  }) {
    super(
      `${data.jobName}: could not take ${data.lock} in Valkey, so this run did none of its work: ${describe(data.error)}`,
    );
    this.name = "RunLockUnavailableError";
  }
}

function describe(error: unknown): string {
  const message: string =
    error instanceof Error ? error.message : String(error ?? "");

  return (message.split("\n")[0] || "").trim() || "an error with no message";
}
