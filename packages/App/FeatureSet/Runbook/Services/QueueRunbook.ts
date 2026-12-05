import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import QueueJobTraceContext from "Common/Server/Utils/Telemetry/QueueJobTraceContext";
import {
  RUNBOOK_EXECUTION_JOB_NAME,
  getRunbookExecutionJobOptions,
} from "Common/Server/Utils/Runbook/RunbookExecutionJob";
import ObjectID from "Common/Types/ObjectID";

export default class QueueRunbook {
  /*
   * Every run of an execution is queued here: its start, its approval, and
   * (#12161) its Runner's result and its step's next look. One runs at a
   * time (RunbookExecutionJob).
   */
  public static async addExecutionToQueue(data: {
    runbookExecutionId: ObjectID;
    // A step's next look at its Runner job, this long from now. None to run now.
    delayInMs?: number | undefined;
  }): Promise<void> {
    const jobData: Record<string, unknown> = QueueJobTraceContext.addToJobData({
      runbookExecutionId: data.runbookExecutionId.toString(),
    });

    try {
      await Queue.getQueue(QueueName.Runbook).add(
        RUNBOOK_EXECUTION_JOB_NAME,
        jobData,
        getRunbookExecutionJobOptions({
          runbookExecutionId: data.runbookExecutionId.toString(),
          delayInMs: data.delayInMs,
        }),
      );

      QueueRunbook.recordEnqueueMetric("enqueued");
    } catch (err) {
      QueueRunbook.recordEnqueueMetric("error");
      throw err;
    }
  }

  private static recordEnqueueMetric(outcome: "enqueued" | "error"): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getQueueEnqueueCounter === "function"
      ) {
        AppMetrics.getQueueEnqueueCounter().add(1, {
          "messaging.system": "bullmq",
          "messaging.destination.name": QueueName.Runbook,
          outcome,
        });
      }
    } catch {
      // Metrics must never break runbook enqueuing.
    }
  }
}
