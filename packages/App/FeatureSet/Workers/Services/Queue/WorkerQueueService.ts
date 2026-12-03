import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import TelemetryInsertBackpressure from "Common/Server/Utils/Telemetry/TelemetryInsertBackpressure";

export default class WorkerQueueService {
  /*
   * Combined queue BACKLOG (waiting + delayed) across the queues the worker
   * deployment drains. Feeds the /metrics/queue-size KEDA endpoint, so it
   * must not count active jobs — see Queue.getQueueBacklogSize for why
   * counting active work makes the autoscaler treat ack-parked telemetry
   * jobs as demand and overscale the fleet.
   */
  public static async getQueueBacklogSize(): Promise<number> {
    const [
      workerSize,
      workerCriticalSize,
      workerNotificationsSize,
      workflowSize,
      telemetrySize,
      runbookSize,
      aiInvestigationSize,
      recordCreatedFollowUpSize,
    ]: [number, number, number, number, number, number, number, number] =
      await Promise.all([
        Queue.getQueueBacklogSize(QueueName.Worker),
        Queue.getQueueBacklogSize(QueueName.WorkerCritical),
        Queue.getQueueBacklogSize(QueueName.WorkerNotifications),
        Queue.getQueueBacklogSize(QueueName.Workflow),
        /*
         * Without its bulk telemetry while ClickHouse is refusing inserts:
         * more pods cannot store it faster (TelemetryInsertBackpressure).
         */
        TelemetryInsertBackpressure.getTelemetryBacklogForScaling(),
        Queue.getQueueBacklogSize(QueueName.Runbook),
        Queue.getQueueBacklogSize(QueueName.AIInvestigation),
        // New incidents' and alerts' follow-up jobs (RecordCreatedFollowUp).
        Queue.getQueueBacklogSize(QueueName.RecordCreatedFollowUp),
      ]);
    return (
      workerSize +
      workerCriticalSize +
      workerNotificationsSize +
      workflowSize +
      telemetrySize +
      runbookSize +
      aiInvestigationSize +
      recordCreatedFollowUpSize
    );
  }
}
