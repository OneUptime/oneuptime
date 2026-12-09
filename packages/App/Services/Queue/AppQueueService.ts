import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";

/*
 * The queues whose jobs insert into ClickHouse in bulk: telemetry, session
 * replays and audit log entries. While ClickHouse refuses inserts, more
 * workers cannot store them faster, and each would add inserts to the
 * ClickHouse refusing them (TelemetryInsertBackpressure).
 */
export const CLICKHOUSE_INSERT_QUEUES: ReadonlyArray<QueueName> = [
  QueueName.Telemetry,
  QueueName.SessionReplay,
  QueueName.AuditLogWrite,
];

export default class AppQueueService {
  /*
   * Combined queue BACKLOG (waiting + delayed) across exactly the queues
   * this process takes jobs from (WorkerQueues: its WORKER_QUEUES, or its
   * role's queues, #12914). Feeds the /metrics/queue-size KEDA endpoint,
   * so each tier scales on its own queues: the critical workers on the
   * critical queues alone, and the workers beside them on the rest. It
   * summed eight of the thirteen queues before, whatever the process
   * worked: a MarketingEvent or AuditLogWrite backlog scaled nothing.
   *
   * It must not count active jobs — see Queue.getQueueBacklogSize for why
   * counting active work makes the autoscaler treat ack-parked telemetry
   * jobs as demand and overscale the fleet. And it leaves out the queues
   * that insert into ClickHouse while ClickHouse is pushing back
   * (CLICKHOUSE_INSERT_QUEUES).
   */
  public static async getQueueBacklogSize(
    queueNames: ReadonlyArray<QueueName> = WorkerQueues.getQueues(),
  ): Promise<number> {
    const isPushingBack: boolean =
      queueNames.some((queueName: QueueName): boolean => {
        return CLICKHOUSE_INSERT_QUEUES.includes(queueName);
      }) && (await TelemetryInsertBackpressure.isActive());

    const sizes: Array<number> = await Promise.all(
      queueNames
        .filter((queueName: QueueName): boolean => {
          return !(
            isPushingBack && CLICKHOUSE_INSERT_QUEUES.includes(queueName)
          );
        })
        .map((queueName: QueueName): Promise<number> => {
          return Queue.getQueueBacklogSize(queueName);
        }),
    );

    return sizes.reduce((total: number, size: number): number => {
      return total + size;
    }, 0);
  }
}
