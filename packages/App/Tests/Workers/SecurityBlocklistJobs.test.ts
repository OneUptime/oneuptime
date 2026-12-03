import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock`
 * type annotations below must resolve to the same @types/jest global
 * namespace as the jest.fn()/jest.mock() calls (the ThreatIntelJobs pattern).
 */
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The blocklist's two worker jobs (#10338, #12162): the every-minute cron,
 * which only queues the projects that are due, and a project's reconcile,
 * which runs the pass its job asks for - a pass of what is due, or a whole
 * pass when one was asked for since the project's last pass. Loaded with
 * the REAL RunCron and JobDictionary; the reconciler and the queue are
 * stood in for.
 */

const mockAddJob: jest.Mock = jest.fn(() => {
  return Promise.resolve(undefined);
});
const mockTakeWholePassRequest: jest.Mock = jest.fn();
const mockReconcileProject: jest.Mock = jest.fn();
const mockQueueDueProjects: jest.Mock = jest.fn();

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

jest.mock("Common/Server/Utils/SecurityBlocklist/SecurityBlocklistJobs", () => {
  return {
    __esModule: true,
    SECURITY_BLOCKLIST_RECONCILE_JOB: "SecurityBlocklist:ReconcileProject",
    default: {
      takeWholePassRequest: mockTakeWholePassRequest,
    },
  };
});

jest.mock(
  "Common/Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler",
  () => {
    return {
      __esModule: true,
      default: {
        reconcileProject: mockReconcileProject,
        queueDueProjects: mockQueueDueProjects,
      },
    };
  },
);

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

// Imported AFTER the mocks; the job imports come last - their side effects are the subject.
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import "../../FeatureSet/Workers/Jobs/SecurityBlocklist/ReconcileSecurityBlocklist";
import "../../FeatureSet/Workers/Jobs/SecurityBlocklist/RunSecurityBlocklistReconcile";

// Snapshotted at import time; registration happens exactly once.
const registrationAddJobCalls: Array<Array<unknown>> =
  mockAddJob.mock.calls.map((call: Array<unknown>) => {
    return [...call];
  });

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";
const CRON_JOB_NAME: string = "SecurityBlocklist:ReconcileSecurityBlocklist";
const PROJECT_JOB_NAME: string = "SecurityBlocklist:ReconcileProject";

async function runProjectJob(data: Record<string, unknown>): Promise<void> {
  await JobDictionary.getJobFunction(PROJECT_JOB_NAME)({
    data,
  } as unknown as QueueJob);
}

// The arguments the reconciler's pass was given, with the project id as text.
function passAsked(): { projectId: string; onlyDue: unknown } {
  const data: { projectId: unknown; onlyDue: unknown } = mockReconcileProject
    .mock.calls[0]?.[0] as { projectId: unknown; onlyDue: unknown };

  return { projectId: String(data.projectId), onlyDue: data.onlyDue };
}

beforeEach(() => {
  mockTakeWholePassRequest.mockReset();
  mockTakeWholePassRequest.mockResolvedValue(false as never);
  mockReconcileProject.mockReset();
  mockReconcileProject.mockResolvedValue({
    destinations: 0,
    skipped: 0,
    failed: 0,
  } as never);
  mockQueueDueProjects.mockReset();
  mockQueueDueProjects.mockResolvedValue(0 as never);
});

describe("the blocklist's every-minute cron", () => {
  // Every minute still: what is due is read each minute, and only it is reconciled (#12162).
  test("schedules once, every minute, with no run-on-startup call", () => {
    const calls: Array<Array<unknown>> = registrationAddJobCalls.filter(
      (call: Array<unknown>) => {
        return call[2] === CRON_JOB_NAME;
      },
    );

    expect(calls).toHaveLength(1);
    expect(calls[0]![0]).toBe("Worker");
    expect(calls[0]![4]).toEqual({ scheduleAt: EVERY_MINUTE });
  });

  test("only queues the projects that are due: it never reconciles one itself", async () => {
    const cron: PromiseVoidFunction =
      JobDictionary.getJobFunction(CRON_JOB_NAME);

    await cron();

    expect(mockQueueDueProjects).toHaveBeenCalledTimes(1);
    expect(mockReconcileProject).not.toHaveBeenCalled();
  });
});

describe("a project's reconcile", () => {
  test("a job a change queued runs a whole pass", async () => {
    mockTakeWholePassRequest.mockResolvedValue(true as never);

    await runProjectJob({ projectId: PROJECT_ID });

    expect(passAsked()).toEqual({ projectId: PROJECT_ID, onlyDue: false });
  });

  test("a job without a request for a whole pass, and not asking for what is due, is a whole pass still", async () => {
    await runProjectJob({ projectId: PROJECT_ID });

    expect(passAsked()).toEqual({ projectId: PROJECT_ID, onlyDue: false });
  });

  test("a job the every-minute pass queued runs a pass of what is due", async () => {
    await runProjectJob({ projectId: PROJECT_ID, onlyDue: true });

    expect(passAsked()).toEqual({ projectId: PROJECT_ID, onlyDue: true });
    expect(String(mockTakeWholePassRequest.mock.calls[0]?.[0])).toBe(
      PROJECT_ID,
    );
  });

  /*
   * #12162: the queue keeps one job of a project waiting, so a change's job
   * queued while a pass of what is due waits is folded into it. The change
   * asked for a whole pass, and the job that runs makes one.
   */
  test("a pass of what is due runs whole when a change asked for a whole pass since the project's last pass", async () => {
    mockTakeWholePassRequest.mockResolvedValue(true as never);

    await runProjectJob({ projectId: PROJECT_ID, onlyDue: true });

    expect(passAsked()).toEqual({ projectId: PROJECT_ID, onlyDue: false });
  });

  test("a payload without a valid project id is refused before anything is read", async () => {
    await expect(runProjectJob({})).rejects.toThrow(
      "A valid project ID is required.",
    );
    await expect(runProjectJob({ projectId: "not-an-id" })).rejects.toThrow(
      "A valid project ID is required.",
    );

    expect(mockTakeWholePassRequest).not.toHaveBeenCalled();
    expect(mockReconcileProject).not.toHaveBeenCalled();
  });
});
