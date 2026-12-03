import { QueueJob } from "Common/Server/Infrastructure/Queue";
import { ActiveMonitoringMeteredPlan } from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import { ACTIVE_MONITOR_USAGE_REPORT_JOB } from "Common/Server/Utils/Billing/ActiveMonitorUsageReportJob";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
import { reportActiveMonitorUsage } from "../../../../Server/Billing/Jobs/ReportActiveMonitorUsage";

/*
 * A project's active monitor usage report, as the Worker runs it (#12372):
 * a monitor create or delete queued it (ActiveMonitorUsageReportJob), and
 * it counts the active monitors of the project the job names and reports
 * them to the payment provider, as they are when it runs.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12372000-0000-4000-8000-0000000000c1",
);

let report: jest.SpyInstance;
let warn: jest.SpyInstance;

function jobWith(data: Record<string, unknown>): QueueJob {
  return {
    id: "active-monitor-usage-test",
    name: ACTIVE_MONITOR_USAGE_REPORT_JOB,
    data: data,
  } as unknown as QueueJob;
}

beforeEach(() => {
  report = jest
    .spyOn(ActiveMonitoringMeteredPlan, "reportQuantityToBillingProvider")
    .mockResolvedValue(undefined);
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the active monitor usage report job", () => {
  test("is the Worker's job of that name: requiring the module registers it", () => {
    expect(JobDictionary.has(ACTIVE_MONITOR_USAGE_REPORT_JOB)).toBe(true);
    expect(JobDictionary.getJobFunction(ACTIVE_MONITOR_USAGE_REPORT_JOB)).toBe(
      reportActiveMonitorUsage,
    );
    expect(ACTIVE_MONITOR_USAGE_REPORT_JOB).toBe(
      "ActiveMonitoring:ReportUsage",
    );
  });

  test("reports the active monitors of the project the job names, with nothing handed in: the report checks the payment setup itself", async () => {
    await reportActiveMonitorUsage(
      jobWith({ projectId: PROJECT_ID.toString() }),
    );

    expect(report).toHaveBeenCalledTimes(1);
    expect(report.mock.calls[0]).toHaveLength(1);
    expect((report.mock.calls[0]![0] as ObjectID).toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(warn).not.toHaveBeenCalled();
  });

  test.each([
    ["no project", {}],
    ["an empty project", { projectId: "" }],
    ["a project that is not text", { projectId: 12372 }],
    ["a project that is not an id", { projectId: "project-12372" }],
  ])(
    "a job that names %s is dropped with a warning, and reports nothing",
    async (_case: string, data: Record<string, unknown>) => {
      await expect(
        reportActiveMonitorUsage(jobWith(data)),
      ).resolves.toBeUndefined();

      expect(report).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledWith(
        "ActiveMonitoring:ReportUsage: a job that does not say which project it is for was dropped.",
      );
    },
  );

  test("a job without data is dropped the same way", async () => {
    await expect(reportActiveMonitorUsage()).resolves.toBeUndefined();

    expect(report).not.toHaveBeenCalled();
    expect(warn).toHaveBeenCalledTimes(1);
  });

  test("a report that fails fails the job, so BullMQ runs it again", async () => {
    const error: Error = new Error("Too many requests to the billing provider");
    report.mockRejectedValue(error);

    await expect(
      reportActiveMonitorUsage(jobWith({ projectId: PROJECT_ID.toString() })),
    ).rejects.toBe(error);
  });
});
