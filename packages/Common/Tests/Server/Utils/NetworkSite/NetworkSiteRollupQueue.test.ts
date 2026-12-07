/*
 * The network site rollup queue (NetworkSiteRollupQueue, #12355): a status
 * change marks its sites' rollups due, in a set per project in Valkey, and
 * queues the project's rollup job, one at a time per project. The job takes
 * every site due at once and keeps them taken until it has rolled them up.
 *
 * Valkey is an in-memory stand-in (FakeSiteRollupRedis) and the queue a
 * spy. NetworkSiteRollupQueueValkey.test.ts runs the queue against a real
 * Valkey and BullMQ, and NetworkSiteRollupCoalescing.test.ts the bridge
 * and the job against the rollup engine.
 */

jest.mock("../../../../Server/Utils/Logger", () => {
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

import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import NetworkSiteRollupQueue, {
  NETWORK_SITE_ROLLUP_JOB,
} from "../../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import ObjectID from "../../../../Types/ObjectID";
import FakeSiteRollupRedis from "../../TestingUtils/Redis/FakeSiteRollupRedis";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "12355aaa-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12355aaa-0000-4000-8000-000000000002",
);
const STORE_ID: ObjectID = new ObjectID("12355aaa-0000-4000-8000-0000000000a1");
const OTHER_STORE_ID: ObjectID = new ObjectID(
  "12355aaa-0000-4000-8000-0000000000a2",
);
const THIRD_STORE_ID: ObjectID = new ObjectID(
  "12355aaa-0000-4000-8000-0000000000a3",
);

const DUE_KEY: string = `network-site-rollup:{${PROJECT_ID.toString()}}:due`;
const TAKEN_KEY: string = `network-site-rollup:{${PROJECT_ID.toString()}}:taken`;
// The stale-rollup sweep's sites, each to be rolled up by itself (#12374).
const DUE_ALONE_KEY: string = `network-site-rollup:{${PROJECT_ID.toString()}}:due-alone`;
const TAKEN_ALONE_KEY: string = `network-site-rollup:{${PROJECT_ID.toString()}}:taken-alone`;
const DAY_IN_SECONDS: number = 24 * 60 * 60;

let valkey: FakeSiteRollupRedis;
let isConnected: boolean;
let addJob: jest.SpyInstance;

function ids(siteIds: Array<ObjectID>): Array<string> {
  return siteIds
    .map((siteId: ObjectID): string => {
      return siteId.toString();
    })
    .sort();
}

beforeEach(() => {
  valkey = new FakeSiteRollupRedis();
  isConnected = true;

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });

  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("NetworkSiteRollupQueue - the keys", () => {
  it("keeps a project's due and taken sites under one hash tag, the project", () => {
    expect(NetworkSiteRollupQueue.getDueKey(PROJECT_ID)).toBe(DUE_KEY);
    expect(NetworkSiteRollupQueue.getTakenKey(PROJECT_ID)).toBe(TAKEN_KEY);
    expect(NetworkSiteRollupQueue.getDueKey(OTHER_PROJECT_ID)).not.toBe(
      DUE_KEY,
    );
  });

  it("keeps the sites to roll up by themselves under the same hash tag, apart", () => {
    expect(NetworkSiteRollupQueue.getDueAloneKey(PROJECT_ID)).toBe(
      DUE_ALONE_KEY,
    );
    expect(NetworkSiteRollupQueue.getTakenAloneKey(PROJECT_ID)).toBe(
      TAKEN_ALONE_KEY,
    );
  });
});

/*
 * The stale-rollup sweep's sites (#12374) are each due by themselves, as
 * each site above them is: marked apart, taken apart, put back apart. A
 * worker from before these keys takes none of them.
 */
describe("NetworkSiteRollupQueue: sites to roll up by themselves", () => {
  it("marks them apart from the sites to roll up with the sites above them, and queues the project's job", async () => {
    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [STORE_ID, OTHER_STORE_ID],
        alone: true,
      }),
    ).toBe(true);

    expect(valkey.members(DUE_ALONE_KEY)).toEqual(
      ids([STORE_ID, OTHER_STORE_ID]),
    );
    expect(valkey.expiries.get(DUE_ALONE_KEY)).toBe(DAY_IN_SECONDS);
    expect(valkey.sets.has(DUE_KEY)).toBe(false);
    expect(valkey.calls).toEqual(["exec", "sadd", "expire"]);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  it("takes them apart: takeDueSites leaves them, takeDueSitesAlone takes them all, in one MULTI", async () => {
    await NetworkSiteRollupQueue.markDue({
      projectId: PROJECT_ID,
      siteIds: [STORE_ID],
    });
    await NetworkSiteRollupQueue.markDue({
      projectId: PROJECT_ID,
      siteIds: [OTHER_STORE_ID, THIRD_STORE_ID],
      alone: true,
    });

    expect(ids(await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID))).toEqual(
      ids([STORE_ID]),
    );

    valkey.calls.length = 0;

    expect(
      ids(await NetworkSiteRollupQueue.takeDueSitesAlone(PROJECT_ID)),
    ).toEqual(ids([OTHER_STORE_ID, THIRD_STORE_ID]));
    expect(valkey.calls).toEqual([
      "exec",
      "sunionstore",
      "del",
      "expire",
      "smembers",
    ]);
    expect(valkey.sets.has(DUE_ALONE_KEY)).toBe(false);
    expect(valkey.members(TAKEN_ALONE_KEY)).toEqual(
      ids([OTHER_STORE_ID, THIRD_STORE_ID]),
    );
    expect(valkey.expiries.get(TAKEN_ALONE_KEY)).toBe(DAY_IN_SECONDS);
  });

  it("takes those a run before took and did not see through, with those due since", async () => {
    await valkey.sadd(TAKEN_ALONE_KEY, STORE_ID.toString());
    await valkey.sadd(DUE_ALONE_KEY, OTHER_STORE_ID.toString());

    expect(
      ids(await NetworkSiteRollupQueue.takeDueSitesAlone(PROJECT_ID)),
    ).toEqual(ids([STORE_ID, OTHER_STORE_ID]));
  });

  it("finish is done with both, and puts each not reached back as it was marked", async () => {
    await valkey.sadd(DUE_KEY, STORE_ID.toString());
    await valkey.sadd(
      DUE_ALONE_KEY,
      OTHER_STORE_ID.toString(),
      THIRD_STORE_ID.toString(),
    );
    await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID);
    await NetworkSiteRollupQueue.takeDueSitesAlone(PROJECT_ID);
    valkey.calls.length = 0;

    await NetworkSiteRollupQueue.finish({
      projectId: PROJECT_ID,
      notReached: [STORE_ID],
      notReachedAlone: [THIRD_STORE_ID],
    });

    expect(valkey.calls).toEqual([
      "exec",
      "sadd",
      "expire",
      "sadd",
      "expire",
      "del",
    ]);
    expect(valkey.sets.has(TAKEN_KEY)).toBe(false);
    expect(valkey.sets.has(TAKEN_ALONE_KEY)).toBe(false);
    expect(valkey.members(DUE_KEY)).toEqual([STORE_ID.toString()]);
    expect(valkey.members(DUE_ALONE_KEY)).toEqual([THIRD_STORE_ID.toString()]);
    expect(valkey.expiries.get(DUE_ALONE_KEY)).toBe(DAY_IN_SECONDS);
  });

  it("finish with nothing left over is done with both taken sets", async () => {
    await valkey.sadd(DUE_ALONE_KEY, STORE_ID.toString());
    await NetworkSiteRollupQueue.takeDueSitesAlone(PROJECT_ID);

    await NetworkSiteRollupQueue.finish({
      projectId: PROJECT_ID,
      notReached: [],
    });

    expect(valkey.sets.has(TAKEN_ALONE_KEY)).toBe(false);
    expect(valkey.sets.has(DUE_ALONE_KEY)).toBe(false);
  });

  it("throws when Valkey is not connected, for BullMQ to run the job again", async () => {
    isConnected = false;

    await expect(
      NetworkSiteRollupQueue.takeDueSitesAlone(PROJECT_ID),
    ).rejects.toThrow("Valkey is not connected");
  });
});

