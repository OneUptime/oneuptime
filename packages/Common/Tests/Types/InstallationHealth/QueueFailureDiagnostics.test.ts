import {
  classifyQueueJobFailure,
  computeQueueJobTimings,
  extractLastExecutionStep,
  extractQueueJobRepeatInfo,
  formatQueueJobDiagnosticReport,
  isSyntheticTimerStackTrace,
  parseCronSchedule,
} from "../../../Types/InstallationHealth/QueueFailureDiagnostics";
import { describe, expect, test } from "@jest/globals";

describe("QueueFailureDiagnostics", () => {
  describe("classifyQueueJobFailure", () => {
    test("identifies timeout errors from bare, rich, and stack-trace signals", () => {
      expect(classifyQueueJobFailure({ failedReason: "Job Timeout" })).toBe(
        "timeout",
      );
      expect(
        classifyQueueJobFailure({
          failedReason:
            'Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit (ran 30m).',
        }),
      ).toBe("timeout");
      expect(
        classifyQueueJobFailure({
          failedReason: "Order timed out after 90s",
        }),
      ).toBe("timeout");
      expect(
        classifyQueueJobFailure({
          failedReason: "Unexpected error",
          stackTrace:
            "TimeoutException: exceeded\n    at QueueWorker.runJobWithTimeout",
        }),
      ).toBe("timeout");
    });

    test("identifies stalled jobs from reason or stalled counter", () => {
      expect(
        classifyQueueJobFailure({
          failedReason: "job stalled more than allowable limit",
        }),
      ).toBe("stalled");
      expect(
        classifyQueueJobFailure({
          failedReason: "Missing lock for job 42",
          stalledCounter: 2,
        }),
      ).toBe("stalled");
    });

    test("falls back to generic error for application exceptions", () => {
      expect(
        classifyQueueJobFailure({
          failedReason: "ECONNREFUSED 10.0.0.5:5432",
          stalledCounter: 0,
        }),
      ).toBe("error");
    });
  });

  describe("isSyntheticTimerStackTrace", () => {
    test("returns true for the 3-line Node timer stack trace from QueueWorker", () => {
      const trace: string = [
        "Error: Job Timeout",
        "    at Timeout._onTimeout (/usr/src/Common/Server/Infrastructure/QueueWorker.ts:602:48)",
        "    at listOnTimeout (node:internal/timers:685:17)",
        "    at processTimers (node:internal/timers:618:7)",
      ].join("\n");

      expect(isSyntheticTimerStackTrace(trace)).toBe(true);
    });

    test("returns false for real application stack traces or empty traces", () => {
      const appTrace: string = [
        "Error: Job Timeout",
        "    at GreenlockUtil.orderCert (/usr/src/Common/Server/Utils/Greenlock/Greenlock.ts:1650:11)",
        "    at Timeout._onTimeout (/usr/src/Common/Server/Infrastructure/QueueWorker.ts:602:48)",
      ].join("\n");

      expect(isSyntheticTimerStackTrace(appTrace)).toBe(false);
      expect(isSyntheticTimerStackTrace("")).toBe(false);
      expect(isSyntheticTimerStackTrace(null)).toBe(false);
      expect(
        isSyntheticTimerStackTrace(
          "Error: DB error\n    at listOnTimeout (node:internal/timers:685:17)",
        ),
      ).toBe(false);
    });
  });

  describe("computeQueueJobTimings", () => {
    test("computes wait, run, and total durations accounting for intentional delay", () => {
      const createdAt: string = "2026-12-06T03:38:00.000Z";
      const processedAt: string = "2026-12-06T03:53:00.000Z";
      const finishedAt: string = "2026-12-06T04:23:00.000Z";

      expect(
        computeQueueJobTimings({ createdAt, processedAt, finishedAt }),
      ).toEqual({
        waitDurationMs: 15 * 60 * 1000,
        runDurationMs: 30 * 60 * 1000,
        totalDurationMs: 45 * 60 * 1000,
      });

      // With a 10m intentional delay, queue wait is only 5m.
      expect(
        computeQueueJobTimings({
          createdAt,
          processedAt,
          finishedAt,
          delayMs: 10 * 60 * 1000,
        }),
      ).toEqual({
        waitDurationMs: 5 * 60 * 1000,
        runDurationMs: 30 * 60 * 1000,
        totalDurationMs: 45 * 60 * 1000,
      });
    });

    test("clamps negative skew to zero and returns null when timestamps are missing", () => {
      expect(
        computeQueueJobTimings({
          createdAt: "2026-12-06T04:00:00.000Z",
          processedAt: "2026-12-06T03:59:59.000Z",
          finishedAt: null,
        }),
      ).toEqual({
        waitDurationMs: 0,
        runDurationMs: null,
        totalDurationMs: null,
      });
    });
  });

  describe("extractQueueJobRepeatInfo and parseCronSchedule", () => {
    test("extracts repeat pattern, count, and jobId from BullMQ options", () => {
      expect(
        extractQueueJobRepeatInfo({
          repeat: {
            count: 377,
            jobId: "StatusPageCerts-OrderSSL",
            pattern: "29 8,23,38,53 * * * *",
          },
        }),
      ).toEqual({
        pattern: "29 8,23,38,53 * * * *",
        everyMs: null,
        count: 377,
        jobId: "StatusPageCerts-OrderSSL",
      });

      expect(extractQueueJobRepeatInfo({})).toBeNull();
      expect(extractQueueJobRepeatInfo(null)).toBeNull();
    });

    test("parses OneUptime 6-field staggered crons, standard 5-field crons, and everyMs", () => {
      expect(parseCronSchedule({ pattern: "29 8,23,38,53 * * * *" })).toEqual({
        kind: "every_n_minutes",
        value: 15,
        raw: "29 8,23,38,53 * * * *",
      });

      expect(parseCronSchedule({ pattern: "*/5 * * * *" })).toEqual({
        kind: "every_n_minutes",
        value: 5,
        raw: "*/5 * * * *",
      });

      expect(parseCronSchedule({ pattern: "12 * * * * *" })).toEqual({
        kind: "every_minute",
        raw: "12 * * * * *",
      });

      expect(parseCronSchedule({ pattern: "0 17 * * * *" })).toEqual({
        kind: "hourly",
        raw: "0 17 * * * *",
      });

      expect(parseCronSchedule({ pattern: "0 */6 * * *" })).toEqual({
        kind: "every_n_hours",
        value: 6,
        raw: "0 */6 * * *",
      });

      expect(parseCronSchedule({ pattern: "0 15 3 * * *" })).toEqual({
        kind: "daily",
        raw: "0 15 3 * * *",
      });

      expect(parseCronSchedule({ pattern: "0 3 * * 1" })).toEqual({
        kind: "weekly",
        raw: "0 3 * * 1",
      });

      expect(parseCronSchedule({ everyMs: 30_000 })).toEqual({
        kind: "every_n_seconds",
        value: 30,
        raw: "30000ms",
      });

      expect(parseCronSchedule({ pattern: "15 2 1,15 * *" })).toEqual({
        kind: "raw",
        raw: "15 2 1,15 * *",
      });
    });
  });

  describe("extractLastExecutionStep", () => {
    test("skips synthetic terminal log lines and returns the last domain/work step", () => {
      const logs: Array<string> = [
        '[+0ms] Started "StatusPageCerts:OrderSSL" (limit: 30m)',
        "[+1s] Ordering SSL for status.acme.com (domain 1/10)",
        "[+4m 10s] Requesting ACME certificate for status.broken.io via Let's Encrypt",
        "[+30m] Time limit of 30m reached; waiting up to 15s for cooperative cleanup",
        '[+30m 15s] Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit',
      ];

      expect(extractLastExecutionStep({ logs })).toBe(
        "Requesting ACME certificate for status.broken.io via Let's Encrypt",
      );
    });

    test("falls back to Last step embedded in failedReason when logs are empty", () => {
      expect(
        extractLastExecutionStep({
          logs: [],
          failedReason:
            'Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit. Last step: Checking CNAME for status.example.com (active for 3m).',
        }),
      ).toBe("Checking CNAME for status.example.com (active for 3m)");
    });
  });

  describe("formatQueueJobDiagnosticReport", () => {
    test("builds a clean plaintext report including timing, schedule, step, and logs", () => {
      const report: string = formatQueueJobDiagnosticReport({
        queueName: "Worker",
        jobName: "StatusPageCerts:OrderSSL",
        jobId: "repeat:123",
        category: "timeout",
        attemptsMade: 1,
        failedReason:
          'Job Timeout: "StatusPageCerts:OrderSSL" exceeded its 30m limit.',
        lastStep: "Ordering SSL for status.example.com",
        createdAt: "2026-12-06T03:38:00.000Z",
        processedAt: "2026-12-06T03:53:00.000Z",
        finishedAt: "2026-12-06T04:23:00.000Z",
        waitDurationMs: 900_000,
        runDurationMs: 1_800_000,
        configuredTimeoutMs: 1_800_000,
        repeatPattern: "29 8,23,38,53 * * * *",
        logs: ["[+1s] Ordering SSL for status.example.com"],
        stackTrace: "Error: Job Timeout",
      });

      expect(report).toContain("Queue: Worker");
      expect(report).toContain("Job: StatusPageCerts:OrderSSL");
      expect(report).toContain("Category: timeout");
      expect(report).toContain(
        "Last step: Ordering SSL for status.example.com",
      );
      expect(report).toContain("Queue wait (ms): 900000");
      expect(report).toContain("Run time (ms): 1800000");
      expect(report).toContain("Timeout limit (ms): 1800000");
      expect(report).toContain("Schedule: 29 8,23,38,53 * * * *");
      expect(report).toContain("Execution log:");
      expect(report).toContain("[+1s] Ordering SSL for status.example.com");
    });
  });
});
