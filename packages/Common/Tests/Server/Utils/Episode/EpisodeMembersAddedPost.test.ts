/*
 * ONE "ADDED" MESSAGE PER EPISODE PER WINDOW (EpisodeMembersAddedPost,
 * #12325, AC 3).
 *
 * Each alert or incident a grouping rule adds to an episode waits in the
 * episode's line, in Valkey, and the episode's job - on the follow-up
 * queue, a window later, one at a time per episode - writes one "added"
 * entry naming them all, and posts it once.
 *
 * Valkey is an in-memory stand-in (FakeFollowUpLineRedis) and the queue a
 * spy; EpisodeMembersAddedPostValkey.test.ts runs the line and its job on a
 * real Valkey and BullMQ.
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

import Queue, {
  QueueJob,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertEpisodeMemberService from "../../../../Server/Services/AlertEpisodeMemberService";
import IncidentEpisodeMemberService from "../../../../Server/Services/IncidentEpisodeMemberService";
import EpisodeMembersAddedPost, {
  EPISODE_MEMBERS_ADDED_POST_JOB,
  WaitingMembers,
  WaitingMembersPosted,
} from "../../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import logger from "../../../../Server/Utils/Logger";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../../TestingUtils/Redis/FakeFollowUpLineRedis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

type Mock = ReturnType<typeof jest.fn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const OTHER_EPISODE_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const FIRST_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SECOND_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const THIRD_ID: ObjectID = new ObjectID("66666666-6666-4666-8666-666666666666");

const ALERT_LINE_KEY: string = `episode-members-added-post:line:Alert:${EPISODE_ID.toString()}`;
const INCIDENT_LINE_KEY: string = `episode-members-added-post:line:Incident:${EPISODE_ID.toString()}`;
const ALERT_DEDUPLICATION_ID: string = `episode-members-added-post-alert-${EPISODE_ID.toString()}`;

const EARLIER: Date = new Date("2026-12-03T10:00:00.000Z");
const LATER: Date = new Date("2026-12-03T10:00:03.000Z");
const LATEST: Date = new Date("2026-12-03T10:00:06.000Z");

// The priority RecordCreatedFollowUp numbers the project's next job with.
const PROJECT_PRIORITY: number = 7;

const saved: { maxPerEntry: number } = {
  maxPerEntry: EpisodeMembersAddedPost.MAX_PER_ENTRY,
};

let valkey: FakeFollowUpLineRedis;
let isConnected: boolean;
let isEnabled: boolean;
let now: Date;
let addJob: SpyInstance<typeof Queue.addJob>;

// A rule's add, at a time.
async function addedAt(
  at: Date,
  recordIds: Array<ObjectID>,
  memberType: CreatedRecordType = CreatedRecordType.Alert,
  episodeId: ObjectID = EPISODE_ID,
): Promise<boolean> {
  now = at;

  return EpisodeMembersAddedPost.queue({
    memberType: memberType,
    projectId: PROJECT_ID,
    episodeId: episodeId,
    recordIds: recordIds,
  });
}

// What one post was handed, each time.
function recordingPost(): {
  posts: Array<WaitingMembers>;
  post: (waiting: WaitingMembers) => Promise<void>;
} {
  const posts: Array<WaitingMembers> = [];

  return {
    posts: posts,
    post: async (waiting: WaitingMembers): Promise<void> => {
      posts.push(waiting);
    },
  };
}

function idsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

// When the line says a record waiting in it was added, to the millisecond.
function addedAtOf(recordId: ObjectID): number | undefined {
  const score: number | undefined = valkey.sortedSets
    .get(ALERT_LINE_KEY)
    ?.get(recordId.toString());

  return score === undefined
    ? undefined
    : Math.floor(score / EpisodeMembersAddedPost.SCORES_PER_MS);
}

beforeEach(() => {
  valkey = new FakeFollowUpLineRedis();
  isConnected = true;
  isEnabled = true;
  now = EARLIER;

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });
  jest
    .spyOn(RecordCreatedFollowUp, "isEnabled")
    .mockImplementation((): boolean => {
      return isEnabled;
    });
  jest
    .spyOn(RecordCreatedFollowUp, "getPriority")
    .mockResolvedValue(PROJECT_PRIORITY);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation((): Date => {
    return now;
  });

  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(() => {
  EpisodeMembersAddedPost.MAX_PER_ENTRY = saved.maxPerEntry;
  jest.restoreAllMocks();
  (logger.warn as Mock).mockClear();
  (logger.error as Mock).mockClear();
});

describe("a record a grouping rule adds waits in its episode's line", () => {
  test("by its id, scored by when it was added, the line kept for a day - and the episode's job is queued a window later, one per episode", async () => {
    expect(await addedAt(EARLIER, [FIRST_ID])).toBe(true);

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([FIRST_ID.toString()]);
    expect(addedAtOf(FIRST_ID)).toBe(EARLIER.getTime());
    expect(valkey.expiries.get(ALERT_LINE_KEY)).toBe(
      EpisodeMembersAddedPost.LINE_TTL_SECONDS,
    );
    expect(EpisodeMembersAddedPost.LINE_TTL_SECONDS).toBe(24 * 60 * 60);

    expect(addJob).toHaveBeenCalledTimes(1);
    const [queueName, jobId, jobName, data, options] = addJob.mock
      .calls[0] as unknown as [string, string, string, JSONObject, JSONObject];

    expect(queueName).toBe(QueueName.RecordCreatedFollowUp);
    expect(jobId.startsWith(`${ALERT_DEDUPLICATION_ID}-`)).toBe(true);
    expect(jobName).toBe(EPISODE_MEMBERS_ADDED_POST_JOB);
    expect(data).toEqual({
      memberType: CreatedRecordType.Alert,
      episodeId: EPISODE_ID.toString(),
      projectId: PROJECT_ID.toString(),
      alertEpisodeId: EPISODE_ID.toString(),
    });
    expect(options).toEqual({
      skipExistenceCheck: true,
      attempts: EpisodeMembersAddedPost.JOB_ATTEMPTS,
      backoffDelayInMs: EpisodeMembersAddedPost.JOB_BACKOFF_MS,
      removeWhenDone: true,
      deduplication: {
        id: ALERT_DEDUPLICATION_ID,
        keepLastIfActive: true,
      },
      priority: PROJECT_PRIORITY,
      delayInMs: EpisodeMembersAddedPost.WINDOW_MS,
    });
    expect(EpisodeMembersAddedPost.WINDOW_MS).toBe(10_000);
  });

  test("records added together wait together; each add asks for the episode's one job - BullMQ keeps the one", async () => {
    await addedAt(EARLIER, [FIRST_ID, SECOND_ID]);
    await addedAt(LATER, [THIRD_ID]);

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([
      FIRST_ID.toString(),
      SECOND_ID.toString(),
      THIRD_ID.toString(),
    ]);

    const deduplicationIds: Array<unknown> = addJob.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[4] as { deduplication: { id: string } }).deduplication.id;
      },
    );
    expect(deduplicationIds).toEqual([
      ALERT_DEDUPLICATION_ID,
      ALERT_DEDUPLICATION_ID,
    ]);
  });

  test("one waiting already keeps its place: added again, it is not moved to the back", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    await addedAt(LATER, [SECOND_ID]);
    await addedAt(LATEST, [FIRST_ID]);

    expect(addedAtOf(FIRST_ID)).toBe(EARLIER.getTime());
    expect(valkey.members(ALERT_LINE_KEY)).toEqual([
      FIRST_ID.toString(),
      SECOND_ID.toString(),
    ]);
  });

  test("REGRESSION: records added within the same millisecond keep the order they were added in, not their ids' order - and are named in it", async () => {
    /*
     * A storm's adds, one after another, and an episode opening with
     * several: within one millisecond, in an order their ids do not sort
     * in. Scored by the millisecond alone, Valkey ordered them by id.
     */
    await addedAt(EARLIER, [THIRD_ID]);
    await addedAt(EARLIER, [FIRST_ID]);
    await addedAt(LATER, [SECOND_ID, THIRD_ID, FIRST_ID]);
    await addedAt(LATER, [
      new ObjectID("00000000-0000-4000-8000-000000000001"),
    ]);

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([
      THIRD_ID.toString(),
      FIRST_ID.toString(),
      SECOND_ID.toString(),
      "00000000-0000-4000-8000-000000000001",
    ]);
    expect(addedAtOf(THIRD_ID)).toBe(EARLIER.getTime());
    expect(addedAtOf(FIRST_ID)).toBe(EARLIER.getTime());
    expect(addedAtOf(SECOND_ID)).toBe(LATER.getTime());

    const { posts, post } = recordingPost();
    await EpisodeMembersAddedPost.postWaiting({
      memberType: CreatedRecordType.Alert,
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      post: post,
    });

    expect(idsOf(posts[0]!.recordIds)).toEqual([
      THIRD_ID.toString(),
      FIRST_ID.toString(),
      SECOND_ID.toString(),
      "00000000-0000-4000-8000-000000000001",
    ]);
    expect(posts[0]!.firstAddedAt).toEqual(EARLIER);
  });

  test("each episode has its own line and job, and an incident episode's are not an alert episode's", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    await addedAt(
      EARLIER,
      [SECOND_ID],
      CreatedRecordType.Alert,
      OTHER_EPISODE_ID,
    );
    await addedAt(EARLIER, [THIRD_ID], CreatedRecordType.Incident);

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([FIRST_ID.toString()]);
    expect(
      valkey.members(
        EpisodeMembersAddedPost.getLineKey(
          CreatedRecordType.Alert,
          OTHER_EPISODE_ID,
        ),
      ),
    ).toEqual([SECOND_ID.toString()]);
    expect(valkey.members(INCIDENT_LINE_KEY)).toEqual([THIRD_ID.toString()]);

    const jobs: Array<{ deduplication: { id: string }; data: JSONObject }> =
      addJob.mock.calls.map((call: Array<unknown>) => {
        return {
          deduplication: (call[4] as { deduplication: { id: string } })
            .deduplication,
          data: call[3] as JSONObject,
        };
      });

    expect(
      new Set(
        jobs.map((job: { deduplication: { id: string } }): string => {
          return job.deduplication.id;
        }),
      ).size,
    ).toBe(3);
    expect(jobs[2]!.deduplication.id).toBe(
      `episode-members-added-post-incident-${EPISODE_ID.toString()}`,
    );
    expect(jobs[2]!.data).toEqual({
      memberType: CreatedRecordType.Incident,
      episodeId: EPISODE_ID.toString(),
      projectId: PROJECT_ID.toString(),
      incidentEpisodeId: EPISODE_ID.toString(),
    });
  });

  test("none added: nothing to wait for, nothing queued", async () => {
    expect(await addedAt(EARLIER, [])).toBe(true);

    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });
});

