import LlmObservabilityConnection from "../../../Models/DatabaseModels/LlmObservabilityConnection";
import { getLlmConnectionDefinition } from "../../../Types/LlmObservability/LlmConnectionCatalog";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import LlmObservabilityConnectionService from "../../Services/LlmObservabilityConnectionService";
import DueConnectionReads, {
  DueConnectionReadKind,
  DueConnectionReadsTick,
} from "../ConnectionReads/DueConnectionReads";
import JobDeadline from "../JobDeadline";

/*
 * WHEN EACH CONNECTION IS READ.
 *
 * A Workers cron claims, every minute, the enabled connections whose next
 * read is due (nextPullAt in the past, or never set - a new connection, or
 * one whose settings just changed) - each one's nextPullAt moved one
 * interval on - and queues one job per connection (DueConnectionReads: as
 * many as are due, a batch to a statement, while the workers keep up). The
 * job id carries the connection and the minute, and the queue keeps at most
 * one job per connection waiting or running (deduplication), so two ticks,
 * two worker processes or a "Read now" never read one connection twice at
 * once.
 *
 * The job's payload is the connection's id and nothing else: settings and
 * credentials are read by the job itself, never put on the queue.
 */

export const LLM_CONNECTION_PULL_JOB: string =
  "LlmObservability:PullConnection";
export const LLM_CONNECTION_PULL_JOB_TIMEOUT_MS: number = 9 * 60 * 1000;

export default class LlmConnectionScheduler {
  public static jobIdOf(connectionId: ObjectID, now: Date): string {
    return `llm-connection-pull-${connectionId.toString()}-${Math.floor(
      now.getTime() / 60000,
    )}`;
  }

  // The queue job that reads one connection. Its payload is the id only.
  public static jobOf(connectionId: ObjectID, now: Date): QueueBulkJobInput {
    return {
      jobId: LlmConnectionScheduler.jobIdOf(connectionId, now),
      jobName: LLM_CONNECTION_PULL_JOB,
      data: { connectionId: connectionId.toString() },
      options: {
        attempts: 1,
        deduplication: { id: `llm-connection-pull-${connectionId.toString()}` },
      },
    };
  }

  // Queue a read of one connection now ("Read now").
  public static async enqueue(
    connectionId: ObjectID,
    now: Date,
  ): Promise<void> {
    const job: QueueBulkJobInput = LlmConnectionScheduler.jobOf(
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

  // The minutes between two reads of a connection: its provider's.
  public static intervalOf(connection: LlmObservabilityConnection): number {
    return (
      getLlmConnectionDefinition(connection.provider)?.pullIntervalInMinutes ||
      15
    );
  }

  // Claims and queues every due connection the workers can take. Returns how many it queued.
  public static async enqueueDueConnections(
    now: Date = new Date(),
    deadline?: JobDeadline | undefined,
  ): Promise<number> {
    const tick: DueConnectionReadsTick<LlmObservabilityConnection> =
      await DueConnectionReads.claimAndQueue<LlmObservabilityConnection>({
        kind: DueConnectionReadKind.Llm,
        label: "AI connections",
        service: LlmObservabilityConnectionService,
        // Never the settings or the secrets: the job reads those itself.
        select: { provider: true },
        intervalInMinutesOf: LlmConnectionScheduler.intervalOf,
        jobOf: LlmConnectionScheduler.jobOf,
        now,
        deadline,
      });

    if (tick.error) {
      throw tick.error;
    }

    return tick.queued;
  }
}
