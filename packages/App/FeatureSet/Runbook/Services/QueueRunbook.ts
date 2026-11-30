import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import QueueJobTraceContext from "Common/Server/Utils/Telemetry/QueueJobTraceContext";
import ObjectID from "Common/Types/ObjectID";

export default class QueueRunbook {
  public static async addExecutionToQueue(data: {
    runbookExecutionId: ObjectID;
  }): Promise<void> {
    const jobData: Record<string, unknown> = QueueJobTraceContext.addToJobData({
      runbookExecutionId: data.runbookExecutionId.toString(),
    });

    try {
      await Queue.getQueue(QueueName.Runbook).add("RunbookExecution", jobData, {
        removeOnComplete: { age: 60 * 60 * 24, count: 500 },
        removeOnFail: { age: 60 * 60 * 24 * 7, count: 200 },
        attempts: 1,
      });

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
