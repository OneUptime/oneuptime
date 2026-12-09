import { afterEach, describe, expect, test } from "@jest/globals";
import QueueJobsRunning, {
  RunningQueueJob,
} from "../../../Server/Infrastructure/QueueJobsRunning";

/*
 * #12921: when the shutdown stops waiting for a queue's worker, the jobs it
 * still runs are left to BullMQ, which runs them again, or fails them as
 * stalled, only once their locks run out. The shutdown's last line names
 * them from here.
 */

describe("QueueJobsRunning", () => {
  afterEach(() => {
    QueueJobsRunning.reset();
  });

  test("a job is named while it runs, and no more once it has finished", () => {
    const job: RunningQueueJob = QueueJobsRunning.started({
      queueName: "Workflow",
      jobName: "execute-workflow",
      jobId: "7f3c2a1b",
    });

    expect(
      QueueJobsRunning.describe("Workflow", job.startedAt + 61_400),
    ).toEqual(["Workflow/execute-workflow (job 7f3c2a1b, 61 s in)"]);

    QueueJobsRunning.finished(job);

    expect(QueueJobsRunning.describe("Workflow")).toEqual([]);
  });

  test("only the queue asked about, the longest-running first", () => {
    const first: RunningQueueJob = QueueJobsRunning.started({
      queueName: "Worker",
      jobName: "send-email",
      jobId: 12,
    });
    first.startedAt = 1_000;
    const second: RunningQueueJob = QueueJobsRunning.started({
      queueName: "Worker",
      jobId: undefined,
    });
    second.startedAt = 500;
    QueueJobsRunning.started({ queueName: "Workflow", jobName: "run" });

    expect(QueueJobsRunning.describe("Worker", 10_500)).toEqual([
      "Worker/unknown (job unknown, 10 s in)",
      "Worker/send-email (job 12, 10 s in)",
    ]);
  });

  test("past five jobs, one more entry says how many more", () => {
    for (let index: number = 0; index < 8; index++) {
      QueueJobsRunning.started({
        queueName: "Telemetry",
        jobName: "ingest",
        jobId: index,
      });
    }

    const described: Array<string> = QueueJobsRunning.describe("Telemetry");

    expect(described).toHaveLength(6);
    expect(described[5]).toBe("3 more job(s)");
  });
});