describe("NetworkSiteRollupQueue.markDue", () => {
  it("marks the sites due, for a day from the last mark, in one MULTI, and queues the project's job", async () => {
    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [STORE_ID, OTHER_STORE_ID],
      }),
    ).toBe(true);

    expect(valkey.members(DUE_KEY)).toEqual(ids([STORE_ID, OTHER_STORE_ID]));
    expect(valkey.expiries.get(DUE_KEY)).toBe(DAY_IN_SECONDS);
    expect(valkey.calls).toEqual(["exec", "sadd", "expire"]);

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob).toHaveBeenCalledWith(
      QueueName.Worker,
      expect.stringMatching(
        new RegExp(`^network-site-rollup-${PROJECT_ID.toString()}-[0-9a-f-]+$`),
      ),
      NETWORK_SITE_ROLLUP_JOB,
      { projectId: PROJECT_ID.toString() },
      {
        skipExistenceCheck: true,
        attempts: 3,
        backoffDelayInMs: 5000,
        removeWhenDone: true,
        deduplication: {
          id: `network-site-rollup-${PROJECT_ID.toString()}`,
          keepLastIfActive: true,
        },
        // The burst it gathers.
        delayInMs: 5000,
      },
    );
  });

  it("queues every mark's job under its project's one deduplication id, with an id of its own", async () => {
    await NetworkSiteRollupQueue.markDue({
      projectId: PROJECT_ID,
      siteIds: [STORE_ID],
    });
    await NetworkSiteRollupQueue.markDue({
      projectId: PROJECT_ID,
      siteIds: [STORE_ID],
    });
    await NetworkSiteRollupQueue.markDue({
      projectId: OTHER_PROJECT_ID,
      siteIds: [OTHER_STORE_ID],
    });

    const jobIds: Array<string> = addJob.mock.calls.map(
      (call: Array<unknown>): string => {
        return call[1] as string;
      },
    );
    const deduplicationIds: Array<string> = addJob.mock.calls.map(
      (call: Array<unknown>): string => {
        return (call[4] as { deduplication: { id: string } }).deduplication.id;
      },
    );

    expect(new Set(jobIds).size).toBe(3);
    expect(deduplicationIds).toEqual([
      `network-site-rollup-${PROJECT_ID.toString()}`,
      `network-site-rollup-${PROJECT_ID.toString()}`,
      `network-site-rollup-${OTHER_PROJECT_ID.toString()}`,
    ]);
    // A site marked twice is due once.
    expect(valkey.members(DUE_KEY)).toEqual([STORE_ID.toString()]);
  });

  it("marks nothing and queues nothing for no site", async () => {
    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [],
      }),
    ).toBe(true);

    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("says the sites are to be rolled up where they changed when Valkey is not connected", async () => {
    isConnected = false;

    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [STORE_ID],
      }),
    ).toBe(false);

    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("says so too, with a warning and no job, when the mark fails", async () => {
    valkey.failing.add("sadd");

    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [STORE_ID],
      }),
    ).toBe(false);

    expect(addJob).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("they are rolled up now instead"),
      { projectId: PROJECT_ID.toString() },
    );
  });

  it("says so when the job cannot be queued, and the mark stays for the project's next job", async () => {
    addJob.mockRejectedValue(new Error("queue is down"));

    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: PROJECT_ID,
        siteIds: [STORE_ID],
      }),
    ).toBe(false);

    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not queue the network site rollup job of project ${PROJECT_ID.toString()}`,
      ),
      { projectId: PROJECT_ID.toString() },
    );
    expect(valkey.members(DUE_KEY)).toEqual([STORE_ID.toString()]);
  });
});

describe("NetworkSiteRollupQueue.takeDueSites and finish", () => {
  it("takes every site due at once, in one MULTI, and keeps them taken for a day", async () => {
    await valkey.sadd(DUE_KEY, STORE_ID.toString(), OTHER_STORE_ID.toString());
    valkey.calls.length = 0;

    const taken: Array<ObjectID> =
      await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID);

    expect(ids(taken)).toEqual(ids([STORE_ID, OTHER_STORE_ID]));
    expect(valkey.calls).toEqual([
      "exec",
      "sunionstore",
      "del",
      "expire",
      "smembers",
    ]);
    expect(valkey.sets.has(DUE_KEY)).toBe(false);
    expect(valkey.members(TAKEN_KEY)).toEqual(ids([STORE_ID, OTHER_STORE_ID]));
    expect(valkey.expiries.get(TAKEN_KEY)).toBe(DAY_IN_SECONDS);
  });

  it("takes nothing when nothing is due", async () => {
    expect(await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID)).toEqual([]);
    expect(valkey.sets.has(TAKEN_KEY)).toBe(false);
  });

  it("takes the sites a run before took and did not see through with those due since", async () => {
    // A worker stopped part way through these.
    await valkey.sadd(TAKEN_KEY, STORE_ID.toString());
    await valkey.sadd(DUE_KEY, OTHER_STORE_ID.toString());

    expect(ids(await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID))).toEqual(
      ids([STORE_ID, OTHER_STORE_ID]),
    );
  });

  it("leaves a site marked while the job runs due, for the job after it", async () => {
    await valkey.sadd(DUE_KEY, STORE_ID.toString());

    await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID);

    // Marked again while the taken one is rolled up.
    await NetworkSiteRollupQueue.markDue({
      projectId: PROJECT_ID,
      siteIds: [STORE_ID],
    });

    await NetworkSiteRollupQueue.finish({
      projectId: PROJECT_ID,
      notReached: [],
    });

    expect(valkey.members(DUE_KEY)).toEqual([STORE_ID.toString()]);
    expect(valkey.sets.has(TAKEN_KEY)).toBe(false);
  });

  it("is done with the taken sites, and puts those not reached back, due", async () => {
    await valkey.sadd(
      DUE_KEY,
      STORE_ID.toString(),
      OTHER_STORE_ID.toString(),
      THIRD_STORE_ID.toString(),
    );
    await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID);
    valkey.calls.length = 0;

    await NetworkSiteRollupQueue.finish({
      projectId: PROJECT_ID,
      notReached: [THIRD_STORE_ID],
    });

    expect(valkey.calls).toEqual(["exec", "sadd", "expire", "del"]);
    expect(valkey.sets.has(TAKEN_KEY)).toBe(false);
    expect(valkey.members(DUE_KEY)).toEqual([THIRD_STORE_ID.toString()]);
    expect(valkey.expiries.get(DUE_KEY)).toBe(DAY_IN_SECONDS);
  });

  it("keeps the taken sites when it cannot finish, so the job run again rolls them up", async () => {
    await valkey.sadd(DUE_KEY, STORE_ID.toString());
    await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID);
    valkey.failing.add("del");

    await expect(
      NetworkSiteRollupQueue.finish({ projectId: PROJECT_ID, notReached: [] }),
    ).rejects.toThrow("del failed");

    valkey.failing.clear();

    expect(ids(await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID))).toEqual([
      STORE_ID.toString(),
    ]);
  });

  it("throws when Valkey is not connected, for BullMQ to run the job again", async () => {
    isConnected = false;

    await expect(
      NetworkSiteRollupQueue.takeDueSites(PROJECT_ID),
    ).rejects.toThrow("Valkey is not connected");
    await expect(
      NetworkSiteRollupQueue.finish({ projectId: PROJECT_ID, notReached: [] }),
    ).rejects.toThrow("Valkey is not connected");
  });

  it("throws when the take fails, and the next take still has the sites", async () => {
    await valkey.sadd(DUE_KEY, STORE_ID.toString());
    valkey.failing.add("smembers");

    await expect(
      NetworkSiteRollupQueue.takeDueSites(PROJECT_ID),
    ).rejects.toThrow("smembers failed");

    // The rest of the MULTI ran: the site is taken, and the next take has it.
    valkey.failing.clear();

    expect(ids(await NetworkSiteRollupQueue.takeDueSites(PROJECT_ID))).toEqual([
      STORE_ID.toString(),
    ]);
  });
});

describe("NetworkSiteRollupQueue.queueJob", () => {
  it("queues the next run at once when asked, as an out-of-time run does", async () => {
    await NetworkSiteRollupQueue.queueJob({
      projectId: PROJECT_ID,
      delayInMs: 0,
    });

    const options: Record<string, unknown> = addJob.mock.calls[0]![4];

    expect(options["delayInMs"]).toBeUndefined();
    expect(options["deduplication"]).toEqual({
      id: `network-site-rollup-${PROJECT_ID.toString()}`,
      keepLastIfActive: true,
    });
  });
});
