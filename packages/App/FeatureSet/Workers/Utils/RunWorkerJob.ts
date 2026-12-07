import JobDictionary, { WorkerJobFunction } from "./JobDictionary";
import UnknownWorkerJob from "./UnknownWorkerJob";
import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import QueueJobContext from "Common/Server/Utils/QueueJobContext";
import logger from "Common/Server/Utils/Logger";

export default async function runWorkerJob(
  job: QueueJob,
  token?: string,
  queueName: QueueName = QueueName.Worker,
): Promise<void> {
  // Queued or scheduled by a server running another release (#5546).
  if (!JobDictionary.has(job.name)) {
    await UnknownWorkerJob.handle(job, token, queueName);
    return;
  }

  const handler: WorkerJobFunction = JobDictionary.getJobFunction(job.name);

  try {
    await QueueJobContext.runIfAbsent(
      {
        queueName,
        job,
      },
      async (): Promise<void> => {
        await QueueWorker.runJobWithTimeout(
          JobDictionary.getTimeoutInMs(job.name),
          // The job hears its time limit run out, and stops (JobDeadline).
          async (deadline: JobDeadline): Promise<void> => {
            await handler(job, deadline);
          },
        );
      },
    );
  } finally {
    if (
      JobDictionary.isDispatched(job.name) &&
      UnknownWorkerJob.isScheduledRun(job)
    ) {
      await retireScheduleOfDispatchedJob(job.name, queueName);
    }
  }
}

/*
 * A scheduled run of a job that has no schedule of its own any more - a
 * dispatcher runs it when it has work (CronOptions.dispatchedBy, #12153) -
 * comes from the schedule an earlier release registered for it. The run
 * runs: it takes the job's lock, as a run the dispatcher queued does, so
 * the two never overlap. While a server of that release is still up - a
 * rolling upgrade - it claims the schedule, which stays: the job runs on
 * its old schedule as well until that server stops. Once no running server
 * claims it, it is retired (Queue's schedule claims) and stops firing.
 * Never throws: a schedule left in place is asked about again at its next
 * run.
 */
async function retireScheduleOfDispatchedJob(
  jobName: string,
  queueName: QueueName,
): Promise<void> {
  try {
    const retirement: { claimedBy: string | null; removedCount: number } =
      await Queue.retireUnclaimedSchedule(queueName, jobName);

    if (retirement.removedCount > 0) {
      logger.info(
        `Removed the schedule of "${jobName}" that an earlier release registered: the job runs when it has work now, queued by its dispatcher, and no running server schedules it any more.`,
        { service: "workers" },
      );
    }
  } catch (err) {
    logger.error(
      `Could not check whether a running server still schedules "${jobName}", which runs when it has work now; its next scheduled run asks again.`,
      { service: "workers" },
    );
    logger.error(err, { service: "workers" });
  }
}
