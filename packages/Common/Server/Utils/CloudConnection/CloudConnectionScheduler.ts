import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import {
  CloudConnectionDefinition,
  getCloudConnectionDefinition,
  getCloudConnectionReadIntervalInMinutes,
  READ_INTERVAL_FIELD_KEY,
} from "../../../Types/CloudConnection/CloudConnectionCatalog";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import CloudConnectionService from "../../Services/CloudConnectionService";
import DueConnectionReads, {
  DueConnectionReadKind,
  DueConnectionReadsTick,
} from "../ConnectionReads/DueConnectionReads";
import JobDeadline from "../JobDeadline";

/*
 * WHEN EACH CLOUD CONNECTION IS READ.
 *
 * A Workers cron claims, every minute, the enabled connections whose next
 * read is due (nextPullAt in the past, or never set - a new connection, or
 * one whose settings just changed) - each one's nextPullAt moved one of its
 * intervals on - and queues one job per connection (DueConnectionReads:
 * as many as are due, a batch to a statement, while the workers keep up).
 * The job id carries the connection and the minute, and the queue keeps at
 * most one job per connection waiting or running (deduplication), so two
 * ticks, two worker processes or a "Read now" never read one connection
 * twice at once.
 *
 * The job's payload is the connection's id and nothing else: settings and
 * credentials are read by the job itself, never put on the queue.
 */

export const CLOUD_CONNECTION_PULL_JOB: string = "CloudConnection:Read";
/*
 * Within AWS's default interval, so a read is over before the next is due.
 * Its metrics take six minutes at most (CLOUD_READ_MAX_DURATION_MS); its
 * slower lanes - the inventory, the changes, the health events, the billing
 * - get what is left of this, and wait for the next read when too little is
 * (CloudConnectionLanes).
 */
export const CLOUD_CONNECTION_PULL_JOB_TIMEOUT_MS: number = 9 * 60 * 1000;

export default class CloudConnectionScheduler {
  public static jobIdOf(connectionId: ObjectID, now: Date): string {
    return `cloud-connection-read-${connectionId.toString()}-${Math.floor(
      now.getTime() / 60000,
    )}`;
  }

  // The queue job that reads one connection. Its payload is the id only.
  public static jobOf(connectionId: ObjectID, now: Date): QueueBulkJobInput {
    return {
      jobId: CloudConnectionScheduler.jobIdOf(connectionId, now),
      jobName: CLOUD_CONNECTION_PULL_JOB,
      data: { connectionId: connectionId.toString() },
      options: {
        attempts: 1,
        deduplication: {
          id: `cloud-connection-read-${connectionId.toString()}`,
        },
      },
    };
  }

  // Queue a read of one connection now ("Read now").
  public static async enqueue(
    connectionId: ObjectID,
    now: Date,
  ): Promise<void> {
    const job: QueueBulkJobInput = CloudConnectionScheduler.jobOf(
      connectionId,
      now,
    );

    await Queue.addJob(
      QueueName.Worker,
      job.jobId,
      job.jobName,
      job.data,
      /*
       * This minute's read may be stored still, done or failed: "Read now"
       * replaces it, so the connection is read again.
       */
      { ...job.options, replaceExisting: true },
    );
  }

  // The minutes between two reads of a connection.
  public static intervalOf(connection: CloudConnection): number {
    const definition: CloudConnectionDefinition | undefined =
      getCloudConnectionDefinition(connection.provider);

    if (!definition) {
      return 15;
    }

    return getCloudConnectionReadIntervalInMinutes(
      definition,
      connection.config?.[READ_INTERVAL_FIELD_KEY],
    );
  }

  // Claims and queues every due connection the workers can take. Returns how many it queued.
  public static async enqueueDueConnections(
    now: Date = new Date(),
    deadline?: JobDeadline | undefined,
  ): Promise<number> {
    const tick: DueConnectionReadsTick<CloudConnection> =
      await DueConnectionReads.claimAndQueue<CloudConnection>({
        kind: DueConnectionReadKind.Cloud,
        label: "Cloud connections",
        service: CloudConnectionService,
        // The settings, for the interval - never the credentials or the pull state.
        select: { provider: true, config: true },
        intervalInMinutesOf: CloudConnectionScheduler.intervalOf,
        jobOf: CloudConnectionScheduler.jobOf,
        now,
        deadline,
      });

    if (tick.error) {
      throw tick.error;
    }

    return tick.queued;
  }
}
