import JobDictionary, {
  WorkerJobFunction,
} from "../../../../FeatureSet/Workers/Utils/JobDictionary";
import { evaluateRealTimeDetection } from "../../../../FeatureSet/Workers/Jobs/DetectionRules/EvaluateRealTimeDetections";
import RealTimeDetectionJob from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob";
import { REAL_TIME_DETECTION_JOB } from "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import { describe, expect, jest, test } from "@jest/globals";

/*
 * The Worker's handler for DetectionRules:EvaluateRealTime: the
 * confirmation of a write's events, queued by every path that writes
 * security events when a real-time rule's screen let some of them through,
 * for every rule they may match (#12268). It hands the job's project,
 * events and rules to RealTimeDetectionJob - a job queued before, for one
 * rule, as one for that rule - and refuses a job that names no project, nor
 * any rule.
 */

jest.mock(
  "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "Common/Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: { evaluate: jest.fn() },
    };
  },
);

const PROJECT_ID: string = "71717171-7171-4717-8717-717171717171";
const RULE_ID: string = "72727272-7272-4727-8727-727272727272";
const OTHER_RULE_ID: string = "73737373-7373-4737-8737-737373737373";

function job(data: Record<string, unknown>): QueueJob {
  return { name: REAL_TIME_DETECTION_JOB, data } as unknown as QueueJob;
}

describe("EvaluateRealTimeDetections", () => {
  test("is the job function for the real-time detection job", () => {
    const registered: WorkerJobFunction | undefined =
      JobDictionary.getJobFunction(REAL_TIME_DETECTION_JOB);

    expect(registered).toBe(evaluateRealTimeDetection);
    expect(REAL_TIME_DETECTION_JOB).toBe("DetectionRules:EvaluateRealTime");
  });

  test("hands the job's project, events and rules to the confirmation, and when the write arrived", async () => {
    await evaluateRealTimeDetection(
      job({
        projectId: PROJECT_ID,
        events: [
          { id: "row-1", time: "2026-10-30T09:00:00.000Z" },
          { id: "row-2", time: "2026-10-30T09:00:01.000Z" },
        ],
        rules: [
          { ruleId: RULE_ID, events: [0, 1] },
          { ruleId: OTHER_RULE_ID, events: [1], countsInWindows: true },
        ],
        attempt: 2,
        arrival: {
          startTime: "2026-10-30T09:00:02.000Z",
          endTime: "2026-10-30T09:00:03.000Z",
        },
      }),
    );

    expect(RealTimeDetectionJob.evaluate).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      events: [
        { id: "row-1", time: "2026-10-30T09:00:00.000Z" },
        { id: "row-2", time: "2026-10-30T09:00:01.000Z" },
      ],
      rules: [
        { ruleId: RULE_ID, events: [0, 1] },
        { ruleId: OTHER_RULE_ID, events: [1], countsInWindows: true },
      ],
      attempt: 2,
      arrival: {
        startTime: "2026-10-30T09:00:02.000Z",
        endTime: "2026-10-30T09:00:03.000Z",
      },
    });
  });

  test("a job queued for one rule, before a write's rules shared one, is that rule's", async () => {
    await evaluateRealTimeDetection(
      job({
        projectId: PROJECT_ID,
        ruleId: RULE_ID,
        events: [{ id: "row-1", time: "2026-10-30T09:00:00.000Z" }],
        attempt: 2,
      }),
    );

    expect(RealTimeDetectionJob.evaluate).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      events: [{ id: "row-1", time: "2026-10-30T09:00:00.000Z" }],
      rules: [{ ruleId: RULE_ID, events: [0] }],
      attempt: 2,
    });
  });

  test("refuses a job that names no project, nor any rule", async () => {
    await expect(
      evaluateRealTimeDetection(job({ ruleId: RULE_ID, events: [] })),
    ).rejects.toThrow(
      "A real-time detection job needs a project, and the rules its events are for.",
    );
    await expect(
      evaluateRealTimeDetection(job({ projectId: PROJECT_ID, events: [] })),
    ).rejects.toThrow(
      "A real-time detection job needs a project, and the rules its events are for.",
    );
    await expect(evaluateRealTimeDetection(undefined)).rejects.toThrow();
  });
});
