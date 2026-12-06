/*
 * HOW A SCHEDULED JOB'S RUN SAYS IT FAILED, AND GOES ON (#12930).
 *
 * A run that throws ends as a failed queue job: BullMQ keeps it among its
 * queue's failed jobs, oneuptime.cron.run.count records outcome=error, and
 * the job's run record says it failed. A run that must go on past a failure
 * - to its next step, its next project, its next table - cannot throw where
 * the failure happens. It tells its report, and goes on. Once the run
 * function returns, RunCron ends the run as failed, after its own cleanup:
 * the run's lock is released first, and its time limit cleared
 * (buildCronJobFunction).
 *
 * RunCron hands the report to the run function as its second argument:
 *
 *   async (
 *     deadline: JobDeadline = JobDeadline.none(),
 *     report: CronRunReport = new CronRunReport(),
 *   ): Promise<void> => {
 *     try {
 *       await markDisconnected();
 *     } catch (err) {
 *       logger.error(`${JOB_NAME}: marking ... failed: ...`);
 *       report.failed(err);
 *     }
 *     ...
 *   }
 *
 * A run whose whole body fails just throws: it needs no report. A failed run
 * is not run again: the next scheduled run is the retry.
 */

// How much of an error's message a summary of several failures keeps.
const MESSAGE_MAX_LENGTH: number = 500;

function describe(error: unknown): string {
  let message: string = "";

  try {
    message = error instanceof Error ? error.message : String(error);
  } catch {
    message = "";
  }

  const firstLine: string = (message.split("\n")[0] || "").trim();

  if (!firstLine) {
    return error instanceof Error ? error.name : "an error with no message";
  }

  return firstLine.length > MESSAGE_MAX_LENGTH
    ? `${firstLine.substring(0, MESSAGE_MAX_LENGTH)}...`
    : firstLine;
}

function toCount(value: number): number {
  return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
}

export default class CronRunReport {
  private failures: number = 0;
  private firstError: unknown = undefined;
  private partialFailures: Array<string> = [];

  /*
   * A part of the run failed - a step, or all it did - and the run goes on
   * with the rest. When this is the only failure the run reports, the run
   * ends with this very error: its type and its stack are kept.
   */
  public failed(error: unknown): void {
    if (this.failures === 0) {
      this.firstError = error;
    }

    this.failures += 1;
  }

  /*
   * Of the items the run worked on, `failed` failed and `done` were done:
   * "3 of 120 projects failed". Nothing is reported when none failed.
   */
  public partial(data: {
    failed: number;
    done: number;
    // The items, in the plural: "projects", "tables".
    what: string;
    // The first of the items' errors, where the run kept it.
    error?: unknown;
  }): void {
    const failed: number = toCount(data.failed);

    if (failed === 0) {
      return;
    }

    const total: number = failed + toCount(data.done);

    this.partialFailures.push(
      `${failed} of ${total} ${data.what} failed${
        data.error === undefined ? "" : `, the first: ${describe(data.error)}`
      }`,
    );
  }

  public hasFailed(): boolean {
    return this.failures > 0 || this.partialFailures.length > 0;
  }

  // The error the run ends with, or null when nothing failed.
  public getFailure(): Error | null {
    if (!this.hasFailed()) {
      return null;
    }

    if (this.failures === 1 && this.partialFailures.length === 0) {
      return this.firstError instanceof Error
        ? this.firstError
        : new Error(describe(this.firstError));
    }

    const parts: Array<string> = [];

    if (this.failures === 1) {
      parts.push(describe(this.firstError));
    } else if (this.failures > 1) {
      parts.push(
        `${this.failures} parts of the run failed, the first: ${describe(this.firstError)}`,
      );
    }

    parts.push(...this.partialFailures);

    return new Error(parts.join("; "));
  }
}