describe("when the line cannot take them, their entry is written where they were added (false)", () => {
  test("the follow-up queue turned off (RECORD_CREATED_FOLLOW_UP_IN_QUEUE=false): nothing is written to Valkey or queued", async () => {
    isEnabled = false;

    expect(await addedAt(EARLIER, [FIRST_ID])).toBe(false);

    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("Valkey not connected: nothing queued", async () => {
    isConnected = false;

    expect(await addedAt(EARLIER, [FIRST_ID])).toBe(false);

    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("Valkey refuses the line: nothing queued, and it is logged", async () => {
    valkey.failing.add("zadd");

    expect(await addedAt(EARLIER, [FIRST_ID])).toBe(false);

    expect(addJob).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not put 1 alert(s) in episode ${EPISODE_ID.toString()}'s "added" line`,
      ),
      expect.objectContaining({
        projectId: PROJECT_ID.toString(),
        alertEpisodeId: EPISODE_ID.toString(),
      }),
    );
  });

  test("the queue refuses the job: they are taken out of the line again, so the episode's next job does not name them a second time", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    addJob.mockRejectedValueOnce(new Error("Valkey is gone"));

    expect(await addedAt(LATER, [SECOND_ID, THIRD_ID])).toBe(false);

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([FIRST_ID.toString()]);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not queue episode ${EPISODE_ID.toString()}'s "added" job`,
      ),
      expect.anything(),
    );
  });

  test("never throws: should taking them out fail too, it is logged", async () => {
    addJob.mockRejectedValueOnce(new Error("Valkey is gone"));
    valkey.failing.add("zrem");

    await expect(addedAt(EARLIER, [FIRST_ID])).resolves.toBe(false);

    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Could not take 1 alert(s) out of episode ${EPISODE_ID.toString()}'s "added" line`,
      ),
      expect.anything(),
    );
  });
});

