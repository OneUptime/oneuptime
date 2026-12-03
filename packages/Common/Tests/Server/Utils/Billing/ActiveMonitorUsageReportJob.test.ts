import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import ActiveMonitorUsageReportJob, {
  ACTIVE_MONITOR_USAGE_REPORT_JOB,
} from "../../../../Server/Utils/Billing/ActiveMonitorUsageReportJob";
import TeamMemberSeatSyncJob from "../../../../Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A PROJECT'S ACTIVE MONITOR USAGE REPORT, QUEUED (#12372).
 *
 * A monitor create or delete queues the project's usage report on the
 * Worker queue, a little later, one job per project at a time, so a burst
 * of them is counted and reported to the payment provider once. Here: what
 * the job is queued with, and when it is not queued, so the count is
 * reported where the monitors changed. That BullMQ coalesces the jobs so is
 * shown on a real Valkey (ActiveMonitorUsageReportValkey).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12372000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12372000-0000-4000-8000-000000000002",
);

let addJob: jest.SpyInstance;
let warn: jest.SpyInstance;

beforeEach(() => {
  jest.spyOn(Redis, "getClient").mockReturnValue({} as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ActiveMonitorUsageReportJob.queue", () => {
  test("queues the project's usage report on the Worker queue, 60 s later, one at a time per project, and one kept to run after it", async () => {
    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(true);

    expect(addJob).toHaveBeenCalledTimes(1);

    const [queueName, jobId, jobName, data, options] = addJob.mock
      .calls[0] as Array<unknown>;

    expect(queueName).toBe(QueueName.Worker);
    expect(jobId).toEqual(
      expect.stringMatching(
        new RegExp(
          `^active-monitor-usage-${PROJECT_ID.toString()}-[0-9a-f-]{36}$`,
        ),
      ),
    );
    expect(jobName).toBe(ACTIVE_MONITOR_USAGE_REPORT_JOB);
    expect(jobName).toBe("ActiveMonitoring:ReportUsage");
    expect(data).toEqual({ projectId: PROJECT_ID.toString() });
    expect(options).toEqual({
      skipExistenceCheck: true,
      attempts: 3,
      backoffDelayInMs: 10_000,
      removeWhenDone: true,
      deduplication: {
        id: `active-monitor-usage-${PROJECT_ID.toString()}`,
        keepLastIfActive: true,
      },
      delayInMs: 60_000,
    });
  });

  test("each add is a job of its own, under the project's deduplication id; another project's is its own", async () => {
    await ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID });
    await ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID });
    await ActiveMonitorUsageReportJob.queue({ projectId: OTHER_PROJECT_ID });

    const jobIds: Array<string> = addJob.mock.calls.map(
      (call: Array<unknown>): string => {
        return call[1] as string;
      },
    );
    const deduplicationIds: Array<string | undefined> = addJob.mock.calls.map(
      (call: Array<unknown>): string | undefined => {
        return (call[4] as { deduplication?: { id: string } } | undefined)
          ?.deduplication?.id;
      },
    );

    expect(new Set(jobIds).size).toBe(3);
    expect(deduplicationIds).toEqual([
      ActiveMonitorUsageReportJob.getDeduplicationId(PROJECT_ID),
      ActiveMonitorUsageReportJob.getDeduplicationId(PROJECT_ID),
      ActiveMonitorUsageReportJob.getDeduplicationId(OTHER_PROJECT_ID),
    ]);
    expect(ActiveMonitorUsageReportJob.getDeduplicationId(PROJECT_ID)).not.toBe(
      ActiveMonitorUsageReportJob.getDeduplicationId(OTHER_PROJECT_ID),
    );
  });

  test("its deduplication id is not the seat sync's: a project's seat sync waiting never drops its usage report", () => {
    expect(ActiveMonitorUsageReportJob.getDeduplicationId(PROJECT_ID)).not.toBe(
      TeamMemberSeatSyncJob.getDeduplicationId(PROJECT_ID),
    );
  });

  test("with Valkey not connected, queues nothing: the count is reported now", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("with no Valkey client at all, queues nothing either", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  /*
   * With the queues on a Valkey of their own (VALKEY_QUEUE_*), that one
   * decides: a job added while it is down would wait for it, and the
   * monitor's create or delete with it.
   */
  test("with the queue Valkey separate and down, queues nothing though the cache Valkey is up: the count is reported now", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(Redis, "getJobDataClient").mockReturnValue({} as ClientType);
    jest.spyOn(Redis, "isJobDataConnected").mockReturnValue(false);

    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("with the queue Valkey separate and up, queues the report though the cache Valkey is down", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(Redis, "getJobDataClient").mockReturnValue({} as ClientType);
    jest.spyOn(Redis, "isJobDataConnected").mockReturnValue(true);

    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(true);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  test("a job that cannot be queued is warned of, never thrown: the count is reported now", async () => {
    const failure: Error = new Error("Connection is closed.");
    addJob.mockRejectedValue(failure);

    await expect(
      ActiveMonitorUsageReportJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(warn).toHaveBeenCalledWith(
      `Could not queue the active monitor usage report of project ${PROJECT_ID.toString()}; its count is reported now instead.`,
      { projectId: PROJECT_ID.toString() },
    );
    expect(warn).toHaveBeenCalledWith(failure, {
      projectId: PROJECT_ID.toString(),
    });
  });
});
