import QueueWorker from "../../../Server/Infrastructure/QueueWorker";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import QueueJobContext, {
  LoggableQueueJob,
  QueueJobContextSnapshot,
} from "../../../Server/Utils/QueueJobContext";
import TimeoutException from "../../../Types/Exception/TimeoutException";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("QueueJobContext", () => {
  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("tracks queue, job, wait time, elapsed time, deadline, and phases inside runWithJob", async () => {
    const loggedLines: Array<string> = [];
    const job: LoggableQueueJob = {
      id: "repeat:abc:123",
      name: "StatusPageCerts:OrderSSL",
      timestamp: 1_000_000,
      delay: 10_000,
      attemptsMade: 1,
      log: async (line: string): Promise<number> => {
        loggedLines.push(line);
        return loggedLines.length;
      },
    };

    const startedAtMs: number = 1_100_000; // 90s wait after timestamp + delay
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(startedAtMs + 30 * 60 * 1000),
    });

    expect(QueueJobContext.isActive()).toBe(false);
    expect(QueueJobContext.getCurrent()).toBeNull();
    expect(QueueJobContext.getCurrentDeadline()).toBeNull();

    await QueueJobContext.runWithJob(
      { queueName: "Worker", job, startedAtMs },
      async (): Promise<void> => {
        expect(QueueJobContext.isActive()).toBe(true);
        QueueJobContext.setTimeoutContext({
          timeoutMs: 30 * 60 * 1000,
          deadline,
        });

        QueueJobContext.setPhase(
          "Ordering SSL for status.example.com (domain 3/12)",
        );

        const snapshot: QueueJobContextSnapshot | null =
          QueueJobContext.getCurrent(startedAtMs + 45_000);

        expect(snapshot).not.toBeNull();
        expect(snapshot!.queueName).toBe("Worker");
        expect(snapshot!.jobName).toBe("StatusPageCerts:OrderSSL");
        expect(snapshot!.jobId).toBe("repeat:abc:123");
        expect(snapshot!.waitMs).toBe(90_000);
        expect(snapshot!.elapsedMs).toBe(45_000);
        expect(snapshot!.attemptsMade).toBe(1);
        expect(snapshot!.timeoutMs).toBe(30 * 60 * 1000);
        expect(snapshot!.currentPhase).toBe(
          "Ordering SSL for status.example.com (domain 3/12)",
        );
        expect(QueueJobContext.getCurrentDeadline()).toBe(deadline);
      },
    );

    expect(QueueJobContext.isActive()).toBe(false);
    expect(loggedLines).toHaveLength(1);
    expect(loggedLines[0]).toContain(
      "Ordering SSL for status.example.com (domain 3/12)",
    );
  });

  test("runIfAbsent preserves an outer context and creates one when absent", async () => {
    const outerLogs: Array<string> = [];
    const innerLogs: Array<string> = [];

    await QueueJobContext.runWithJob(
      {
        queueName: "Worker",
        job: {
          id: "outer-1",
          name: "OuterJob",
          log: async (line: string): Promise<number> => {
            outerLogs.push(line);
            return outerLogs.length;
          },
        },
      },
      async (): Promise<void> => {
        await QueueJobContext.runIfAbsent(
          {
            queueName: "Worker",
            job: {
              id: "inner-1",
              name: "InnerJob",
              log: async (line: string): Promise<number> => {
                innerLogs.push(line);
                return innerLogs.length;
              },
            },
          },
          async (): Promise<void> => {
            QueueJobContext.setPhase("Nested step");
            expect(QueueJobContext.getCurrent()?.jobName).toBe("OuterJob");
          },
        );
      },
    );

    expect(outerLogs).toHaveLength(1);
    expect(innerLogs).toHaveLength(0);

    const standaloneLogs: Array<string> = [];
    await QueueJobContext.runIfAbsent(
      {
        queueName: "Worker",
        job: {
          id: "standalone-1",
          name: "StandaloneJob",
          log: async (line: string): Promise<number> => {
            standaloneLogs.push(line);
            return standaloneLogs.length;
          },
        },
      },
      async (): Promise<void> => {
        QueueJobContext.log("Standalone step");
        expect(QueueJobContext.getCurrent()?.jobName).toBe("StandaloneJob");
      },
    );

    expect(standaloneLogs).toHaveLength(1);
  });

  test("caps Redis job.log writes at 50 lines plus one omission notice and swallows log errors", async () => {
    const loggedLines: Array<string> = [];
    const job: LoggableQueueJob = {
      id: "cap-1",
      name: "NoisyJob",
      log: async (line: string): Promise<number> => {
        loggedLines.push(line);
        return loggedLines.length;
      },
    };

    await QueueJobContext.runWithJob(
      { queueName: "Worker", job },
      async (): Promise<void> => {
        for (let i: number = 0; i < 65; i++) {
          QueueJobContext.log(`Iteration ${i}`);
        }
        expect(QueueJobContext.getCurrent()?.recentLogs).toHaveLength(50);
      },
    );

    // 50 regular lines + 1 omission notice = 51 total calls.
    expect(loggedLines).toHaveLength(51);
    expect(loggedLines[50]).toContain("Additional log lines omitted");

    const failingJob: LoggableQueueJob = {
      id: "fail-log-1",
      name: "FailingLogJob",
      log: (): Promise<number> => {
        return Promise.reject(new Error("Valkey unreachable"));
      },
    };

    await expect(
      QueueJobContext.runWithJob(
        { queueName: "Worker", job: failingJob },
        async (): Promise<void> => {
          QueueJobContext.setPhase("Still works when job.log rejects");
        },
      ),
    ).resolves.toBeUndefined();
  });

  test("formatDuration renders compact human-readable durations", () => {
    expect(QueueJobContext.formatDuration(450)).toBe("450ms");
    expect(QueueJobContext.formatDuration(5_000)).toBe("5s");
    expect(QueueJobContext.formatDuration(90_000)).toBe("1m 30s");
    expect(QueueJobContext.formatDuration(30 * 60 * 1000)).toBe("30m");
    expect(QueueJobContext.formatDuration(2 * 60 * 60 * 1000)).toBe("2h");
    expect(QueueJobContext.formatDuration(95 * 60 * 1000)).toBe("1h 35m");
  });

  test("buildTimeoutMessage includes job name, limit, elapsed time, wait time, and last active phase", async () => {
    // Outside any job context, falls back to bare "Job Timeout".
    expect(
      QueueJobContext.buildTimeoutMessage({ timeoutInMS: 60_000 }),
    ).toBe("Job Timeout");

    jest.useFakeTimers();
    jest.setSystemTime(1_000_000);

    const job: LoggableQueueJob = {
      id: "job-42",
      name: "StatusPageCerts:OrderSSL",
      timestamp: 100_000, // waited 900s = 15m
    };

    await QueueJobContext.runWithJob(
      { queueName: "Worker", job, startedAtMs: 1_000_000 },
      async (): Promise<void> => {
        jest.advanceTimersByTime(10 * 60 * 1000);
        QueueJobContext.setPhase(
          "Ordering SSL for status.acme.com via Let's Encrypt",
        );
        jest.advanceTimersByTime(20 * 60 * 1000);

        const message: string = QueueJobContext.buildTimeoutMessage({
          timeoutInMS: 30 * 60 * 1000,
        });

        expect(message).toContain('"StatusPageCerts:OrderSSL"');
        expect(message).toContain("30m limit");
        expect(message).toContain("ran 30m");
        expect(message).toContain("waited 15m in queue");
        expect(message).toContain(
          "Last step: Ordering SSL for status.acme.com via Let's Encrypt (active for 20m).",
        );
      },
    );
  });

  test("QueueWorker.runJobWithTimeout emits rich TimeoutException and job.log breadcrumbs when QueueJobContext is active", async () => {
    jest.useFakeTimers();
    const nowMs: number = 2_000_000;
    jest.setSystemTime(nowMs);

    const loggedLines: Array<string> = [];
    const job: LoggableQueueJob = {
      id: "timeout-rich-1",
      name: "StatusPageCerts:OrderSSL",
      timestamp: nowMs - 5 * 60 * 1000, // 5m queue wait
      log: async (line: string): Promise<number> => {
        loggedLines.push(line);
        return loggedLines.length;
      },
    };

    let caughtError: unknown = null;

    await QueueJobContext.runWithJob(
      { queueName: "Worker", job, startedAtMs: nowMs },
      async (): Promise<void> => {
        const promise: Promise<void> = QueueWorker.runJobWithTimeout(
          5_000,
          async (): Promise<void> => {
            QueueJobContext.setPhase(
              "Requesting ACME certificate for slow.example.com",
            );
            await new Promise<void>(() => {
              // Deliberately hangs past deadline + 30s grace.
            });
          },
        ).catch((err: unknown): void => {
          caughtError = err;
        });

        jest.advanceTimersByTime(5_000);
        await Promise.resolve();
        jest.advanceTimersByTime(30_000);
        await Promise.resolve();
        await promise;
      },
    );

    expect(caughtError).toBeInstanceOf(TimeoutException);
    const message: string = (caughtError as Error).message;
    expect(message).toContain('Job Timeout: "StatusPageCerts:OrderSSL"');
    expect(message).toContain("5s limit");
    expect(message).toContain("waited 5m in queue");
    expect(message).toContain(
      "Last step: Requesting ACME certificate for slow.example.com",
    );

    expect(
      loggedLines.some((l: string): boolean => {
        return l.includes('Started "StatusPageCerts:OrderSSL"');
      }),
    ).toBe(true);
    expect(
      loggedLines.some((l: string): boolean => {
        return l.includes("Requesting ACME certificate for slow.example.com");
      }),
    ).toBe(true);
    expect(
      loggedLines.some((l: string): boolean => {
        return l.includes("Time limit of 5s reached");
      }),
    ).toBe(true);
  });
});
