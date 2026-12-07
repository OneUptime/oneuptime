/*
 * What follows a monitor's status change - the network-site bridge, and the
 * feed item with its Slack/Teams post - no longer runs while the result's
 * evaluation holds the monitor's lock (#12321).
 *
 * A status change made in an evaluation (MonitorStatusChangeFollowUp.
 * runInEvaluation, which MonitorResource.monitorResource runs every result
 * in) waits in its monitor's line, and MonitorStatusTimelineService.create
 * returns without waiting for Slack or the bridge: here a workspace sender
 * that does not answer until the test lets it. The monitor's follow-up job
 * (followUpWaitingStatusChanges) then follows the line up in order.
 *
 * Below the service boundary everything is stubbed: super.create (the
 * hooks and the INSERT), the database reads, the feed's INSERT and the
 * workspace sender. Valkey is an in-memory stand-in (FakeFollowUpLineRedis)
 * and the queue a spy.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import Queue from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import MonitorStatusTimelineService, {
  WaitingStatusChangesFollowedUp,
} from "../../../Server/Services/MonitorStatusTimelineService";
import NetworkSiteService from "../../../Server/Services/NetworkSiteService";
import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import logger from "../../../Server/Utils/Logger";
import MonitorStatusChangeFollowUp from "../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import MonitorFeed from "../../../Models/DatabaseModels/MonitorFeed";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import URL from "../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../TestingUtils/Redis/FakeFollowUpLineRedis";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const OFFLINE_STATUS_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const ONLINE_STATUS_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const USER_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");

const OFFLINE_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const ONLINE_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

const WENT_OFFLINE_AT: Date = new Date("2026-12-03T10:00:00.000Z");
const CAME_BACK_AT: Date = new Date("2026-12-03T10:01:00.000Z");

const LINE_KEY: string = `monitor-status-follow-up:line:${MONITOR_ID.toString()}`;

// The probe path's props: root, no tenantId.
const ROOT_PROPS: DatabaseCommonInteractionProps = { isRoot: true };

let valkey: FakeFollowUpLineRedis;
let isConnected: boolean;
let addJob: jest.SpyInstance;
let bridge: jest.SpyInstance;
let workspaceSender: jest.SpyInstance;
let feedInsert: jest.SpyInstance;

// What ran, in order: "bridge:<status id>", "post:<markdown>".
let events: Array<string>;

// The workspace sender answers once the test opens this gate.
let openWorkspaceSender: () => void;
let workspaceSenderGate: Promise<void>;

function statusChange(data: {
  id: ObjectID;
  monitorStatusId: ObjectID;
  startsAt: Date;
  endsAt?: Date | undefined;
  createdByUserId?: ObjectID | undefined;
}): MonitorStatusTimeline {
  const row: MonitorStatusTimeline = new MonitorStatusTimeline();
  row.id = data.id;
  row.projectId = PROJECT_ID;
  row.monitorId = MONITOR_ID;
  row.monitorStatusId = data.monitorStatusId;
  row.startsAt = data.startsAt;
  row.createdAt = data.startsAt;
  row.rootCause = "Ping failed.";

  if (data.endsAt) {
    row.endsAt = data.endsAt;
  }

  if (data.createdByUserId) {
    row.createdByUserId = data.createdByUserId;
  }

  return row;
}

// super.create - the hooks, the lock and the INSERT - saves this row.
function saves(row: MonitorStatusTimeline): void {
  jest.spyOn(DatabaseService.prototype, "create").mockResolvedValue(row);
}

function createStatusChange(
  row: MonitorStatusTimeline,
  props: DatabaseCommonInteractionProps = ROOT_PROPS,
): Promise<MonitorStatusTimeline> {
  saves(row);

  return MonitorStatusTimelineService.create({
    data: row,
    props: props,
  });
}

// Settles to "settled", or to "pending" when `promise` is still waiting after `ms`.
async function settlesWithin(
  promise: Promise<unknown>,
  ms: number,
): Promise<"settled" | "pending"> {
  let timer: ReturnType<typeof setTimeout> | undefined;

  const result: "settled" | "pending" = await Promise.race([
    promise.then((): "settled" => {
      return "settled";
    }),
    new Promise<"pending">((resolve: (value: "pending") => void) => {
      timer = setTimeout(() => {
        resolve("pending");
      }, ms);
    }),
  ]);

  clearTimeout(timer);

  return result;
}

beforeEach(() => {
  valkey = new FakeFollowUpLineRedis();
  isConnected = true;
  events = [];

  workspaceSenderGate = new Promise<void>((resolve: () => void) => {
    openWorkspaceSender = resolve;
  });

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });

  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);

  bridge = jest
    .spyOn(NetworkSiteService, "onMonitorStatusChanged")
    .mockImplementation(async (data: { monitorStatusId: ObjectID }) => {
      events.push(`bridge:${data.monitorStatusId.toString()}`);
    });

  // The feed item's reads.
  jest
    .spyOn(MonitorStatusService, "findOneBy")
    .mockImplementation(async (findBy: { query: { _id?: unknown } }) => {
      const status: MonitorStatus = new MonitorStatus();
      const isOffline: boolean =
        String(findBy.query._id) === OFFLINE_STATUS_ID.toString();
      status.name = isOffline ? "Offline" : "Online";
      status.isOfflineState = isOffline;
      status.isOperationalState = !isOffline;
      return status;
    });
  jest.spyOn(MonitorService, "getMonitorName").mockResolvedValue("API");
  jest
    .spyOn(MonitorService, "getMonitorLinkInDashboard")
    .mockResolvedValue(URL.fromString("https://oneuptime.example/monitor"));

  // The feed item's INSERT, and the Slack/Teams post after it.
  feedInsert = jest
    .spyOn(MonitorFeedService, "create")
    .mockResolvedValue(new MonitorFeed());
  workspaceSender = jest
    .spyOn(
      WorkspaceNotificationRuleService,
      "sendWorkspaceMarkdownNotification",
    )
    .mockImplementation(async (data: { feedInfoInMarkdown: string }) => {
      events.push(`post:${data.feedInfoInMarkdown}`);
      await workspaceSenderGate;
    });
});

afterEach(() => {
  openWorkspaceSender();
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("MonitorStatusTimelineService.create - a status change made while a result is evaluated", () => {
  it("returns without waiting for a slow Slack/Teams sender or the network-site bridge", async () => {
    const startedAt: number = Date.now();

    const created: Promise<MonitorStatusTimeline> =
      MonitorStatusChangeFollowUp.runInEvaluation(() => {
        return createStatusChange(
          statusChange({
            id: OFFLINE_ID,
            monitorStatusId: OFFLINE_STATUS_ID,
            startsAt: WENT_OFFLINE_AT,
          }),
        );
      });

    // The workspace sender has not answered, and never will in this test.
    expect(await settlesWithin(created, 1000)).toBe("settled");
    expect(Date.now() - startedAt).toBeLessThan(1000);

    expect(workspaceSender).not.toHaveBeenCalled();
    expect(bridge).not.toHaveBeenCalled();
    expect(feedInsert).not.toHaveBeenCalled();

    // Waiting in the monitor's line, and its job queued.
    expect(valkey.members(LINE_KEY)).toEqual([OFFLINE_ID.toString()]);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  it("is followed up before it returns when Valkey is not connected - never lost for want of a line", async () => {
    isConnected = false;
    openWorkspaceSender();

    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return createStatusChange(
        statusChange({
          id: OFFLINE_ID,
          monitorStatusId: OFFLINE_STATUS_ID,
          startsAt: WENT_OFFLINE_AT,
        }),
      );
    });

    expect(events).toEqual([
      `bridge:${OFFLINE_STATUS_ID.toString()}`,
      expect.stringContaining("to **Offline**"),
    ]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is followed up before it returns when its job cannot be queued, and does not stay in the line", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));
    openWorkspaceSender();

    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return createStatusChange(
        statusChange({
          id: OFFLINE_ID,
          monitorStatusId: OFFLINE_STATUS_ID,
          startsAt: WENT_OFFLINE_AT,
        }),
      );
    });

    expect(bridge).toHaveBeenCalledTimes(1);
    expect(workspaceSender).toHaveBeenCalledTimes(1);
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
  });

  it("is neither queued nor followed up when the create skips the hooks", async () => {
    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return createStatusChange(
        statusChange({
          id: OFFLINE_ID,
          monitorStatusId: OFFLINE_STATUS_ID,
          startsAt: WENT_OFFLINE_AT,
        }),
        { isRoot: true, ignoreHooks: true },
      );
    });

    expect(addJob).not.toHaveBeenCalled();
    expect(bridge).not.toHaveBeenCalled();
    expect(workspaceSender).not.toHaveBeenCalled();
    expect(valkey.calls).toEqual([]);
  });
});

describe("MonitorStatusTimelineService.create - a status change made anywhere else", () => {
  it("still bridges, then posts, before it returns, as before", async () => {
    const created: Promise<MonitorStatusTimeline> = createStatusChange(
      statusChange({
        id: OFFLINE_ID,
        monitorStatusId: OFFLINE_STATUS_ID,
        startsAt: WENT_OFFLINE_AT,
      }),
    );

    // It waits for the workspace sender, as it always has.
    expect(await settlesWithin(created, 100)).toBe("pending");

    openWorkspaceSender();
    await created;

    expect(events).toEqual([
      `bridge:${OFFLINE_STATUS_ID.toString()}`,
      expect.stringContaining("Changed Monitor **[API]"),
    ]);
    expect(addJob).not.toHaveBeenCalled();
    expect(valkey.sortedSets.size).toBe(0);
  });

  it("credits the person who changed the status, filed now", async () => {
    openWorkspaceSender();
    const feedItem: jest.SpyInstance = jest
      .spyOn(MonitorFeedService, "createMonitorFeedItem")
      .mockResolvedValue(undefined);

    await createStatusChange(
      statusChange({
        id: OFFLINE_ID,
        monitorStatusId: OFFLINE_STATUS_ID,
        startsAt: WENT_OFFLINE_AT,
      }),
      { isRoot: true, userId: USER_ID },
    );

    expect(feedItem).toHaveBeenCalledTimes(1);
    expect(feedItem.mock.calls[0]![0].userId?.toString()).toBe(
      USER_ID.toString(),
    );
    expect(feedItem.mock.calls[0]![0].postedAt).toBeUndefined();
  });

  it("joins the line behind the status changes its monitor has waiting, so its message comes after theirs", async () => {
    await MonitorStatusChangeFollowUp.runInEvaluation(() => {
      return createStatusChange(
        statusChange({
          id: OFFLINE_ID,
          monitorStatusId: OFFLINE_STATUS_ID,
          startsAt: WENT_OFFLINE_AT,
        }),
      );
    });

    // A person sets it back to Online while "Offline" still waits.
    const created: Promise<MonitorStatusTimeline> = createStatusChange(
      statusChange({
        id: ONLINE_ID,
        monitorStatusId: ONLINE_STATUS_ID,
        startsAt: CAME_BACK_AT,
      }),
      { isRoot: true, userId: USER_ID },
    );

    expect(await settlesWithin(created, 1000)).toBe("settled");
    expect(workspaceSender).not.toHaveBeenCalled();
    expect(bridge).not.toHaveBeenCalled();
    expect(valkey.members(LINE_KEY)).toEqual([
      OFFLINE_ID.toString(),
      ONLINE_ID.toString(),
    ]);
  });
});

describe("MonitorStatusTimelineService.followUpWaitingStatusChanges - the monitor's follow-up job", () => {
  // The rows as the job reads them back, by id.
  let rows: Map<string, MonitorStatusTimeline>;
  let feedItem: jest.SpyInstance;

  beforeEach(async () => {
    rows = new Map<string, MonitorStatusTimeline>();

    rows.set(
      OFFLINE_ID.toString(),
      statusChange({
        id: OFFLINE_ID,
        monitorStatusId: OFFLINE_STATUS_ID,
        startsAt: WENT_OFFLINE_AT,
        // Closed by the one after it: no longer the current status.
        endsAt: CAME_BACK_AT,
      }),
    );
    rows.set(
      ONLINE_ID.toString(),
      statusChange({
        id: ONLINE_ID,
        monitorStatusId: ONLINE_STATUS_ID,
        startsAt: CAME_BACK_AT,
        createdByUserId: USER_ID,
      }),
    );

    jest
      .spyOn(MonitorStatusTimelineService, "findOneById")
      .mockImplementation(async (findBy: { id: ObjectID }) => {
        return rows.get(findBy.id.toString()) || null;
      });

    feedItem = jest
      .spyOn(MonitorFeedService, "createMonitorFeedItem")
      .mockImplementation(async (data: { feedInfoInMarkdown: string }) => {
        events.push(`post:${data.feedInfoInMarkdown}`);
      });

    // Queued the other way round: the line orders them by when they start.
    await MonitorStatusChangeFollowUp.runInEvaluation(async () => {
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: ONLINE_ID,
        monitorId: MONITOR_ID,
        startsAt: CAME_BACK_AT,
      });
      await MonitorStatusChangeFollowUp.queue({
        statusChangeId: OFFLINE_ID,
        monitorId: MONITOR_ID,
        startsAt: WENT_OFFLINE_AT,
      });
    });

    addJob.mockClear();
  });

  function followUp(
    options: {
      isFinalAttempt?: boolean;
      deadline?: JobDeadline;
      maxStatusChanges?: number;
    } = {},
  ): Promise<WaitingStatusChangesFollowedUp> {
    return MonitorStatusTimelineService.followUpWaitingStatusChanges({
      monitorId: MONITOR_ID,
      isFinalAttempt: options.isFinalAttempt || false,
      deadline: options.deadline,
      maxStatusChanges: options.maxStatusChanges,
    });
  }

  it("posts them earliest first, bridges only the one still current, and empties the line", async () => {
    const result: WaitingStatusChangesFollowedUp = await followUp();

    expect(result).toEqual({
      followedUp: 2,
      gone: 0,
      leftOut: 0,
      isMoreWaiting: false,
    });

    // The last message about the monitor is its current status.
    expect(events).toEqual([
      expect.stringMatching(/^post:.*to \*\*Offline\*\*$/),
      `bridge:${ONLINE_STATUS_ID.toString()}`,
      expect.stringMatching(/^post:.*to \*\*Online\*\*$/),
    ]);
    expect(bridge).toHaveBeenCalledTimes(1);

    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("files each feed item when its status changed, credited to whoever changed it", async () => {
    await followUp();

    expect(feedItem).toHaveBeenCalledTimes(2);

    const [offline, online]: Array<any> = feedItem.mock.calls.map(
      (call: Array<any>) => {
        return call[0];
      },
    );

    expect(offline.postedAt).toEqual(WENT_OFFLINE_AT);
    expect(offline.userId).toBeUndefined();
    expect(offline.monitorId.toString()).toBe(MONITOR_ID.toString());
    expect(offline.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(offline.workspaceNotification).toEqual({
      sendWorkspaceNotification: true,
      leadWithAuthor: true,
    });

    expect(online.postedAt).toEqual(CAME_BACK_AT);
    expect(online.userId.toString()).toBe(USER_ID.toString());
  });

  it("posts to Slack and Teams from the job, through the feed item, as create() did", async () => {
    feedItem.mockRestore();
    openWorkspaceSender();

    await followUp();

    expect(workspaceSender).toHaveBeenCalledTimes(2);
    expect(feedInsert).toHaveBeenCalledTimes(2);
  });

  it("takes out a status change deleted since it was made, and posts nothing for it", async () => {
    rows.delete(OFFLINE_ID.toString());

    const result: WaitingStatusChangesFollowedUp = await followUp();

    expect(result.followedUp).toBe(1);
    expect(result.gone).toBe(1);
    expect(feedItem).toHaveBeenCalledTimes(1);
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
  });

  it("keeps a status change whose follow-up failed first in line, and throws for the job to be tried again", async () => {
    jest
      .spyOn(MonitorService, "getMonitorName")
      .mockRejectedValueOnce(new Error("database unavailable"));

    await expect(followUp()).rejects.toThrow("database unavailable");

    // Nothing after it went out of turn.
    expect(feedItem).not.toHaveBeenCalled();
    expect(valkey.members(LINE_KEY)).toEqual([
      OFFLINE_ID.toString(),
      ONLINE_ID.toString(),
    ]);
  });

  it("on the job's last attempt, leaves out a status change whose follow-up keeps failing, and the rest wait for the next job, a while later", async () => {
    jest
      .spyOn(MonitorService, "getMonitorName")
      .mockRejectedValueOnce(new Error("database unavailable"));

    const result: WaitingStatusChangesFollowedUp = await followUp({
      isFinalAttempt: true,
    });

    expect(result).toEqual({
      followedUp: 0,
      gone: 0,
      leftOut: 1,
      isMoreWaiting: true,
    });
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `status change ${OFFLINE_ID.toString()} was left out`,
      ),
      expect.anything(),
    );
    expect(valkey.members(LINE_KEY)).toEqual([ONLINE_ID.toString()]);

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob.mock.calls[0]![4]).toEqual(
      expect.objectContaining({ delayInMs: 60_000 }),
    );
  });

  it("stops at the job's deadline, and queues the monitor's next job for what still waits", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60_000),
    });

    feedItem.mockImplementation(async () => {
      // The job's time runs out while the first is posted.
      deadline.end();
    });

    const result: WaitingStatusChangesFollowedUp = await followUp({
      deadline: deadline,
    });

    expect(result.followedUp).toBe(1);
    expect(result.isMoreWaiting).toBe(true);
    expect(valkey.members(LINE_KEY)).toEqual([ONLINE_ID.toString()]);

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob.mock.calls[0]![4]).not.toHaveProperty("delayInMs");
  });

  it("follows up at most maxStatusChanges in a run, and queues the monitor's next job for the rest", async () => {
    const result: WaitingStatusChangesFollowedUp = await followUp({
      maxStatusChanges: 1,
    });

    expect(result.followedUp).toBe(1);
    expect(result.isMoreWaiting).toBe(true);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  it("does nothing when nothing waits", async () => {
    await MonitorStatusChangeFollowUp.remove(MONITOR_ID, OFFLINE_ID);
    await MonitorStatusChangeFollowUp.remove(MONITOR_ID, ONLINE_ID);

    expect(await followUp()).toEqual({
      followedUp: 0,
      gone: 0,
      leftOut: 0,
      isMoreWaiting: false,
    });
    expect(feedItem).not.toHaveBeenCalled();
    expect(bridge).not.toHaveBeenCalled();
  });

  it("throws when Valkey cannot be read, for the job to be tried again", async () => {
    isConnected = false;

    await expect(followUp()).rejects.toThrow("Valkey is not connected");
    expect(feedItem).not.toHaveBeenCalled();
  });
});
