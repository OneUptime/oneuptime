import { QueueJob } from "Common/Server/Infrastructure/Queue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";

/*
 * MonitorStatusTimeline:FollowUpStatusChanges, a monitor's follow-up job
 * (#12321): the status changes a result's evaluation made wait in the
 * monitor's line (MonitorStatusChangeFollowUp), and this job follows them
 * up - MonitorStatusTimelineService.followUpWaitingStatusChanges, whose
 * suite (MonitorStatusFollowUpAfterEvaluation.test.ts in Common) pins the
 * order, the bridge, the feed items and the failures. This one pins the
 * job's wiring: its name, which monitor it follows up, whether it is its
 * last attempt, its deadline, and that a last attempt that fails queues
 * the monitor's next job before it fails.
 */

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

const mockFollowUpWaitingStatusChanges: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/MonitorStatusTimelineService", () => {
  return {
    __esModule: true,
    default: {
      followUpWaitingStatusChanges: (...args: Array<unknown>) => {
        return mockFollowUpWaitingStatusChanges(...args);
      },
    },
  };
});

const mockQueueJob: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Monitor/MonitorStatusChangeFollowUp", () => {
  return {
    __esModule: true,
    MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB:
      "MonitorStatusTimeline:FollowUpStatusChanges",
    default: {
      RETRY_LATER_MS: 60_000,
      queueJob: (...args: Array<unknown>) => {
        return mockQueueJob(...args);
      },
    },
  };
});

import JobDictionary from "../../../../FeatureSet/Workers/Utils/JobDictionary";
import {
  followUpMonitorStatusChanges,
  isFinalAttemptOf,
} from "../../../../FeatureSet/Workers/Jobs/Monitor/FollowUpStatusChanges";
import logger from "Common/Server/Utils/Logger";

const MONITOR_ID: string = "44444444-4444-4444-8444-444444444444";

function job(data: {
  monitorId?: unknown;
  attempts?: number;
  attemptsMade?: number;
}): QueueJob {
  return {
    data: data.monitorId === undefined ? {} : { monitorId: data.monitorId },
    opts: { attempts: data.attempts ?? 3 },
    attemptsMade: data.attemptsMade ?? 0,
  } as unknown as QueueJob;
}

beforeEach(() => {
  mockFollowUpWaitingStatusChanges.mockReset();
  mockFollowUpWaitingStatusChanges.mockResolvedValue({
    followedUp: 1,
    gone: 0,
    leftOut: 0,
    isMoreWaiting: false,
  });
  mockQueueJob.mockReset();
  mockQueueJob.mockResolvedValue(undefined);
  jest.clearAllMocks();
});

describe("MonitorStatusTimeline:FollowUpStatusChanges", () => {
  it("is a Worker queue job under its name", () => {
    expect(
      JobDictionary.has("MonitorStatusTimeline:FollowUpStatusChanges"),
    ).toBe(true);
    expect(
      JobDictionary.getJobFunction(
        "MonitorStatusTimeline:FollowUpStatusChanges",
      ),
    ).toBe(followUpMonitorStatusChanges);
  });

  it("follows up the monitor the job names, with its deadline", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60_000),
    });

    await followUpMonitorStatusChanges(
      job({ monitorId: MONITOR_ID }),
      deadline,
    );

    expect(mockFollowUpWaitingStatusChanges).toHaveBeenCalledTimes(1);

    const [args]: Array<any> = mockFollowUpWaitingStatusChanges.mock.calls[0]!;

    expect(args.monitorId).toBeInstanceOf(ObjectID);
    expect(args.monitorId.toString()).toBe(MONITOR_ID);
    expect(args.isFinalAttempt).toBe(false);
    expect(args.deadline).toBe(deadline);
  });

  it("drops a job that does not say which monitor it is for", async () => {
    await followUpMonitorStatusChanges(job({}));
    await followUpMonitorStatusChanges(job({ monitorId: 42 }));

    expect(mockFollowUpWaitingStatusChanges).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledTimes(2);
  });

  it("knows its last attempt", () => {
    expect(isFinalAttemptOf(job({ attempts: 3, attemptsMade: 0 }))).toBe(false);
    expect(isFinalAttemptOf(job({ attempts: 3, attemptsMade: 1 }))).toBe(false);
    expect(isFinalAttemptOf(job({ attempts: 3, attemptsMade: 2 }))).toBe(true);
    // A job queued without attempts runs once.
    expect(
      isFinalAttemptOf({ opts: {}, attemptsMade: 0 } as unknown as QueueJob),
    ).toBe(true);
  });

  it("tells the follow-up when this is its last attempt", async () => {
    await followUpMonitorStatusChanges(
      job({ monitorId: MONITOR_ID, attempts: 3, attemptsMade: 2 }),
    );

    expect(
      mockFollowUpWaitingStatusChanges.mock.calls[0]![0].isFinalAttempt,
    ).toBe(true);
  });

  it("fails, for BullMQ to try again, without queueing another job when attempts are left", async () => {
    mockFollowUpWaitingStatusChanges.mockRejectedValue(
      new Error("Valkey is not connected"),
    );

    await expect(
      followUpMonitorStatusChanges(job({ monitorId: MONITOR_ID })),
    ).rejects.toThrow("Valkey is not connected");
    expect(mockQueueJob).not.toHaveBeenCalled();
  });

  it("on its last attempt, queues the monitor's next job a while later before it fails, so nothing waiting is left without one", async () => {
    mockFollowUpWaitingStatusChanges.mockRejectedValue(
      new Error("database unavailable"),
    );

    await expect(
      followUpMonitorStatusChanges(
        job({ monitorId: MONITOR_ID, attempts: 3, attemptsMade: 2 }),
      ),
    ).rejects.toThrow("database unavailable");

    expect(mockQueueJob).toHaveBeenCalledTimes(1);

    const [args]: Array<any> = mockQueueJob.mock.calls[0]!;

    expect(args.monitorId.toString()).toBe(MONITOR_ID);
    expect(args.delayInMs).toBe(60_000);
  });

  it("still fails with the follow-up's error when even the next job cannot be queued", async () => {
    mockFollowUpWaitingStatusChanges.mockRejectedValue(
      new Error("database unavailable"),
    );
    mockQueueJob.mockRejectedValue(new Error("queue unavailable"));

    await expect(
      followUpMonitorStatusChanges(
        job({ monitorId: MONITOR_ID, attempts: 1, attemptsMade: 0 }),
      ),
    ).rejects.toThrow("database unavailable");
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `could not queue the next follow-up job of monitor ${MONITOR_ID}`,
      ),
    );
  });
});
