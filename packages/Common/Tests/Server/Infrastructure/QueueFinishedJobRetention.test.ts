import { describe, expect, test } from "@jest/globals";
import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";

/*
 * HOW MANY FINISHED JOBS EACH QUEUE KEEPS IN VALKEY, AND FOR HOW LONG.
 *
 * The Workflow queue keeps 100 completed runs for an hour and 100 failed
 * ones for a day (#12155): a run's job carried what its trigger started
 * with, and its WorkflowLog row is the record people read. What BullMQ does
 * with these options against a real Valkey is
 * WorkflowQueueRetentionValkey.test.ts's.
 */

const HIGH_VOLUME_TELEMETRY_QUEUES: Array<QueueName> = [
  QueueName.Telemetry,
  QueueName.MonitorIngest,
  QueueName.TelemetryMonitorEvaluation,
  QueueName.SessionReplay,
];

describe("the finished jobs a queue keeps", () => {
  test("the Workflow queue: 100 completed runs for an hour, 100 failed ones for a day", () => {
    expect(Queue.getFinishedJobRetention(QueueName.Workflow)).toEqual({
      removeOnComplete: { age: 60 * 60, count: 100 },
      removeOnFail: { age: 24 * 60 * 60, count: 100 },
    });
  });

  test("a failed run is kept as long as the startup sweep keeps every queue's failures", () => {
    const removeOnFail: { age?: number } = Queue.getFinishedJobRetention(
      QueueName.Workflow,
    ).removeOnFail as { age?: number };

    expect((removeOnFail.age || 0) * 1000).toBe(
      Queue.FAILED_JOB_STARTUP_CLEANUP_GRACE_MS,
    );
  });

  test("the high-volume telemetry queues keep 50 of each, as before", () => {
    for (const queueName of HIGH_VOLUME_TELEMETRY_QUEUES) {
      expect(Queue.getFinishedJobRetention(queueName)).toEqual({
        removeOnComplete: { count: 50 },
        removeOnFail: { count: 50 },
      });
    }
  });

  test("the audit log's queue keeps no stored job, and 10,000 failed ones (#12230)", () => {
    /*
     * A stored job's entries are in ClickHouse. One that failed every try
     * holds entries ClickHouse never stored: the startup sweep leaves it
     * however old (#12933), so only this count removes it, until a master
     * admin retries or discards it on OneUptime Health.
     */
    expect(Queue.getFinishedJobRetention(QueueName.AuditLogWrite)).toEqual({
      removeOnComplete: { count: 0 },
      removeOnFail: { count: 10_000 },
    });
    expect(Queue.keepsFailedJobsOnStartup(QueueName.AuditLogWrite)).toBe(true);
  });

  test("every other queue keeps 500 completed and 100 failed, as before", () => {
    const others: Array<QueueName> = Object.values(QueueName).filter(
      (queueName: QueueName): boolean => {
        return (
          queueName !== QueueName.Workflow &&
          queueName !== QueueName.AuditLogWrite &&
          !HIGH_VOLUME_TELEMETRY_QUEUES.includes(queueName)
        );
      },
    );

    expect(others).toContain(QueueName.Worker);
    expect(others).toContain(QueueName.Runbook);

    for (const queueName of others) {
      expect(Queue.getFinishedJobRetention(queueName)).toEqual({
        removeOnComplete: { count: 500 },
        removeOnFail: { count: 100 },
      });
    }
  });
});
