import DeviceManagementConnection from "../../../Models/DatabaseModels/DeviceManagementConnection";
import { DeviceManagementConnectionReadOutcome } from "../../../Types/DeviceManagement/DeviceManagementConnectionReading";
import { readDeviceManagementConfig } from "../../../Types/DeviceManagement/DeviceManagementConnectionSettings";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import DeviceManagementConnectionService from "../../Services/DeviceManagementConnectionService";
import DueConnectionReads, {
  DueConnectionReadKind,
  DueConnectionReadsTick,
} from "../ConnectionReads/DueConnectionReads";
import JobDeadline from "../JobDeadline";
import LlmConnectionPullRunner from "../LlmObservability/LlmConnectionPullRunner";
import logger from "../Logger";
import DeviceManagementConnectionReadMetrics, {
  DeviceManagementConnectionReadRecord,
} from "./DeviceManagementConnectionReadMetrics";

/*
 * WHEN EACH DEVICE MANAGEMENT CONNECTION IS READ.
 *
 * Esper has no webhooks, so its fleet is polled. A Workers cron claims,
 * every minute, the enabled connections whose next read is due (nextPullAt
 * in the past, or never set - a new connection, or one whose settings just
 * changed) - each one's nextPullAt moved one of its intervals on - and
 * queues one job per connection (DueConnectionReads: as many as are due, a
 * batch to a statement, while the workers keep up). The job id carries the
 * connection and the minute, and the queue keeps at most one job per
 * connection waiting or running (deduplication), so two ticks, two worker
 * processes or a "Read now" never read one tenant twice at once - which
 * would spend its API budget twice.
 *
 * The job's payload is the connection's id and nothing else: the key is
 * read by the job itself, never put on the queue.
 *
 * Each due connection a tick takes on that was already on its schedule
 * writes its own reading too (#10006) - claimed or not, queued or not: the
 * minutes since its last read that worked, as the read runner writes at
 * the end of every read. A read the workers lose before it ends - the
 * process restarting, the job timing out - writes nothing itself, so
 * without this a connection whose reads all stopped finishing would read
 * as healthy as its last read did. A connection claimed fresh (just saved,
 * edited or turned on: nextPullAt unset) writes none: its first read is
 * about to say how it is, and it was not overdue while it was off. One
 * another tick claimed is that tick's to write.
 */

export const DEVICE_MANAGEMENT_READ_JOB: string =
  "DeviceManagementConnection:Read";
export const DEVICE_MANAGEMENT_READ_JOB_TIMEOUT_MS: number = 9 * 60 * 1000;

export interface DeviceManagementSchedulerDependencies {
  // Test seam for whether the project may read telemetry.
  isTelemetryAllowed?: ((projectId: ObjectID) => Promise<boolean>) | undefined;
  // Test seam for the connections' own readings.
  recordConnectionReadings?:
    | ((
        records: ReadonlyArray<DeviceManagementConnectionReadRecord>,
      ) => Promise<number>)
    | undefined;
}

/*
 * The reading a claim writes for a connection that was due, or undefined
 * for one claimed fresh (nextPullAt unset: just saved, edited or turned
 * on), whose first read is about to say how it is. Its error is the one
 * its last read failed with, if that read failed. Pure.
 */
export function getDueConnectionReadRecord(data: {
  connection: DeviceManagementConnection;
  intervalInMinutes: number;
  now: Date;
}): DeviceManagementConnectionReadRecord | undefined {
  const connection: DeviceManagementConnection = data.connection;

  if (!connection.id || !connection.projectId || !connection.nextPullAt) {
    return undefined;
  }

  return {
    projectId: connection.projectId,
    connectionId: connection.id,
    reading: {
      connectionName: connection.name,
      provider: connection.provider,
      readIntervalInMinutes: data.intervalInMinutes,
      outcome: DeviceManagementConnectionReadOutcome.Due,
      lastSuccessfulReadAt: connection.lastSuccessfulPullAt,
      createdAt: connection.createdAt,
      lastError: connection.lastError,
      asOf: data.now,
    },
  };
}

export default class DeviceManagementScheduler {
  public static jobIdOf(connectionId: ObjectID, now: Date): string {
    return `device-management-read-${connectionId.toString()}-${Math.floor(
      now.getTime() / 60000,
    )}`;
  }

