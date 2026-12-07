import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import InsightScanner, {
  INSIGHT_SCAN_START_RESERVE_IN_MS,
  INSIGHT_SCAN_TIME_LIMIT_IN_MS,
} from "Common/Server/Utils/AI/SRE/Insights/InsightScanner";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE AI INSIGHTS SCAN'S CRON HANDS ITS RUN THE DEADLINE (#12349).
 *
 * The run used to be called with no deadline: its time limit only marked
 * the job failed while the scan went on through every project, for hours on
 * a large server, beside the next runs. Now the run stops starting projects
 * as its deadline nears, and the next run carries on after the last one it
 * started (InsightScanner.scanAllProjects).
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CapturedCron {
  options: { schedule: string; runOnStartup: boolean; timeoutInMS?: number };
  run: CronHandler;
}

const mockCapturedJobs: Record<string, CapturedCron> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = {
          options: options as CapturedCron["options"],
          run: runFunction,
        };
      },
    ),
  };
});

import "../../../FeatureSet/Workers/Jobs/AIInsight/ScanForInsights";

const JOB_NAME: string = "AIInsight:ScanForInsights";
const FIFTEEN_MINUTES_IN_MS: number = 15 * 60 * 1000;

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AIInsight:ScanForInsights", () => {
  test("runs every fifteen minutes, its time limit and grace over before the next run", () => {
    const cron: CapturedCron | undefined = mockCapturedJobs[JOB_NAME];

    expect(cron).toBeDefined();
    expect(cron!.options.schedule).toBe(EVERY_FIFTEEN_MINUTE);
    expect(cron!.options.runOnStartup).toBe(false);
    expect(cron!.options.timeoutInMS).toBe(INSIGHT_SCAN_TIME_LIMIT_IN_MS);
    expect(INSIGHT_SCAN_TIME_LIMIT_IN_MS + JOB_DEADLINE_GRACE_MS).toBeLessThan(
      FIFTEEN_MINUTES_IN_MS,
    );
    expect(INSIGHT_SCAN_START_RESERVE_IN_MS).toBeGreaterThan(0);
    expect(INSIGHT_SCAN_START_RESERVE_IN_MS).toBeLessThan(
      INSIGHT_SCAN_TIME_LIMIT_IN_MS,
    );
  });

  test("hands the scan the run's deadline", async () => {
    const scanAllProjects: ReturnType<typeof jest.spyOn> = jest
      .spyOn(InsightScanner, "scanAllProjects")
      .mockResolvedValue(undefined);
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + INSIGHT_SCAN_TIME_LIMIT_IN_MS),
    });

    await mockCapturedJobs[JOB_NAME]!.run(deadline);

    expect(scanAllProjects).toHaveBeenCalledTimes(1);
    expect(scanAllProjects).toHaveBeenCalledWith(deadline);
  });
});
