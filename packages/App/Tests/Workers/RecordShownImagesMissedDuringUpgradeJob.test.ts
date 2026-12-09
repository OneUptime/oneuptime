import { IsDevelopment } from "Common/Server/EnvironmentConfig";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import {
  CLIENT_TIMEOUT_MARGIN_MS,
  MIN_STATEMENT_TIME_MS,
  RECORD_MISSED_JOB_NAME,
} from "Common/Server/Utils/File/ShownImagesMissedDuringUpgrade";
import { EVERY_FIFTEEN_MINUTE, EVERY_MINUTE } from "Common/Utils/CronTime";
import fs from "fs";
import path from "path";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock`
 * type annotations below must resolve to the same @types/jest global
 * namespace as the jest.fn()/jest.mock() calls (the ThreatIntelJobs
 * pattern).
 */
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The ShownImages:RecordMissedDuringUpgrade job is SCHEDULED AT ALL (#11554):
 * every 15 minutes and at startup, on the Worker queue, with a time limit a
 * table's read fits in, handing ShownImagesMissedDuringUpgrade the
 * DataMigrations table to keep its markers in, the time now and the run's
 * deadline. RunCron registers purely as a module side effect, so the import
 * in App/FeatureSet/Workers/Index.ts is load-bearing. The REAL RunCron and
 * JobDictionary run here; the queue and the run are replaced. What a run
 * does is held by Common's ShownImagesMissedDuringUpgrade suites.
 */

const mockAddJob: jest.Mock = jest.fn(() => {
  return Promise.resolve(undefined);
});

const mockRun: jest.Mock = jest.fn();

const mockManager: { query: () => Promise<unknown> } = {
  query: async (): Promise<unknown> => {
    return [];
  },
};

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
    default: {
      addJob: mockAddJob,
    },
  };
});

jest.mock("Common/Server/Utils/File/ShownImagesMissedDuringUpgrade", () => {
  return {
    ...(jest.requireActual(
      "Common/Server/Utils/File/ShownImagesMissedDuringUpgrade",
    ) as Record<string, unknown>),
    __esModule: true,
    default: {
      // Read when the job runs, not when the mock is made: it is made first.
      run: (...args: Array<unknown>): unknown => {
        return mockRun(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/DataMigrationService", () => {
  return {
    __esModule: true,
    default: {
      getRepository: () => {
        return { manager: mockManager };
      },
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * Imported AFTER the mocks and the bindings their factories close over: the
 * job registers itself when it is imported.
 */
import logger from "Common/Server/Utils/Logger";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import { startupRunOptions } from "../../FeatureSet/Workers/Utils/Cron";
import { RECORD_MISSED_TIME_LIMIT_IN_MS } from "../../FeatureSet/Workers/Jobs/ShownImages/RecordMissedDuringUpgrade";

// Snapshotted at import time; registration happens exactly once.
const registrationAddJobCalls: Array<Array<unknown>> =
  mockAddJob.mock.calls.map((call: Array<unknown>) => {
    return [...call];
  });

const mockedLogger: { error: jest.Mock } = logger as unknown as {
  error: jest.Mock;
};

const WORKERS_DIR: string = path.resolve(__dirname, "../../FeatureSet/Workers");

beforeEach(() => {
  mockRun.mockReset();
  mockRun.mockResolvedValue("waiting" as never);
  mockedLogger.error.mockClear();
});

describe("ShownImages:RecordMissedDuringUpgrade - wired into the worker", () => {
  test("Workers/Index.ts imports the job module as a top-level side effect", () => {
    expect(
      fs.existsSync(
        path.join(
          WORKERS_DIR,
          "Jobs",
          "ShownImages",
          "RecordMissedDuringUpgrade.ts",
        ),
      ),
    ).toBe(true);

    const indexSource: string = fs.readFileSync(
      path.join(WORKERS_DIR, "Index.ts"),
      { encoding: "utf-8" },
    );

    expect(indexSource).toMatch(
      /^\s*import\s+["']\.\/Jobs\/ShownImages\/RecordMissedDuringUpgrade["']\s*;?\s*$/m,
    );
  });

  test("registers once on the Worker queue, every 15 minutes, and runs at startup", () => {
    expect(JobDictionary.has(RECORD_MISSED_JOB_NAME)).toBe(true);
    expect(RECORD_MISSED_JOB_NAME).toBe(
      "ShownImages:RecordMissedDuringUpgrade",
    );

    const schedule: string = IsDevelopment
      ? EVERY_MINUTE
      : EVERY_FIFTEEN_MINUTE;

    /*
     * Queue.addJob(queueName, jobId, jobName, data, options): the schedule,
     * then the run at startup, once per rollout (#12151).
     */
    expect(registrationAddJobCalls).toEqual([
      [
        "Worker",
        RECORD_MISSED_JOB_NAME,
        RECORD_MISSED_JOB_NAME,
        {},
        { scheduleAt: schedule },
      ],
      [
        "Worker",
        RECORD_MISSED_JOB_NAME,
        RECORD_MISSED_JOB_NAME,
        {},
        startupRunOptions(RECORD_MISSED_JOB_NAME, schedule),
      ],
    ]);
  });

  test("its time limit holds a table's read of some minutes, with time to spare", () => {
    expect(JobDictionary.getTimeoutInMs(RECORD_MISSED_JOB_NAME)).toBe(
      RECORD_MISSED_TIME_LIMIT_IN_MS,
    );
    expect(RECORD_MISSED_TIME_LIMIT_IN_MS).toBe(45 * 60 * 1000);
    // A run can start a table's read at all: more is left than the shortest one takes.
    expect(RECORD_MISSED_TIME_LIMIT_IN_MS).toBeGreaterThan(
      MIN_STATEMENT_TIME_MS + CLIENT_TIMEOUT_MARGIN_MS,
    );
  });
});

describe("ShownImages:RecordMissedDuringUpgrade - what it runs", () => {
  test("hands the run the DataMigrations table, the time now and its deadline", async () => {
    const before: number = Date.now();

    await JobDictionary.getJobFunction(RECORD_MISSED_JOB_NAME)();

    expect(mockRun).toHaveBeenCalledTimes(1);

    const handed: {
      runner: unknown;
      now: Date;
      deadline: JobDeadline;
    } = mockRun.mock.calls[0]![0] as {
      runner: unknown;
      now: Date;
      deadline: JobDeadline;
    };

    expect(handed.runner).toBe(mockManager);
    expect(handed.now).toBeInstanceOf(Date);
    expect(handed.now.getTime()).toBeGreaterThanOrEqual(before);
    expect(handed.deadline).toBeInstanceOf(JobDeadline);
    // The deadline is the run's time limit, from when it started.
    expect(handed.deadline.endsAt!.getTime()).toBeGreaterThanOrEqual(
      before + RECORD_MISSED_TIME_LIMIT_IN_MS,
    );
  });

  test("a run that fails is logged, and fails the job: the next run tries again", async () => {
    mockRun.mockRejectedValue(
      new Error("Connection terminated unexpectedly") as never,
    );

    await expect(
      JobDictionary.getJobFunction(RECORD_MISSED_JOB_NAME)(),
    ).rejects.toThrow("Connection terminated unexpectedly");

    expect(mockedLogger.error).toHaveBeenCalledWith(
      `${RECORD_MISSED_JOB_NAME}: recording the images shown by records saved while the upgrade rolled out failed; the next run tries again, and their uploaders keep seeing them meanwhile: Connection terminated unexpectedly`,
    );
  });
});