  // The queue job that reads one connection. Its payload is the id only.
  public static jobOf(connectionId: ObjectID, now: Date): QueueBulkJobInput {
    return {
      jobId: DeviceManagementScheduler.jobIdOf(connectionId, now),
      jobName: DEVICE_MANAGEMENT_READ_JOB,
      data: { connectionId: connectionId.toString() },
      options: {
        attempts: 1,
        deduplication: {
          id: `device-management-read-${connectionId.toString()}`,
        },
      },
    };
  }

  // Queue a read of one connection now ("Read now").
  public static async enqueue(
    connectionId: ObjectID,
    now: Date,
  ): Promise<void> {
    const job: QueueBulkJobInput = DeviceManagementScheduler.jobOf(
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
  public static intervalOf(connection: DeviceManagementConnection): number {
    return readDeviceManagementConfig(connection.config).readIntervalInMinutes;
  }

  /*
   * Claims and queues every due connection the workers can take, and
   * writes the reading of each that was on its schedule. Returns how many
   * it queued.
   */
  public static async enqueueDueConnections(
    now: Date = new Date(),
    dependencies: DeviceManagementSchedulerDependencies = {},
    deadline?: JobDeadline | undefined,
  ): Promise<number> {
    const tick: DueConnectionReadsTick<DeviceManagementConnection> =
      await DueConnectionReads.claimAndQueue<DeviceManagementConnection>({
        kind: DueConnectionReadKind.DeviceManagement,
        label: "Device management connections",
        service: DeviceManagementConnectionService,
        // What a reading says too; never the key: the job reads that itself.
        select: {
          config: true,
          projectId: true,
          name: true,
          provider: true,
          createdAt: true,
          lastSuccessfulPullAt: true,
          lastError: true,
        },
        intervalInMinutesOf: DeviceManagementScheduler.intervalOf,
        jobOf: DeviceManagementScheduler.jobOf,
        now,
        deadline,
      });

    const readings: Array<DeviceManagementConnectionReadRecord> = [];

    // Due, whether or not it could be claimed or queued: how long since one worked.
    for (const connection of tick.due) {
      const reading: DeviceManagementConnectionReadRecord | undefined =
        getDueConnectionReadRecord({
          connection,
          intervalInMinutes: DeviceManagementScheduler.intervalOf(connection),
          now,
        });

      if (reading) {
        readings.push(reading);
      }
    }

    await DeviceManagementScheduler.recordDueReadings(readings, dependencies);

    if (tick.error) {
      throw tick.error;
    }

    return tick.queued;
  }

  /*
   * Writes the readings of the connections a tick found due, of the
   * projects that may read telemetry - as the read runner reads only
   * theirs. Guarded: the reads are queued already, and the next tick that
   * finds one due writes its reading again.
   */
  private static async recordDueReadings(
    readings: Array<DeviceManagementConnectionReadRecord>,
    dependencies: DeviceManagementSchedulerDependencies,
  ): Promise<void> {
    if (readings.length === 0) {
      return;
    }

    const isAllowed: (projectId: ObjectID) => Promise<boolean> =
      dependencies.isTelemetryAllowed ||
      ((projectId: ObjectID): Promise<boolean> => {
        return LlmConnectionPullRunner.isTelemetryAllowed(projectId);
      });

    try {
      const allowed: Map<string, boolean> = new Map<string, boolean>();

      for (const reading of readings) {
        const projectId: string = reading.projectId.toString();

        if (!allowed.has(projectId)) {
          allowed.set(projectId, await isAllowed(reading.projectId));
        }
      }

      const records: Array<DeviceManagementConnectionReadRecord> =
        readings.filter(
          (reading: DeviceManagementConnectionReadRecord): boolean => {
            return allowed.get(reading.projectId.toString()) === true;
          },
        );

      await (
        dependencies.recordConnectionReadings ||
        ((
          due: ReadonlyArray<DeviceManagementConnectionReadRecord>,
        ): Promise<number> => {
          return DeviceManagementConnectionReadMetrics.record(due);
        })
      )(records);
    } catch (error) {
      logger.error(
        `Device management connections due for a read: how long since each last read could not be recorded for their alerts: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
}
