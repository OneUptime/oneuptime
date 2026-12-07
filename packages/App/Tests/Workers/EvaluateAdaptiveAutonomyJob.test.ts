import { beforeEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import Queue from "Common/Server/Infrastructure/Queue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import AdaptiveAutonomyEvaluator, {
  ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS,
} from "Common/Server/Utils/AI/Outcomes/AdaptiveAutonomyEvaluator";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import {
  ADAPTIVE_AUTONOMY_JOB_NAME,
  evaluateAdaptiveAutonomy,
} from "../../FeatureSet/Workers/Jobs/AI/EvaluateAdaptiveAutonomy";

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      WorkerCritical: "WorkerCritical",
      WorkerNotifications: "WorkerNotifications",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
    default: {
      addJob: jest.fn(() => {
        return Promise.resolve(undefined);
      }),
      removeRepeatableByName: jest.fn(async () => {
        return 0;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/AI/Outcomes/AdaptiveAutonomyEvaluator", () => {
  return {
    __esModule: true,
    ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS: 25 * 60 * 1000,
    default: {
      evaluateAllProjects: jest.fn(),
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

const mockAddJob: jest.Mock = Queue.addJob as unknown as jest.Mock;
const mockEvaluateAllProjects: jest.Mock =
  AdaptiveAutonomyEvaluator.evaluateAllProjects as unknown as jest.Mock;

const registrationAddJobCalls: Array<Array<unknown>> =
  mockAddJob.mock.calls.map((call: Array<unknown>) => {
    return [...call];
  });

const WORKERS_DIR: string = path.resolve(__dirname, "../../FeatureSet/Workers");
const WORKERS_INDEX_PATH: string = path.join(WORKERS_DIR, "Index.ts");
const JOB_FILE: string = path.join(
  WORKERS_DIR,
  "Jobs",
  "AI",
  "EvaluateAdaptiveAutonomy.ts",
);

function sideEffectImport(specifier: string): RegExp {
  const escaped: string = escapeRegExp(specifier);
  return new RegExp(`^\\s*import\\s+["']${escaped}["']\\s*;?\\s*$`, "m");
}

beforeEach(() => {
  mockEvaluateAllProjects.mockReset();
  mockEvaluateAllProjects.mockResolvedValue({
    projectsEvaluated: 0,
    projectsFailed: 0,
    rulesDemoted: 0,
    promotionRecommendations: 0,
    detectorsAdjusted: 0,
    stoppedAtDeadline: false,
  } as never);
});

describe("AI:EvaluateAdaptiveAutonomy worker cron job", () => {
  test("Workers/Index.ts imports the job module as a top-level side effect", () => {
    expect(fs.existsSync(JOB_FILE)).toBe(true);

    const indexSource: string = fs.readFileSync(WORKERS_INDEX_PATH, {
      encoding: "utf-8",
    });

    expect(indexSource).toMatch(
      sideEffectImport("./Jobs/AI/EvaluateAdaptiveAutonomy"),
    );
  });

  test("registers the hourly cron job with explicit timeout and runOnStartup=false", () => {
    expect(ADAPTIVE_AUTONOMY_JOB_NAME).toBe("AI:EvaluateAdaptiveAutonomy");
    expect(registrationAddJobCalls).toHaveLength(1);
    expect(registrationAddJobCalls[0]).toEqual([
      "Worker",
      ADAPTIVE_AUTONOMY_JOB_NAME,
      ADAPTIVE_AUTONOMY_JOB_NAME,
      {},
      { scheduleAt: EVERY_HOUR },
    ]);
    expect(JobDictionary.getTimeoutInMs(ADAPTIVE_AUTONOMY_JOB_NAME)).toBe(
      ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS,
    );
    expect(
      JobDictionary.getJobFunction(ADAPTIVE_AUTONOMY_JOB_NAME),
    ).toBeDefined();
  });

  test("passes JobDeadline through to AdaptiveAutonomyEvaluator.evaluateAllProjects", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60_000),
    });

    await evaluateAdaptiveAutonomy(deadline);

    expect(mockEvaluateAllProjects).toHaveBeenCalledTimes(1);
    expect(mockEvaluateAllProjects).toHaveBeenCalledWith({
      deadline,
      jobName: ADAPTIVE_AUTONOMY_JOB_NAME,
    });
  });

  test("uses JobDeadline.none() when called without an explicit deadline", async () => {
    await evaluateAdaptiveAutonomy();

    expect(mockEvaluateAllProjects).toHaveBeenCalledTimes(1);
    const args: { deadline: JobDeadline; jobName: string } =
      mockEvaluateAllProjects.mock.calls[0]![0] as {
        deadline: JobDeadline;
        jobName: string;
      };
    expect(args.deadline).toBeInstanceOf(JobDeadline);
    expect(args.deadline.hasPassed()).toBe(false);
    expect(args.jobName).toBe(ADAPTIVE_AUTONOMY_JOB_NAME);
  });
});
