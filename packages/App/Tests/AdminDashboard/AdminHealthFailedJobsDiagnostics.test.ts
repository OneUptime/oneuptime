import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Queue, {
  FailedJobDetail,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import logger from "Common/Server/Utils/Logger";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import { getFailedJobsForQueue } from "../../API/AdminHealthProbes";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

describe("AdminHealthProbes.getFailedJobsForQueue diagnostic enrichment (#13007)", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("enriches failed jobs with category, timings, last step, configured timeout, schedule, and secret redaction", async () => {
    jest
      .spyOn(JobDictionary, "has")
      .mockImplementation((jobName: string): boolean => {
        return jobName === "StatusPageCerts:OrderSSL";
      });
    jest
      .spyOn(JobDictionary, "getTimeoutInMs")
      .mockImplementation((jobName: string): number => {
        if (jobName === "StatusPageCerts:OrderSSL") {
          return 30 * 60 * 1000;
        }
        return 0;
      });

    const sampleJobs: Array<FailedJobDetail> = [
      {
        id: "repeat:1909d25bb7143b23f3673f77e3d47384:1796529209000",
        name: "StatusPageCerts:OrderSSL",
        data: {},
        opts: {
          attempts: 1,
          repeat: {
            count: 377,
            jobId: "StatusPageCerts-OrderSSL",
            pattern: "29 8,23,38,53 * * * *",
          },
        },
        returnValue: null,
        progress: 0,
        failedReason:
          'Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit (ran 30m, waited 15m in queue). Last step: Requesting ACME certificate for status.example.com (active for 4m 12s).',
        stackTrace: [
          "Error: Job Timeout",
          "    at Timeout._onTimeout (/usr/src/Common/Server/Infrastructure/QueueWorker.ts:602:48)",
          "    at listOnTimeout (node:internal/timers:685:17)",
          "    at processTimers (node:internal/timers:618:7)",
        ],
        logs: [
          '[+0ms] Started "StatusPageCerts:OrderSSL" (limit: 30m)',
          "[+2s] Requesting ACME certificate for status.example.com with Authorization: Bearer super-secret-token-123",
          "[+30m] Time limit of 30m reached; waiting up to 30s for cooperative cleanup",
        ],
        attemptsMade: 1,
        attemptsStarted: 1,
        stalledCounter: 0,
        priority: 0,
        delay: 0,
        createdAt: new Date("2026-12-06T03:38:00.000Z"),
        processedOn: new Date("2026-12-06T03:53:00.000Z"),
        finishedOn: new Date("2026-12-06T04:23:00.000Z"),
        queueQualifiedName: "bull:Worker",
        repeatJobKey: "StatusPageCerts-OrderSSL",
        deduplicationId: null,
        processedBy: "worker-pod-1",
        parentKey: null,
      },
      {
        id: "stalled-99",
        name: "Workflow:Run",
        data: {
          apiKey: "should-be-redacted",
          workflowId: "wf-123",
        },
        opts: {},
        returnValue: null,
        progress: null,
        failedReason: "job stalled more than allowable limit",
        stackTrace: [],
        logs: [],
        attemptsMade: 2,
        attemptsStarted: 2,
        stalledCounter: 2,
        priority: 0,
        delay: 0,
        createdAt: new Date("2026-12-06T04:00:00.000Z"),
        processedOn: new Date("2026-12-06T04:00:05.000Z"),
        finishedOn: new Date("2026-12-06T04:01:05.000Z"),
        queueQualifiedName: "bull:Worker",
        repeatJobKey: null,
        deduplicationId: null,
        processedBy: "worker-pod-2",
        parentKey: null,
      },
    ];

    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue(sampleJobs);

    const jobs: JSONArray = await getFailedJobsForQueue(QueueName.Worker);

    expect(jobs).toHaveLength(2);

    const timeoutJob: JSONObject = jobs[0] as JSONObject;
    expect(timeoutJob["failureCategory"]).toBe("timeout");
    expect(timeoutJob["isSyntheticTimerStackTrace"]).toBe(true);
    expect(timeoutJob["waitDurationMs"]).toBe(15 * 60 * 1000);
    expect(timeoutJob["runDurationMs"]).toBe(30 * 60 * 1000);
    expect(timeoutJob["totalDurationMs"]).toBe(45 * 60 * 1000);
    expect(timeoutJob["configuredTimeoutMs"]).toBe(30 * 60 * 1000);
    expect(timeoutJob["repeatPattern"]).toBe("29 8,23,38,53 * * * *");
    expect(timeoutJob["repeatCount"]).toBe(377);
    expect(String(timeoutJob["lastStep"])).toContain("status.example.com");
    expect(String(timeoutJob["lastStep"])).not.toContain(
      "super-secret-token-123",
    );

    const redactedLogs: Array<string> = timeoutJob["logs"] as Array<string>;
    expect(redactedLogs.join("\n")).not.toContain("super-secret-token-123");

    const stalledJob: JSONObject = jobs[1] as JSONObject;
    expect(stalledJob["failureCategory"]).toBe("stalled");
    expect(stalledJob["isSyntheticTimerStackTrace"]).toBe(false);
    expect(stalledJob["waitDurationMs"]).toBe(5_000);
    expect(stalledJob["runDurationMs"]).toBe(60_000);
    expect((stalledJob["data"] as JSONObject)["apiKey"]).toBe("***REDACTED***");
    expect((stalledJob["data"] as JSONObject)["workflowId"]).toBe("wf-123");
  });

  test("a failed job's reason and stack keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    jest.spyOn(JobDictionary, "has").mockReturnValue(false);
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([
      {
        id: "1",
        name: "StatusPageCerts:OrderSSL",
        data: {},
        opts: {},
        returnValue: null,
        progress: null,
        failedReason: MESSAGE_WITH_A_SECRET,
        stackTrace: [
          `Error: ${MESSAGE_WITH_A_SECRET}\n    at order (Order.ts:1:1)`,
        ],
        logs: [],
        attemptsMade: 1,
        attemptsStarted: 1,
        stalledCounter: 0,
        priority: 0,
        delay: 0,
        createdAt: null,
        processedOn: null,
        finishedOn: null,
        queueQualifiedName: "bull:Worker",
        repeatJobKey: null,
        deduplicationId: null,
        processedBy: null,
        parentKey: null,
      },
    ]);

    const jobs: JSONArray = await getFailedJobsForQueue(QueueName.Worker);

    expect(jobs[0]).toMatchObject({
      failedReason: MESSAGE_WITH_A_SECRET_SCRUBBED,
      stackTrace: `Error: ${MESSAGE_WITH_A_SECRET_SCRUBBED}\n    at order (Order.ts:1:1)`,
    });
  });
});