describe("the episode's job names every record waiting, in one entry", () => {
  test("earliest first, filed when the first was added - and the line is gone", async () => {
    await addedAt(LATER, [SECOND_ID]);
    await addedAt(EARLIER, [FIRST_ID]);
    await addedAt(LATEST, [THIRD_ID]);
    addJob.mockClear();

    const { posts, post } = recordingPost();
    const posted: WaitingMembersPosted =
      await EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: post,
      });

    expect(posts).toHaveLength(1);
    expect(idsOf(posts[0]!.recordIds)).toEqual(
      idsOf([FIRST_ID, SECOND_ID, THIRD_ID]),
    );
    expect(posts[0]!.firstAddedAt).toEqual(EARLIER);
    expect(posted).toEqual({ posted: 3, isMoreWaiting: false });
    expect(valkey.sortedSets.has(ALERT_LINE_KEY)).toBe(false);

    // Nothing left: no next job.
    expect(addJob).not.toHaveBeenCalled();
  });

  test("at most MAX_PER_ENTRY in one entry: the rest get the episode's next job, a window later", async () => {
    EpisodeMembersAddedPost.MAX_PER_ENTRY = 2;
    await addedAt(EARLIER, [FIRST_ID]);
    await addedAt(LATER, [SECOND_ID]);
    await addedAt(LATEST, [THIRD_ID]);
    addJob.mockClear();

    const { posts, post } = recordingPost();
    const posted: WaitingMembersPosted =
      await EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: post,
      });

    expect(idsOf(posts[0]!.recordIds)).toEqual(idsOf([FIRST_ID, SECOND_ID]));
    expect(posted).toEqual({ posted: 2, isMoreWaiting: true });
    expect(valkey.members(ALERT_LINE_KEY)).toEqual([THIRD_ID.toString()]);

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob.mock.calls[0]![2]).toBe(EPISODE_MEMBERS_ADDED_POST_JOB);
    expect(addJob.mock.calls[0]![4]).toEqual(
      expect.objectContaining({
        deduplication: { id: ALERT_DEDUPLICATION_ID, keepLastIfActive: true },
        delayInMs: EpisodeMembersAddedPost.WINDOW_MS,
      }),
    );
  });

  test("one added while the entry is written is not taken out with the rest: the episode's next job names it", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    addJob.mockClear();

    const posts: Array<WaitingMembers> = [];
    const posted: WaitingMembersPosted =
      await EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: async (waiting: WaitingMembers): Promise<void> => {
          posts.push(waiting);
          // A rule adds another while Slack is slow.
          await addedAt(LATER, [SECOND_ID]);
        },
      });

    expect(idsOf(posts[0]!.recordIds)).toEqual(idsOf([FIRST_ID]));
    expect(posted).toEqual({ posted: 1, isMoreWaiting: true });
    expect(valkey.members(ALERT_LINE_KEY)).toEqual([SECOND_ID.toString()]);

    // Its own add asked for the job, and so did the job that saw it.
    expect(addJob).toHaveBeenCalledTimes(2);
  });

  test("REGRESSION: a post that throws leaves every one of them in the line, for BullMQ's retry to name", async () => {
    await addedAt(EARLIER, [FIRST_ID, SECOND_ID]);

    await expect(
      EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: async (): Promise<void> => {
          throw new Error("the worker stopped");
        },
      }),
    ).rejects.toThrow("the worker stopped");

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([
      FIRST_ID.toString(),
      SECOND_ID.toString(),
    ]);
  });

  test("nothing waiting: nothing is posted", async () => {
    const { posts, post } = recordingPost();

    await expect(
      EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: post,
      }),
    ).resolves.toEqual({ posted: 0, isMoreWaiting: false });

    expect(posts).toEqual([]);
  });

  test("what is no id is taken out of the line unnamed, and logged; the rest are named", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    await valkey.zadd(ALERT_LINE_KEY, LATER.getTime(), "not-an-id");

    const { posts, post } = recordingPost();
    await EpisodeMembersAddedPost.postWaiting({
      memberType: CreatedRecordType.Alert,
      projectId: PROJECT_ID,
      episodeId: EPISODE_ID,
      post: post,
    });

    expect(idsOf(posts[0]!.recordIds)).toEqual(idsOf([FIRST_ID]));
    expect(valkey.sortedSets.has(ALERT_LINE_KEY)).toBe(false);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(`held "not-an-id", which is no alert id`),
      expect.anything(),
    );
  });

  test("Valkey not connected: throws, for BullMQ to try again", async () => {
    isConnected = false;

    await expect(
      EpisodeMembersAddedPost.postWaiting({
        memberType: CreatedRecordType.Alert,
        projectId: PROJECT_ID,
        episodeId: EPISODE_ID,
        post: recordingPost().post,
      }),
    ).rejects.toThrow("Valkey is not connected");
  });
});

