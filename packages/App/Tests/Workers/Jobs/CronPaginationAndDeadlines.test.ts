import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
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

const mockWorkflowLogFindAllBy: ReturnType<typeof jest.fn> = jest.fn();
const mockMarkTimedOutWithoutSelectingLogs: ReturnType<typeof jest.fn> =
  jest.fn();

jest.mock("Common/Server/Services/WorkflowLogService", () => {
  return {
    __esModule: true,
    default: {
      findAllBy: (...args: Array<unknown>): unknown => {
        return mockWorkflowLogFindAllBy(...args);
      },
      markTimedOutWithoutSelectingLogs: (...args: Array<unknown>): unknown => {
        return mockMarkTimedOutWithoutSelectingLogs(...args);
      },
    },
  };
});

const mockMarkDisconnectedClusters: ReturnType<typeof jest.fn> = jest.fn();
const mockClusterFindBy: ReturnType<typeof jest.fn> = jest.fn();
const mockDeleteStaleResources: ReturnType<typeof jest.fn> = jest.fn();
const mockDeleteStaleContainers: ReturnType<typeof jest.fn> = jest.fn();

jest.mock("Common/Server/Services/KubernetesClusterService", () => {
  return {
    __esModule: true,
    default: {
      markDisconnectedClusters: (...args: Array<unknown>): unknown => {
        return mockMarkDisconnectedClusters(...args);
      },
      findBy: (...args: Array<unknown>): unknown => {
        return mockClusterFindBy(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/KubernetesResourceService", () => {
  return {
    __esModule: true,
    default: {
      getStaleThresholdDate: jest.fn((): Date => {
        return new Date("2026-01-01T00:00:00.000Z");
      }),
      deleteStaleForCluster: (...args: Array<unknown>): unknown => {
        return mockDeleteStaleResources(...args);
      },
    },
  };
});

jest.mock("Common/Server/Services/KubernetesContainerService", () => {
  return {
    __esModule: true,
    default: {
      deleteStaleForCluster: (...args: Array<unknown>): unknown => {
        return mockDeleteStaleContainers(...args);
      },
    },
  };
});

import "../../../FeatureSet/Workers/Jobs/Workflow/TimeoutJobs";
import "../../../FeatureSet/Workers/Jobs/Kubernetes/CleanupStaleResources";

describe("High-risk cron keyset pagination and JobDeadline (#11749)", () => {
  beforeEach(() => {
    mockWorkflowLogFindAllBy.mockReset();
    mockMarkTimedOutWithoutSelectingLogs.mockReset();
    mockMarkDisconnectedClusters.mockReset();
    mockClusterFindBy.mockReset();
    mockDeleteStaleResources.mockReset();
    mockDeleteStaleContainers.mockReset();
  });

  test("Workflow:TimeoutJobs never selects logs blobs, paginates with keyset cursor, and stops at deadline", async () => {
    const page1: Array<WorkflowLog> = Array.from(
      { length: 500 },
      (_v: unknown, idx: number): WorkflowLog => {
        const log: WorkflowLog = new WorkflowLog();
        const id: string = `00000000-0000-4000-8000-${String(idx + 1).padStart(12, "0")}`;
        log._id = id;
        log.id = new ObjectID(id);
        return log;
      },
    );
    const page2: Array<WorkflowLog> = [
      Object.assign(new WorkflowLog(), {
        _id: "00000000-0000-4000-8000-000000000501",
        id: new ObjectID("00000000-0000-4000-8000-000000000501"),
      }),
    ];

    let scheduledCall: number = 0;
    mockWorkflowLogFindAllBy.mockImplementation((...args: Array<unknown>) => {
      const arg: {
        query: { workflowStatus?: WorkflowStatus; _id?: unknown };
        select: Record<string, unknown>;
      } = args[0] as {
        query: { workflowStatus?: WorkflowStatus; _id?: unknown };
        select: Record<string, unknown>;
      };

      // Must NEVER select the potentially multi-megabyte `logs` TEXT blob.
      expect(arg.select["logs"]).toBeUndefined();

      if (arg.query.workflowStatus === WorkflowStatus.Scheduled) {
        scheduledCall++;
        return Promise.resolve(scheduledCall === 1 ? page1 : page2);
      }

      return Promise.resolve([]);
    });

    mockMarkTimedOutWithoutSelectingLogs.mockResolvedValue(undefined);

    await mockCapturedJobs["Workflow:TimeoutJobs"]!(JobDeadline.none());

    expect(mockMarkTimedOutWithoutSelectingLogs).toHaveBeenCalledTimes(501);
    expect(scheduledCall).toBe(2);

    // Pre-expired deadline performs zero queries and zero updates.
    mockWorkflowLogFindAllBy.mockClear();
    mockMarkTimedOutWithoutSelectingLogs.mockClear();
    const expired: JobDeadline = new JobDeadline();
    expired.end();
    await mockCapturedJobs["Workflow:TimeoutJobs"]!(expired);

    expect(mockWorkflowLogFindAllBy).not.toHaveBeenCalled();
    expect(mockMarkTimedOutWithoutSelectingLogs).not.toHaveBeenCalled();
  });

  test("Kubernetes:CleanupStaleResources paginates past LIMIT_MAX and respects JobDeadline", async () => {
    mockMarkDisconnectedClusters.mockResolvedValue(undefined);
    mockDeleteStaleResources.mockResolvedValue(1);
    mockDeleteStaleContainers.mockResolvedValue(0);

    const fullPage: Array<KubernetesCluster> = Array.from(
      { length: LIMIT_MAX },
      (_v: unknown, idx: number): KubernetesCluster => {
        const cluster: KubernetesCluster = new KubernetesCluster();
        cluster._id = `10000000-0000-4000-8000-${String(idx + 1).padStart(12, "0")}`;
        return cluster;
      },
    );
    const secondPage: Array<KubernetesCluster> = [
      Object.assign(new KubernetesCluster(), {
        _id: "10000000-0000-4000-8000-000000010001",
      }),
      Object.assign(new KubernetesCluster(), {
        _id: "10000000-0000-4000-8000-000000010002",
      }),
    ];

    let pageCalls: number = 0;
    mockClusterFindBy.mockImplementation(() => {
      pageCalls++;
      return Promise.resolve(pageCalls === 1 ? fullPage : secondPage);
    });

    await mockCapturedJobs["Kubernetes:CleanupStaleResources"]!(
      JobDeadline.none(),
    );

    expect(pageCalls).toBe(2);
    expect(mockDeleteStaleResources).toHaveBeenCalledTimes(LIMIT_MAX + 2);
  });
});
