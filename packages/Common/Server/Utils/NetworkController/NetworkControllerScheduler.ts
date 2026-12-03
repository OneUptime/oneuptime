import NetworkControllerConnection from "../../../Models/DatabaseModels/NetworkControllerConnection";
import { readNetworkControllerConfig } from "../../../Types/NetworkController/NetworkControllerConnectionSettings";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import NetworkControllerConnectionService from "../../Services/NetworkControllerConnectionService";
import DueConnectionReads, {
  DueConnectionReadKind,
  DueConnectionReadsTick,
} from "../ConnectionReads/DueConnectionReads";
import JobDeadline from "../JobDeadline";

/*
 * WHEN EACH NETWORK CONTROLLER CONNECTION IS READ.
 *
 * A Workers cron claims, every minute, the enabled connections whose next
 * read is due (nextPullAt in the past, or never set - a new connection, or
 * one whose settings just changed) - each one's nextPullAt moved one of its
 * intervals on - and queues one job per connection (DueConnectionReads: as
 * many as are due, a batch to a statement, while the workers keep up). The
 * job id carries the connection and the minute, and the queue keeps at most
 * one job per connection waiting or running (deduplication), so two ticks,
 * two worker processes or a "Read now" never read one organization twice
 * at once - which would spend its API budget twice.
 *
 * The job's payload is the connection's id and nothing else: the key is
 * read by the job itself, never put on the queue.
 */

export const NETWORK_CONTROLLER_READ_JOB: string =
  "NetworkControllerConnection:Read";
export const NETWORK_CONTROLLER_READ_JOB_TIMEOUT_MS: number = 9 * 60 * 1000;

export default class NetworkControllerScheduler {
  public static jobIdOf(connectionId: ObjectID, now: Date): string {
    return `network-controller-read-${connectionId.toString()}-${Math.floor(
      now.getTime() / 60000,
    )}`;
  }

  // The queue job that reads one connection. Its payload is the id only.
  public static jobOf(connectionId: ObjectID, now: Date): QueueBulkJobInput {
    return {
      jobId: NetworkControllerScheduler.jobIdOf(connectionId, now),
      jobName: NETWORK_CONTROLLER_READ_JOB,
      data: { connectionId: connectionId.toString() },
      options: {
        attempts: 1,
        deduplication: {
          id: `network-controller-read-${connectionId.toString()}`,
        },
      },
    };
  }

  // Queue a read of one connection now ("Read now").
  public static async enqueue(
    connectionId: ObjectID,
    now: Date,
  ): Promise<void> {
    const job: QueueBulkJobInput = NetworkControllerScheduler.jobOf(
      connectionId,
      now,
    );

    await Queue.addJob(
      QueueName.Worker,
      job.jobId,
      job.jobName,
      job.data,
      /*
       * This minute's read may be stored still, done or failed: "Read now",
       * or a device added or refreshed, replaces it, so the controller is
       * read again.
       */
      { ...job.options, replaceExisting: true },
    );
  }

  // The minutes between two reads of a connection.
  public static intervalOf(connection: NetworkControllerConnection): number {
    return readNetworkControllerConfig(connection.config).readIntervalInMinutes;
  }

  // Claims and queues every due connection the workers can take. Returns how many it queued.
  public static async enqueueDueConnections(
    now: Date = new Date(),
    deadline?: JobDeadline | undefined,
  ): Promise<number> {
    const tick: DueConnectionReadsTick<NetworkControllerConnection> =
      await DueConnectionReads.claimAndQueue<NetworkControllerConnection>({
        kind: DueConnectionReadKind.NetworkController,
        label: "Network controller connections",
        service: NetworkControllerConnectionService,
        // Never the secrets: the job reads those itself.
        select: { config: true },
        intervalInMinutesOf: NetworkControllerScheduler.intervalOf,
        jobOf: NetworkControllerScheduler.jobOf,
        now,
        deadline,
      });

    if (tick.error) {
      throw tick.error;
    }

    return tick.queued;
  }
}
