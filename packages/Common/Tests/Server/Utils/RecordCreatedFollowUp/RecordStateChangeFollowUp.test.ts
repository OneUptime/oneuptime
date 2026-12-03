/*
 * A record's state-change follow-up line (RecordStateChangeFollowUp, #12321):
 * an incident's or alert's state change made while a monitor's result is
 * evaluated, whose feed entry posts to Slack, Microsoft Teams and
 * Mattermost, waits in its record's line, in Valkey, with what it posts,
 * for the record's follow-up job - so the evaluation, which holds the
 * monitor's lock, does not wait for a slow workspace.
 *
 * Valkey is an in-memory stand-in (FakeFollowUpLineRedis) and the queue a
 * spy; RecordStateChangeFollowUpValkey.test.ts runs the line and its job on
 * a real Valkey and BullMQ.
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
import MonitorStatusChangeFollowUp from "../../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordStateChangeFollowUp, {
  QueuedStateChange,
  RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
  WaitingStateChangesPosted,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import FakeFollowUpLineRedis from "../../TestingUtils/Redis/FakeFollowUpLineRedis";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ALERT_ID: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");
const FIRST_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SECOND_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const THIRD_ID: ObjectID = new ObjectID("66666666-6666-4666-8666-666666666666");

const LINE_KEY: string = `record-state-change-follow-up:line:Incident:${INCIDENT_ID.toString()}`;
const ALERT_LINE_KEY: string = `record-state-change-follow-up:line:Alert:${ALERT_ID.toString()}`;
const DEDUPLICATION_ID: string = `record-state-change-follow-up-incident-${INCIDENT_ID.toString()}`;

const EARLIER: Date = new Date("2026-12-03T10:00:00.000Z");
const LATER: Date = new Date("2026-12-03T10:00:30.000Z");
const LATEST: Date = new Date("2026-12-03T10:01:00.000Z");

// The priority RecordCreatedFollowUp numbers the project's next job with.
const PROJECT_PRIORITY: number = 7;

const saved: {
  maxPostedPerJob: number;
  runForAtMostMs: number;
} = {
  maxPostedPerJob: RecordStateChangeFollowUp.MAX_POSTED_PER_JOB,
  runForAtMostMs: RecordStateChangeFollowUp.RUN_FOR_AT_MOST_MS,
};

let valkey: FakeFollowUpLineRedis;
let isConnected: boolean;
let addJob: jest.SpyInstance;

function post(name: string): JSONObject {
  return { feedInfoInMarkdown: `Changed to **${name}**` };
}

function stateChange(
  data: Partial<QueuedStateChange> & { stateChangeId: ObjectID },
): QueuedStateChange {
  return {
    recordType: CreatedRecordType.Incident,
    recordId: INCIDENT_ID,
    projectId: PROJECT_ID,
    startsAt: EARLIER,
    postsToWorkspace: true,
    post: post("Resolved"),
    ...data,
  };
}

function inEvaluation<T>(work: () => Promise<T>): Promise<T> {
  return MonitorStatusChangeFollowUp.runInEvaluation(work);
}

// What waits in the incident's line: each member's state change and post.
function waiting(key: string = LINE_KEY): Array<JSONObject> {
  return valkey.members(key).map((member: string): JSONObject => {
    return JSON.parse(member) as JSONObject;
  });
}

// Queues each, in an evaluation, in the order given.
async function queuedInEvaluation(
  ...stateChanges: Array<QueuedStateChange>
): Promise<void> {
  await inEvaluation(async () => {
    for (const each of stateChanges) {
      expect(await RecordStateChangeFollowUp.queue(each)).toBe(true);
    }
  });
  addJob.mockClear();
}

beforeEach(() => {
  valkey = new FakeFollowUpLineRedis();
  isConnected = true;

  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return valkey as unknown as ClientType;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isConnected;
  });
  jest
    .spyOn(RecordCreatedFollowUp, "getPriority")
    .mockResolvedValue(PROJECT_PRIORITY);

  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(() => {
  RecordStateChangeFollowUp.MAX_POSTED_PER_JOB = saved.maxPostedPerJob;
  RecordStateChangeFollowUp.RUN_FOR_AT_MOST_MS = saved.runForAtMostMs;
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("RecordStateChangeFollowUp.queue - a state change made while a result is evaluated", () => {
  it("waits in its record's line with what it posts, and its record's job is queued - on the follow-up queue, one at a time per record, in its project's place", async () => {
    const isQueued: boolean = await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      );
    });

    expect(isQueued).toBe(true);
    expect(waiting()).toEqual([
      {
        stateChangeId: FIRST_ID.toString(),
        projectId: PROJECT_ID.toString(),
        post: post("Resolved"),
      },
    ]);
    expect(
      valkey.sortedSets.get(LINE_KEY)?.get(valkey.members(LINE_KEY)[0]!),
    ).toBe(EARLIER.getTime());
    // Re-armed for a day with every add, in the same MULTI: no EXISTS asked.
    expect(valkey.expiries.get(LINE_KEY)).toBe(24 * 60 * 60);
    expect(valkey.calls).toEqual(["exec", "zadd", "expire"]);

    expect(addJob).toHaveBeenCalledTimes(1);
    const [queueName, jobId, jobName, data, options] = addJob.mock.calls[0] as [
      QueueName,
      string,
      string,
      JSONObject,
      JSONObject,
    ];
    expect(queueName).toBe(QueueName.RecordCreatedFollowUp);
    expect(jobId.startsWith(`${DEDUPLICATION_ID}-`)).toBe(true);
    expect(jobName).toBe(RECORD_STATE_CHANGE_FOLLOW_UP_JOB);
    expect(data).toEqual({
      recordType: CreatedRecordType.Incident,
      recordId: INCIDENT_ID.toString(),
      projectId: PROJECT_ID.toString(),
      incidentId: INCIDENT_ID.toString(),
    });
    expect(options).toEqual({
      skipExistenceCheck: true,
      attempts: RecordStateChangeFollowUp.JOB_ATTEMPTS,
      backoffDelayInMs: RecordStateChangeFollowUp.JOB_BACKOFF_MS,
      removeWhenDone: true,
      deduplication: { id: DEDUPLICATION_ID, keepLastIfActive: true },
      priority: PROJECT_PRIORITY,
    });
    expect(RecordCreatedFollowUp.getPriority).toHaveBeenCalledWith(PROJECT_ID);
  });

  it("each job's id is new, so a finished job's id never swallows the next", async () => {
    await inEvaluation(async () => {
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      );
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: SECOND_ID, startsAt: LATER }),
      );
    });

    const ids: Array<string> = addJob.mock.calls.map(
      (call: Array<unknown>): string => {
        return call[1] as string;
      },
    );
    expect(ids).toHaveLength(2);
    expect(new Set(ids).size).toBe(2);
  });

  it("the line is in the order the state changes start, whatever order they were made in", async () => {
    await inEvaluation(async () => {
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: SECOND_ID, startsAt: LATER }),
      );
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID, startsAt: EARLIER }),
      );
    });

    expect(
      waiting().map((each: JSONObject): unknown => {
        return each["stateChangeId"];
      }),
    ).toEqual([FIRST_ID.toString(), SECOND_ID.toString()]);
  });

  it("one with no start goes last", async () => {
    await inEvaluation(async () => {
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: SECOND_ID, startsAt: undefined }),
      );
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID, startsAt: EARLIER }),
      );
    });

    expect(
      waiting().map((each: JSONObject): unknown => {
        return each["stateChangeId"];
      }),
    ).toEqual([FIRST_ID.toString(), SECOND_ID.toString()]);
  });

  it("one that posts nothing to the workspace - a record's first state - is filed where it is made, as before", async () => {
    const isQueued: boolean = await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID, postsToWorkspace: false }),
      );
    });

    expect(isQueued).toBe(false);
    expect(valkey.calls).toEqual(["exists"]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("an alert's waits in the alert's own line, and its job names the alert", async () => {
    await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({
          stateChangeId: FIRST_ID,
          recordType: CreatedRecordType.Alert,
          recordId: ALERT_ID,
        }),
      );
    });

    expect(waiting(ALERT_LINE_KEY)).toHaveLength(1);
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);

    const [, jobId, , data, options] = addJob.mock.calls[0] as [
      QueueName,
      string,
      string,
      JSONObject,
      JSONObject,
    ];
    expect(
      jobId.startsWith(
        `record-state-change-follow-up-alert-${ALERT_ID.toString()}-`,
      ),
    ).toBe(true);
    expect(data).toEqual({
      recordType: CreatedRecordType.Alert,
      recordId: ALERT_ID.toString(),
      projectId: PROJECT_ID.toString(),
      alertId: ALERT_ID.toString(),
    });
    expect(options["deduplication"]).toEqual({
      id: `record-state-change-follow-up-alert-${ALERT_ID.toString()}`,
      keepLastIfActive: true,
    });
  });
});

describe("RecordStateChangeFollowUp.queue - a state change made anywhere else", () => {
  it("is posted where it is made when nothing of its record waits - one EXISTS, nothing written", async () => {
    const isQueued: boolean = await RecordStateChangeFollowUp.queue(
      stateChange({ stateChangeId: FIRST_ID }),
    );

    expect(isQueued).toBe(false);
    expect(valkey.calls).toEqual(["exists"]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("joins the line behind its record's waiting state changes, posted to the workspace or not, so its record's messages stay in order", async () => {
    await queuedInEvaluation(stateChange({ stateChangeId: FIRST_ID }));

    expect(
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: SECOND_ID, startsAt: LATER }),
      ),
    ).toBe(true);
    expect(
      await RecordStateChangeFollowUp.queue(
        stateChange({
          stateChangeId: THIRD_ID,
          startsAt: LATEST,
          postsToWorkspace: false,
        }),
      ),
    ).toBe(true);

    expect(
      waiting().map((each: JSONObject): unknown => {
        return each["stateChangeId"];
      }),
    ).toEqual([FIRST_ID.toString(), SECOND_ID.toString(), THIRD_ID.toString()]);
    expect(addJob).toHaveBeenCalledTimes(2);
  });

  it("another record's waiting state changes do not hold it", async () => {
    await queuedInEvaluation(
      stateChange({
        stateChangeId: FIRST_ID,
        recordType: CreatedRecordType.Alert,
        recordId: ALERT_ID,
      }),
    );

    expect(
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: SECOND_ID }),
      ),
    ).toBe(false);
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
  });
});

describe("RecordStateChangeFollowUp.queue - never lost for want of a line", () => {
  it("is posted where it is made when the follow-up queue is turned off (RECORD_CREATED_FOLLOW_UP_IN_QUEUE=false) - nothing written, nothing queued", async () => {
    process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"] = "false";

    try {
      const isQueued: boolean = await inEvaluation(() => {
        return RecordStateChangeFollowUp.queue(
          stateChange({ stateChangeId: FIRST_ID }),
        );
      });

      expect(isQueued).toBe(false);
      expect(valkey.calls).toEqual([]);
      expect(addJob).not.toHaveBeenCalled();
    } finally {
      delete process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"];
    }
  });

  it("is posted where it is made when Valkey is not connected", async () => {
    isConnected = false;

    const isQueued: boolean = await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      );
    });

    expect(isQueued).toBe(false);
    expect(valkey.calls).toEqual([]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is posted where it is made when there is no Valkey client", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    expect(
      await inEvaluation(() => {
        return RecordStateChangeFollowUp.queue(
          stateChange({ stateChangeId: FIRST_ID }),
        );
      }),
    ).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is posted where it is made when the line cannot be written, and its job is not queued", async () => {
    valkey.failing.add("zadd");

    const isQueued: boolean = await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      );
    });

    expect(isQueued).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("it is posted now instead"),
      expect.objectContaining({ incidentId: INCIDENT_ID.toString() }),
    );
  });

  it("is posted where it is made when Valkey cannot say whether its record has some waiting", async () => {
    valkey.failing.add("exists");

    expect(
      await RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      ),
    ).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("is posted where it is made when its job cannot be queued - and taken back out of the line, so it is not posted twice", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));

    const isQueued: boolean = await inEvaluation(() => {
      return RecordStateChangeFollowUp.queue(
        stateChange({ stateChangeId: FIRST_ID }),
      );
    });

    expect(isQueued).toBe(false);
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
  });

  it("is posted where it is made when its job cannot be queued, even if it cannot be taken out of the line - its record's next job may post it again, which beats never", async () => {
    addJob.mockRejectedValue(new Error("queue unavailable"));
    valkey.failing.add("zrem");

    expect(
      await inEvaluation(() => {
        return RecordStateChangeFollowUp.queue(
          stateChange({ stateChangeId: FIRST_ID }),
        );
      }),
    ).toBe(false);
    expect(waiting()).toHaveLength(1);
  });
});

describe("RecordStateChangeFollowUp.postWaiting - the record's follow-up job", () => {
  // Posts what it is handed, in order: the posts' markdown.
  function postsInOrder(posted: Array<string>): jest.Mock {
    return jest.fn(
      async (data: {
        projectId: ObjectID;
        post: JSONObject;
      }): Promise<void> => {
        expect(data.projectId.toString()).toBe(PROJECT_ID.toString());
        posted.push(data.post["feedInfoInMarkdown"] as string);
      },
    );
  }

  it("posts the line earliest first, each taken out once posted, until none waits", async () => {
    await queuedInEvaluation(
      stateChange({
        stateChangeId: SECOND_ID,
        startsAt: LATER,
        post: post("Resolved"),
      }),
      stateChange({
        stateChangeId: FIRST_ID,
        startsAt: EARLIER,
        post: post("Acknowledged"),
      }),
    );
    const posted: Array<string> = [];

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: postsInOrder(posted),
      });

    expect(posted).toEqual([
      "Changed to **Acknowledged**",
      "Changed to **Resolved**",
    ]);
    expect(result).toEqual({
      posted: 2,
      unreadable: 0,
      leftOut: 0,
      isMoreWaiting: false,
    });
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("each is taken out of the line only once it was posted - a worker that stops mid-post leaves it for the job's retry", async () => {
    await queuedInEvaluation(stateChange({ stateChangeId: FIRST_ID }));
    let wasWaitingWhilePosted: boolean = false;

    await RecordStateChangeFollowUp.postWaiting({
      recordType: CreatedRecordType.Incident,
      recordId: INCIDENT_ID,
      isFinalAttempt: false,
      post: async (): Promise<void> => {
        wasWaitingWhilePosted = waiting().length === 1;
      },
    });

    expect(wasWaitingWhilePosted).toBe(true);
    expect(waiting()).toEqual([]);
  });

  it("a post that fails stays first in line and the job throws, for BullMQ to try it again", async () => {
    await queuedInEvaluation(
      stateChange({ stateChangeId: FIRST_ID, post: post("Acknowledged") }),
      stateChange({
        stateChangeId: SECOND_ID,
        startsAt: LATER,
        post: post("Resolved"),
      }),
    );

    await expect(
      RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: async (): Promise<void> => {
          throw new Error("feed unavailable");
        },
      }),
    ).rejects.toThrow("feed unavailable");

    expect(
      waiting().map((each: JSONObject): unknown => {
        return each["stateChangeId"];
      }),
    ).toEqual([FIRST_ID.toString(), SECOND_ID.toString()]);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("on the job's last attempt, a post that fails is left out and logged, and the rest wait for the record's next job, a while later", async () => {
    await queuedInEvaluation(
      stateChange({ stateChangeId: FIRST_ID, post: post("Acknowledged") }),
      stateChange({
        stateChangeId: SECOND_ID,
        startsAt: LATER,
        post: post("Resolved"),
      }),
    );

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: true,
        post: async (): Promise<void> => {
          throw new Error("feed unavailable");
        },
      });

    expect(result).toEqual({
      posted: 0,
      unreadable: 0,
      leftOut: 1,
      isMoreWaiting: true,
    });
    expect(
      waiting().map((each: JSONObject): unknown => {
        return each["stateChangeId"];
      }),
    ).toEqual([SECOND_ID.toString()]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        `state change ${FIRST_ID.toString()} was left out`,
      ),
      expect.objectContaining({ incidentId: INCIDENT_ID.toString() }),
    );

    expect(addJob).toHaveBeenCalledTimes(1);
    const [, , jobName, data, options] = addJob.mock.calls[0] as [
      QueueName,
      string,
      string,
      JSONObject,
      JSONObject,
    ];
    expect(jobName).toBe(RECORD_STATE_CHANGE_FOLLOW_UP_JOB);
    expect(data["projectId"]).toBe(PROJECT_ID.toString());
    expect(options["delayInMs"]).toBe(RecordStateChangeFollowUp.RETRY_LATER_MS);
  });

  it("on the job's last attempt, the only one waiting left out queues no next job", async () => {
    await queuedInEvaluation(stateChange({ stateChangeId: FIRST_ID }));

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: true,
        post: async (): Promise<void> => {
          throw new Error("feed unavailable");
        },
      });

    expect(result.leftOut).toBe(1);
    expect(result.isMoreWaiting).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  it("one that does not say what to post is taken out of the line, logged, and the next posted", async () => {
    await queuedInEvaluation(
      stateChange({
        stateChangeId: SECOND_ID,
        startsAt: LATER,
        post: post("Resolved"),
      }),
    );
    await valkey.zadd(LINE_KEY, EARLIER.getTime(), "not what a line holds");
    await valkey.zadd(
      LINE_KEY,
      EARLIER.getTime() + 1,
      JSON.stringify({ stateChangeId: FIRST_ID.toString(), post: post("x") }),
    );
    const posted: Array<string> = [];

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: postsInOrder(posted),
      });

    expect(posted).toEqual(["Changed to **Resolved**"]);
    expect(result).toEqual({
      posted: 1,
      unreadable: 2,
      leftOut: 0,
      isMoreWaiting: false,
    });
    expect(valkey.sortedSets.has(LINE_KEY)).toBe(false);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("does not say what to post"),
      expect.anything(),
    );
  });

  it("posts at most MAX_POSTED_PER_JOB a run, and queues the record's next job - after this one - for the rest", async () => {
    RecordStateChangeFollowUp.MAX_POSTED_PER_JOB = 2;
    await queuedInEvaluation(
      stateChange({ stateChangeId: FIRST_ID, post: post("Acknowledged") }),
      stateChange({
        stateChangeId: SECOND_ID,
        startsAt: LATER,
        post: post("Resolved"),
      }),
      stateChange({
        stateChangeId: THIRD_ID,
        startsAt: LATEST,
        post: post("Investigating"),
      }),
    );
    const posted: Array<string> = [];

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: postsInOrder(posted),
      });

    expect(posted).toEqual([
      "Changed to **Acknowledged**",
      "Changed to **Resolved**",
    ]);
    expect(result.isMoreWaiting).toBe(true);
    expect(waiting()).toHaveLength(1);
    expect(addJob).toHaveBeenCalledTimes(1);
    const options: JSONObject = addJob.mock.calls[0]![4] as JSONObject;
    expect(options["delayInMs"]).toBeUndefined();
    expect(options["deduplication"]).toEqual({
      id: DEDUPLICATION_ID,
      keepLastIfActive: true,
    });
  });

  it("starts no post once it has run its time, and leaves the rest to the record's next job", async () => {
    RecordStateChangeFollowUp.RUN_FOR_AT_MOST_MS = 0;
    await queuedInEvaluation(stateChange({ stateChangeId: FIRST_ID }));
    const posted: Array<string> = [];

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: postsInOrder(posted),
      });

    expect(posted).toEqual([]);
    expect(result.isMoreWaiting).toBe(true);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  it("throws when Valkey is not connected, for the job's retry", async () => {
    isConnected = false;

    await expect(
      RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: async (): Promise<void> => {},
      }),
    ).rejects.toThrow("Valkey is not connected");
  });

  it("an empty line posts nothing and queues nothing", async () => {
    const post: jest.Mock = jest.fn();

    const result: WaitingStateChangesPosted =
      await RecordStateChangeFollowUp.postWaiting({
        recordType: CreatedRecordType.Incident,
        recordId: INCIDENT_ID,
        isFinalAttempt: false,
        post: post as never,
      });

    expect(post).not.toHaveBeenCalled();
    expect(result).toEqual({
      posted: 0,
      unreadable: 0,
      leftOut: 0,
      isMoreWaiting: false,
    });
    expect(addJob).not.toHaveBeenCalled();
  });
});

/*
 * WHICH OF MANY RECORDS HAVE STATE CHANGES WAITING IN THEIR LINES
 * (findRecordsWithWaiting, #12329): the alerts OneUptime moves together are
 * each moved on their own when theirs has some, so their changes still
 * join their line. One round trip to Valkey for them all, and never a throw.
 */