describe("the follow-up queue's worker runs an episode's job (RecordCreatedFollowUpRun)", () => {
  function episodeJob(data: {
    memberType?: unknown;
    episodeId?: unknown;
    projectId?: unknown;
    attemptsMade?: number;
  }): QueueJob {
    return {
      name: EPISODE_MEMBERS_ADDED_POST_JOB,
      data: {
        memberType: data.memberType,
        episodeId: data.episodeId,
        projectId: data.projectId,
      },
      opts: { attempts: EpisodeMembersAddedPost.JOB_ATTEMPTS },
      attemptsMade: data.attemptsMade || 0,
    } as unknown as QueueJob;
  }

  test.each([
    {
      memberType: CreatedRecordType.Alert,
      lineKey: ALERT_LINE_KEY,
      expected: (): JSONObject => {
        return {
          projectId: PROJECT_ID,
          alertEpisodeId: EPISODE_ID,
          alertIds: [FIRST_ID, SECOND_ID],
          addedByUserId: undefined,
          postedAt: EARLIER,
        } as unknown as JSONObject;
      },
    },
    {
      memberType: CreatedRecordType.Incident,
      lineKey: INCIDENT_LINE_KEY,
      expected: (): JSONObject => {
        return {
          projectId: PROJECT_ID,
          incidentEpisodeId: EPISODE_ID,
          incidentIds: [FIRST_ID, SECOND_ID],
          addedByUserId: undefined,
          postedAt: EARLIER,
        } as unknown as JSONObject;
      },
    },
  ])(
    "$memberType episode: one entry through its member service, by nobody - the rule added them - filed when the first was added",
    async (each: {
      memberType: CreatedRecordType;
      lineKey: string;
      expected: () => JSONObject;
    }) => {
      const writeEntry: Mock = (each.memberType === CreatedRecordType.Alert
        ? jest
            .spyOn(AlertEpisodeMemberService, "createAlertsAddedFeedItem")
            .mockResolvedValue(undefined)
        : jest
            .spyOn(IncidentEpisodeMemberService, "createIncidentsAddedFeedItem")
            .mockResolvedValue(undefined)) as unknown as Mock;

      await addedAt(EARLIER, [FIRST_ID], each.memberType);
      await addedAt(LATER, [SECOND_ID], each.memberType);

      await RecordCreatedFollowUpRun.run(
        episodeJob({
          memberType: each.memberType,
          episodeId: EPISODE_ID.toString(),
          projectId: PROJECT_ID.toString(),
        }),
      );

      expect(writeEntry).toHaveBeenCalledTimes(1);
      expect(JSON.parse(JSON.stringify(writeEntry.mock.calls[0]![0]))).toEqual(
        JSON.parse(JSON.stringify(each.expected())),
      );
      expect(
        (writeEntry.mock.calls[0]![0] as { postedAt: Date }).postedAt,
      ).toEqual(EARLIER);
      expect(valkey.sortedSets.has(each.lineKey)).toBe(false);
    },
  );

  test("a job that does not say which episode it is for is dropped, and logged", async () => {
    const writeEntry: Mock = jest
      .spyOn(AlertEpisodeMemberService, "createAlertsAddedFeedItem")
      .mockResolvedValue(undefined as never) as unknown as Mock;

    for (const data of [
      {
        memberType: "Monitor",
        episodeId: EPISODE_ID.toString(),
        projectId: PROJECT_ID.toString(),
      },
      { memberType: CreatedRecordType.Alert, projectId: PROJECT_ID.toString() },
      { memberType: CreatedRecordType.Alert, episodeId: EPISODE_ID.toString() },
    ]) {
      await expect(
        RecordCreatedFollowUpRun.run(episodeJob(data)),
      ).resolves.toBeUndefined();
    }

    expect(writeEntry).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      `${EPISODE_MEMBERS_ADDED_POST_JOB}: a job that does not say which episode it is for was dropped.`,
    );
  });

  test("a run that fails throws, for BullMQ to run it again, with the records still waiting", async () => {
    jest
      .spyOn(AlertEpisodeMemberService, "createAlertsAddedFeedItem")
      .mockResolvedValue(undefined as never);
    await addedAt(EARLIER, [FIRST_ID]);
    addJob.mockClear();
    valkey.failing.add("zrange");

    await expect(
      RecordCreatedFollowUpRun.run(
        episodeJob({
          memberType: CreatedRecordType.Alert,
          episodeId: EPISODE_ID.toString(),
          projectId: PROJECT_ID.toString(),
          attemptsMade: 0,
        }),
      ),
    ).rejects.toThrow("zrange failed");

    expect(valkey.members(ALERT_LINE_KEY)).toEqual([FIRST_ID.toString()]);
    expect(addJob).not.toHaveBeenCalled();
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("failed, and is run again later"),
      expect.anything(),
    );
  });

  test("its last attempt failing first queues the episode's next job, a while later, so the records waiting are not left without one", async () => {
    await addedAt(EARLIER, [FIRST_ID]);
    addJob.mockClear();
    valkey.failing.add("zrange");

    await expect(
      RecordCreatedFollowUpRun.run(
        episodeJob({
          memberType: CreatedRecordType.Alert,
          episodeId: EPISODE_ID.toString(),
          projectId: PROJECT_ID.toString(),
          attemptsMade: EpisodeMembersAddedPost.JOB_ATTEMPTS - 1,
        }),
      ),
    ).rejects.toThrow("zrange failed");

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob.mock.calls[0]![2]).toBe(EPISODE_MEMBERS_ADDED_POST_JOB);
    expect(addJob.mock.calls[0]![4]).toEqual(
      expect.objectContaining({
        deduplication: { id: ALERT_DEDUPLICATION_ID, keepLastIfActive: true },
        delayInMs: EpisodeMembersAddedPost.RETRY_LATER_MS,
      }),
    );
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("failed, for the last time"),
      expect.anything(),
    );
  });
});
