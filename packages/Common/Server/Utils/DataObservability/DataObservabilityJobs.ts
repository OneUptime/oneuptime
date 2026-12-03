import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";

/*
 * THE QUEUE JOBS DATA OBSERVABILITY'S WORK IS SPLIT INTO.
 *
 * The Workers run them (Jobs/DataObservability/*). The schedule only claims
 * the stores that are due and queues one job per store, deduplicated by the
 * store, so a large installation spreads its collections over every worker
 * and a slow database never holds the schedule. Collect Now on a store
 * queues the same job. Which services read and write each table is
 * discovered the same way: one job per project. A schedule queues all of
 * its jobs together, a thousand to a round trip to the queue (#12156).
 */

// One store's or project's job, deduplicated by it, keeping the latest asked for.
function jobOf(data: {
  key: string;
  jobName: string;
  payload: Record<string, string>;
}): QueueBulkJobInput {
  return {
    jobId: `${data.key}-${ObjectID.generate().toString()}`,
    jobName: data.jobName,
    data: data.payload,
    options: {
      deduplication: {
        id: data.key,
        keepLastIfActive: true,
      },
      removeWhenDone: true,
    },
  };
}

// Queued together; logged, never thrown, when the queue cannot take them.
async function queueEach(
  jobs: Array<QueueBulkJobInput>,
  description: string,
): Promise<number> {
  if (jobs.length === 0) {
    return 0;
  }

  try {
    await Queue.addJobs(QueueName.Worker, jobs);

    return jobs.length;
  } catch (error) {
    logger.error(`DataObservability: could not queue ${description}:`);
    logger.error(error);
    return 0;
  }
}

export const DATA_OBSERVABILITY_COLLECT_STORE_JOB: string =
  "DataObservability:CollectStore";

export async function queueTableHealthCollection(data: {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}): Promise<void> {
  const key: string = `data-observability-collect-${data.dataStoreId.toString()}`;

  try {
    await Queue.addJob(
      QueueName.Worker,
      `${key}-${ObjectID.generate().toString()}`,
      DATA_OBSERVABILITY_COLLECT_STORE_JOB,
      {
        projectId: data.projectId.toString(),
        dataStoreId: data.dataStoreId.toString(),
      },
      {
        deduplication: {
          id: key,
          keepLastIfActive: true,
        },
        removeWhenDone: true,
      },
    );
  } catch (error) {
    logger.error(
      `DataObservability: could not queue the collection of store ${data.dataStoreId.toString()}:`,
    );
    logger.error(error);
  }
}

// The schedule's: each due store's collection, at once.
export async function queueTableHealthCollectionForEach(
  stores: Array<{ projectId: ObjectID; dataStoreId: ObjectID }>,
): Promise<number> {
  return await queueEach(
    stores.map(
      (store: {
        projectId: ObjectID;
        dataStoreId: ObjectID;
      }): QueueBulkJobInput => {
        return jobOf({
          key: `data-observability-collect-${store.dataStoreId.toString()}`,
          jobName: DATA_OBSERVABILITY_COLLECT_STORE_JOB,
          payload: {
            projectId: store.projectId.toString(),
            dataStoreId: store.dataStoreId.toString(),
          },
        });
      },
    ),
    `the collection of ${stores.length} stores`,
  );
}

export const DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB: string =
  "DataObservability:DiscoverTableUsage";

// One project's table usage, from its spans; deduplicated by the project.
export async function queueTableUsageDiscovery(
  projectId: ObjectID,
): Promise<void> {
  const key: string = `data-observability-usage-${projectId.toString()}`;

  try {
    await Queue.addJob(
      QueueName.Worker,
      `${key}-${ObjectID.generate().toString()}`,
      DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
      { projectId: projectId.toString() },
      {
        deduplication: {
          id: key,
          keepLastIfActive: true,
        },
        removeWhenDone: true,
      },
    );
  } catch (error) {
    logger.error(
      `DataObservability: could not queue the table usage discovery of project ${projectId.toString()}:`,
    );
    logger.error(error);
  }
}

// The schedule's: each project's table usage discovery, at once.
export async function queueTableUsageDiscoveryForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map((projectId: ObjectID): QueueBulkJobInput => {
      return jobOf({
        key: `data-observability-usage-${projectId.toString()}`,
        jobName: DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
        payload: { projectId: projectId.toString() },
      });
    }),
    `the table usage discovery of ${projectIds.length} projects`,
  );
}