describe("RecordStateChangeFollowUp.findRecordsWithWaiting", () => {
  const OTHER_ALERT_ID: ObjectID = new ObjectID(
    "77777777-7777-4777-8777-777777777777",
  );

  it("names the records with changes waiting, by their ids in lower case, with one EXISTS each in one pipeline", async () => {
    await valkey.zadd(ALERT_LINE_KEY, EARLIER.getTime(), "waiting");
    valkey.calls.length = 0;

    const withWaiting: Set<string> =
      await RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        [ALERT_ID, OTHER_ALERT_ID],
      );

    expect(Array.from(withWaiting)).toEqual([
      ALERT_ID.toString().toLowerCase(),
    ]);
    // Asked together, as one pipeline: no MULTI, no other command.
    expect(valkey.calls).toEqual(["exists", "exists"]);
  });

  it("an incident's line is not an alert's", async () => {
    await valkey.zadd(
      RecordStateChangeFollowUp.getLineKey(
        CreatedRecordType.Incident,
        ALERT_ID,
      ),
      EARLIER.getTime(),
      "waiting",
    );

    expect(
      await RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        [ALERT_ID],
      ),
    ).toEqual(new Set<string>());
  });

  it("no records named: nothing is asked", async () => {
    expect(
      await RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        [],
      ),
    ).toEqual(new Set<string>());
    expect(valkey.calls).toEqual([]);
  });

  it("the follow-up queue turned off: none, and Valkey is not asked - every change is posted where it is made", async () => {
    await valkey.zadd(ALERT_LINE_KEY, EARLIER.getTime(), "waiting");
    valkey.calls.length = 0;
    process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"] = "false";

    try {
      expect(
        await RecordStateChangeFollowUp.findRecordsWithWaiting(
          CreatedRecordType.Alert,
          [ALERT_ID],
        ),
      ).toEqual(new Set<string>());
      expect(valkey.calls).toEqual([]);
    } finally {
      delete process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"];
    }
  });

  it("Valkey not connected: none", async () => {
    await valkey.zadd(ALERT_LINE_KEY, EARLIER.getTime(), "waiting");
    isConnected = false;

    expect(
      await RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        [ALERT_ID],
      ),
    ).toEqual(new Set<string>());
  });

  it("a read that fails: none, logged as a warning, never thrown", async () => {
    await valkey.zadd(ALERT_LINE_KEY, EARLIER.getTime(), "waiting");
    valkey.failing.add("exists");

    expect(
      await RecordStateChangeFollowUp.findRecordsWithWaiting(
        CreatedRecordType.Alert,
        [ALERT_ID, OTHER_ALERT_ID],
      ),
    ).toEqual(new Set<string>());
    expect(logger.warn).toHaveBeenCalled();
  });
});
