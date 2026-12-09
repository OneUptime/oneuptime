/*
 * THE QUEUE JOBS THIS PROCESS IS RUNNING (#12921).
 *
 * On shutdown a queue's worker finishes the jobs it runs (QueueWorker's
 * Workers-tier handler). When the shutdown stops waiting for it, these are
 * the jobs left behind: BullMQ runs each again, or fails it as stalled, only
 * once its lock runs out, minutes later. The shutdown's last line names them
 * (GracefulShutdown's describeUnfinished), so the person reading the log
 * knows which work to look at.
 */

export interface RunningQueueJob {
  queueName: string;
  jobName: string;
  jobId: string;
  startedAt: number;
}

// The most jobs of one queue the line names one by one.
const MAX_JOBS_NAMED: number = 5;

export default class QueueJobsRunning {
  private static running: Set<RunningQueueJob> = new Set<RunningQueueJob>();

  public static started(data: {
    queueName: string;
    jobName?: string | undefined;
    jobId?: string | number | undefined;
  }): RunningQueueJob {
    const job: RunningQueueJob = {
      queueName: data.queueName,
      jobName: data.jobName || "unknown",
      jobId: data.jobId === undefined ? "unknown" : String(data.jobId),
      startedAt: Date.now(),
    };

    this.running.add(job);

    return job;
  }

  public static finished(job: RunningQueueJob): void {
    this.running.delete(job);
  }

  public static of(queueName: string): Array<RunningQueueJob> {
    return [...this.running]
      .filter((job: RunningQueueJob) => {
        return job.queueName === queueName;
      })
      .sort((a: RunningQueueJob, b: RunningQueueJob) => {
        return a.startedAt - b.startedAt;
      });
  }

  /*
   * One entry a job, the longest-running first: "Workflow/run-workflow
   * (job 7f3c2a1b, 61 s in)". Past MAX_JOBS_NAMED, one more entry says how
   * many more.
   */
  public static describe(
    queueName: string,
    now: number = Date.now(),
  ): Array<string> {
    const jobs: Array<RunningQueueJob> = this.of(queueName);

    const named: Array<string> = jobs
      .slice(0, MAX_JOBS_NAMED)
      .map((job: RunningQueueJob) => {
        const seconds: number = Math.max(
          0,
          Math.round((now - job.startedAt) / 1000),
        );

        return `${job.queueName}/${job.jobName} (job ${job.jobId}, ${seconds} s in)`;
      });

    if (jobs.length > MAX_JOBS_NAMED) {
      named.push(`${jobs.length - MAX_JOBS_NAMED} more job(s)`);
    }

    return named;
  }

  public static reset(): void {
    this.running.clear();
  }
}
