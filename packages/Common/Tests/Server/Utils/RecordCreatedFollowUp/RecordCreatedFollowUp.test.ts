/*
 * A new incident's or alert's follow-up job (RecordCreatedFollowUp, #12323),
 * and an episode's (#12531), from the side of the server that made the
 * record: the job is queued before the create returns, its lease is kept
 * while the first steps run, and the rest is handed to it once they are
 * done. Without a job - no Valkey, an
 * add that failed or came too late, the queue turned off - every step runs
 * where the record was made, as it always did, and a job that lands late is
 * taken back, so the steps never run twice.
 *
 * The queue is a spy here; RecordCreatedFollowUpValkey.test.ts runs the job
 * on a real BullMQ queue.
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
import logger from "../../../../Server/Utils/Logger";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RECORD_CREATED_FOLLOW_UP_JOB,
  RecordCreatedFollowUpHandle,
  RecordCreatedFollowUpStage,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import ObjectID from "../../../../Types/ObjectID";
import {
  QUEUE_JOB_READY_AT_KEY,
  readQueueJobReadyAt,
} from "../../../../Types/Queue/QueueJobReadyAt";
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

interface FakeJob {
  data: Record<string, unknown>;
  progress: unknown;
  changeDelay: Mock;
  updateData: Mock;
  updateProgress: Mock;
  promote: Mock;
  getState: Mock;
  remove: Mock;
}

function fakeJob(): FakeJob {
  const job: FakeJob = {
    data: { stage: RecordCreatedFollowUpStage.FirstSteps },
    progress: 0,
    changeDelay: jest.fn(async () => {}),
    updateData: jest.fn(async (data: unknown) => {
      job.data = data as Record<string, unknown>;
    }),
    updateProgress: jest.fn(async (progress: unknown) => {
      job.progress = progress;
    }),
    promote: jest.fn(async () => {}),
    getState: jest.fn(async () => {
      return "delayed";
    }),
    remove: jest.fn(async () => {}),
  };

  return job;
}

// A Valkey whose MULTI INCR + PEXPIRE answers `count`.
function counter(count: number | Error): {
  client: ClientType;
  incr: Mock;
  pexpire: Mock;
} {
  const incr: Mock = jest.fn();
  const pexpire: Mock = jest.fn();

  const multi: Record<string, unknown> = {};
  multi["incr"] = (key: string) => {
    incr(key);
    return multi;
  };
  multi["pexpire"] = (key: string, ms: number) => {
    pexpire(key, ms);
    return multi;
  };
  multi["exec"] = async () => {
    if (count instanceof Error) {
      throw count;
    }
    return [
      [null, count],
      [null, 1],
    ];
  };

  return {
    client: {
      multi: () => {
        return multi;
      },
    } as unknown as ClientType,
    incr,
    pexpire,
  };
}

// Lets the promises settled so far run (fake timers leave microtasks alone).
async function settle(): Promise<void> {
  for (let round: number = 0; round < 20; round++) {
    await Promise.resolve();
  }
}

/*
 * Moves fake time on by `ms`, in steps, letting the promises each step
 * settles run before the next (Jest 28 has no advanceTimersByTimeAsync).
 */
async function advance(ms: number, stepMs: number = 1000): Promise<void> {
  await settle();
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
    await settle();
  }
}

const projectId: ObjectID = ObjectID.generate();
let incidentId: ObjectID;
let addJob: SpyInstance<typeof Queue.addJob>;

function begin(): RecordCreatedFollowUpHandle {
  return RecordCreatedFollowUp.begin({
    recordType: CreatedRecordType.Incident,
    recordId: incidentId,
    projectId: projectId,
    context: { startingStage: "Open" },
  });
}

function connectRedis(count: number | Error = 1): ReturnType<typeof counter> {
  const valkey: ReturnType<typeof counter> = counter(count);
  jest.spyOn(Redis, "getClient").mockReturnValue(valkey.client);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  return valkey;
}

beforeEach(() => {
  incidentId = ObjectID.generate();
  delete process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"];
  addJob = jest.spyOn(Queue, "addJob");
  (logger.warn as Mock).mockClear();
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
  delete process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"];
});

describe("RecordCreatedFollowUp.begin", () => {
  test("queues the record's job before the create returns: delayed by its lease, named for the record, its first steps to run where it was made", async () => {
    const valkey: ReturnType<typeof counter> = connectRedis(3);
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(await handle.isQueued()).toBe(true);
    expect(addJob).toHaveBeenCalledTimes(1);
    expect(addJob).toHaveBeenCalledWith(
      QueueName.RecordCreatedFollowUp,
      `record-created-follow-up-incident-${incidentId.toString()}`,
      RECORD_CREATED_FOLLOW_UP_JOB,
      {
        recordType: CreatedRecordType.Incident,
        recordId: incidentId.toString(),
        projectId: projectId.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
        context: { startingStage: "Open" },
        incidentId: incidentId.toString(),
      },
      {
        skipExistenceCheck: true,
        delayInMs: RecordCreatedFollowUp.LEASE_MS,
        attempts: RecordCreatedFollowUp.JOB_ATTEMPTS,
        backoffDelayInMs: RecordCreatedFollowUp.JOB_BACKOFF_MS,
        // Its project's third record lately.
        priority: 3,
      },
    );
    expect(valkey.incr).toHaveBeenCalledWith(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );

    await handle.handOver();
  });

  test("the create never waits for the job to be added: a Valkey slow to answer holds up no page", async () => {
    connectRedis();
    addJob.mockReturnValue(
      new Promise<QueueJob>(() => {
        // never answers
      }),
    );

    // Answered at once, with the add still under way.
    const handle: RecordCreatedFollowUpHandle = begin();

    expect(handle).toBeInstanceOf(RecordCreatedFollowUpHandle);
  });

  test("a hand-over that comes before the job is added waits for it, then hands the rest over", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    let land: (job: QueueJob) => void = () => {};
    addJob.mockReturnValue(
      new Promise<QueueJob>((resolve: (job: QueueJob) => void) => {
        land = resolve;
      }),
    );

    const handle: RecordCreatedFollowUpHandle = begin();
    const handedOver: Promise<HandOverResult> = handle.handOver();
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    land(job as unknown as QueueJob);

    expect(await handedOver).toBe(HandOverResult.Job);
    expect(job.promote).toHaveBeenCalledTimes(1);
  });

  test("an alert's job is named for the alert", async () => {
    connectRedis();
    addJob.mockResolvedValue(fakeJob() as unknown as QueueJob);
    const alertId: ObjectID = ObjectID.generate();

    const handle: RecordCreatedFollowUpHandle = RecordCreatedFollowUp.begin({
      recordType: CreatedRecordType.Alert,
      recordId: alertId,
      projectId: projectId,
      context: {},
    });
    await handle.isQueued();

    expect(addJob.mock.calls[0]![1]).toBe(
      `record-created-follow-up-alert-${alertId.toString()}`,
    );
    expect(addJob.mock.calls[0]![3]).toMatchObject({
      recordType: CreatedRecordType.Alert,
      alertId: alertId.toString(),
    });

    await handle.handOver();
  });

  test.each([
    [CreatedRecordType.IncidentEpisode, "incidentepisode", "incidentEpisodeId"],
    [CreatedRecordType.AlertEpisode, "alertepisode", "alertEpisodeId"],
  ])(
    "an episode's job is named for the episode, and its telemetry names it by the episode's own key (#12531) - %s",
    async (recordType: CreatedRecordType, jobName: string, key: string) => {
      connectRedis();
      addJob.mockResolvedValue(fakeJob() as unknown as QueueJob);
      const episodeId: ObjectID = ObjectID.generate();

      const handle: RecordCreatedFollowUpHandle = RecordCreatedFollowUp.begin({
        recordType: recordType,
        recordId: episodeId,
        projectId: projectId,
        context: { startingStage: "Open" },
      });
      await handle.isQueued();

      expect(addJob.mock.calls[0]![1]).toBe(
        `record-created-follow-up-${jobName}-${episodeId.toString()}`,
      );
      expect(addJob.mock.calls[0]![3]).toEqual({
        recordType: recordType,
        recordId: episodeId.toString(),
        projectId: projectId.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
        context: { startingStage: "Open" },
        [key]: episodeId.toString(),
      });

      await handle.handOver();
    },
  );

  test.each([
    [CreatedRecordType.Incident, "incidentId"],
    [CreatedRecordType.Alert, "alertId"],
    [CreatedRecordType.IncidentEpisode, "incidentEpisodeId"],
    [CreatedRecordType.AlertEpisode, "alertEpisodeId"],
  ])(
    "knows %s as a record whose create it follows up, named by %s",
    (recordType: CreatedRecordType, key: string) => {
      expect(RecordCreatedFollowUp.isRecordType(recordType)).toBe(true);
      expect(RecordCreatedFollowUp.getRecordKey(recordType)).toBe(key);
    },
  );

  test.each(["Episode", "incident", "toString", "", undefined, null, 7])(
    "knows %p as no such record",
    (value: unknown) => {
      expect(RecordCreatedFollowUp.isRecordType(value)).toBe(false);
    },
  );

  test("without Valkey there is no job: every step runs where the record was made", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(await handle.isQueued()).toBe(false);
    expect(addJob).not.toHaveBeenCalled();
    expect(await handle.handOver()).toBe(HandOverResult.RunHere);
  });

  test("turned off with RECORD_CREATED_FOLLOW_UP_IN_QUEUE=false, there is no job", async () => {
    connectRedis();
    process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"] = "false";

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(addJob).not.toHaveBeenCalled();
    expect(await handle.handOver()).toBe(HandOverResult.RunHere);
  });

  test("a job that cannot be added means every step runs here, and the create goes on", async () => {
    connectRedis();
    addJob.mockRejectedValue(new Error("Valkey refused the job"));

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(await handle.handOver()).toBe(HandOverResult.RunHere);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("Could not queue a new record's follow-up job"),
      expect.objectContaining({ incidentId: incidentId.toString() }),
    );
  });

  test("a job not added in time means every step runs here - and the job, once it lands, is taken back so they never run twice", async () => {
    jest.useFakeTimers();
    connectRedis();

    const late: FakeJob = fakeJob();
    let land: (job: QueueJob) => void = () => {};
    addJob.mockReturnValue(
      new Promise<QueueJob>((resolve: (job: QueueJob) => void) => {
        land = resolve;
      }),
    );

    const handle: RecordCreatedFollowUpHandle = begin();
    const queued: Promise<boolean> = handle.isQueued();
    await advance(RecordCreatedFollowUp.ADD_WAITED_FOR_AT_MOST_MS);

    expect(await queued).toBe(false);
    expect(await handle.handOver()).toBe(HandOverResult.RunHere);
    expect(late.remove).not.toHaveBeenCalled();

    land(late as unknown as QueueJob);
    await advance(0);

    expect(late.remove).toHaveBeenCalledTimes(1);
  });
});

describe("the lease, kept while the first steps run", () => {
  test("the job's delay is put back every HEARTBEAT_MS until the steps are handed over, then no more", async () => {
    jest.useFakeTimers();
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(job.changeDelay).not.toHaveBeenCalled();

    await advance(RecordCreatedFollowUp.HEARTBEAT_MS);
    expect(job.changeDelay).toHaveBeenCalledTimes(1);
    expect(job.changeDelay).toHaveBeenCalledWith(
      RecordCreatedFollowUp.LEASE_MS,
    );

    await advance(RecordCreatedFollowUp.HEARTBEAT_MS * 2);
    expect(job.changeDelay).toHaveBeenCalledTimes(3);

    await handle.handOver();
    await advance(RecordCreatedFollowUp.HEARTBEAT_MS * 4);
    expect(job.changeDelay).toHaveBeenCalledTimes(3);
  });

  test("first steps stuck past FIRST_STEPS_KEPT_AT_MOST_MS let the lease run out, so the job takes over", async () => {
    jest.useFakeTimers();
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    begin();

    await advance(
      RecordCreatedFollowUp.FIRST_STEPS_KEPT_AT_MOST_MS +
        RecordCreatedFollowUp.HEARTBEAT_MS,
    );
    const kept: number = job.changeDelay.mock.calls.length;

    await advance(RecordCreatedFollowUp.HEARTBEAT_MS * 10);

    expect(job.changeDelay.mock.calls.length).toBe(kept);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("Its follow-up job takes over from them"),
      expect.anything(),
    );
  });

  test("a lease that cannot be kept is not an error for the create: the job may take over", async () => {
    jest.useFakeTimers();
    connectRedis();
    const job: FakeJob = fakeJob();
    job.changeDelay.mockRejectedValue(new Error("Valkey is gone"));
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    await advance(RecordCreatedFollowUp.HEARTBEAT_MS);

    expect(job.changeDelay).toHaveBeenCalledTimes(1);
    await handle.handOver();
  });
});

describe("handing the rest over", () => {
  test("marks the job Rest and promotes it, so a worker runs the rest at once - once, however often it is asked", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(await handle.handOver()).toBe(HandOverResult.Job);
    expect(await handle.handOver()).toBe(HandOverResult.Job);

    expect(job.updateData).toHaveBeenCalledTimes(1);
    expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.Rest);
    expect(job.promote).toHaveBeenCalledTimes(1);
    // Marked before it may run.
    expect(job.updateData.mock.invocationCallOrder[0]!).toBeLessThan(
      job.promote.mock.invocationCallOrder[0]!,
    );
  });

  /*
   * #13072: added with its lease as its delay, which the first steps put
   * back, the job waits for a worker from its hand-over, which neither the
   * time it was added nor its delay says. OneUptime Health reads it here.
   */
  test("says when it was handed over, so how long it then waits for a worker is read from then", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    const before: number = Date.now();

    expect(await handle.handOver()).toBe(HandOverResult.Job);

    expect(QUEUE_JOB_READY_AT_KEY).toBe("readyAt");
    expect(job.data[QUEUE_JOB_READY_AT_KEY]).toBeGreaterThanOrEqual(before);
    expect(job.data[QUEUE_JOB_READY_AT_KEY]).toBeLessThanOrEqual(Date.now());
    expect(readQueueJobReadyAt(JSON.stringify(job.data))).toBe(
      job.data[QUEUE_JOB_READY_AT_KEY],
    );
  });

  test("a job that started on its own - its lease ran out - took over every step: nothing more runs here", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    job.promote.mockRejectedValue(new Error("Job is not in the delayed state"));
    job.getState.mockResolvedValue("active");
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
  });

  test.each([
    ["still delayed", "delayed"],
    ["in a state Valkey cannot say", new Error("Valkey is gone")],
  ])(
    "a job that could not be promoted and is %s runs the rest once its lease runs out: nothing more runs here",
    async (_what: string, state: string | Error) => {
      connectRedis();
      const job: FakeJob = fakeJob();
      job.promote.mockRejectedValue(new Error("Valkey is gone"));
      if (state instanceof Error) {
        job.getState.mockRejectedValue(state);
      } else {
        job.getState.mockResolvedValue(state);
      }
      addJob.mockResolvedValue(job as unknown as QueueJob);

      const handle: RecordCreatedFollowUpHandle = begin();

      expect(await handle.handOver()).toBe(HandOverResult.Job);
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining("which runs them once its lease runs out"),
        expect.anything(),
      );
    },
  );
});

/*
 * A first step that fails here - the paging step, a feed entry of which
 * could not be written - is left to the job (#13595): it was only logged,
 * and the job handed the rest never ran it again. The hand-over names it,
 * with what the job needs to run it, and the job runs it before the rest.
 */
describe("leaving a first step that failed here to the job (#13595)", () => {
  test("the hand-over names it, with what the job needs to run it, in the write that hands the rest over", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    handle.leaveToJob("paging", { observerPolicyIds: ["a policy"] });

    expect(await handle.handOver()).toBe(HandOverResult.Job);

    expect(job.updateData).toHaveBeenCalledTimes(1);
    expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.Rest);
    expect(job.data["firstStepsLeft"]).toEqual({
      paging: { observerPolicyIds: ["a policy"] },
    });
    // Named before the job may run.
    expect(job.updateData.mock.invocationCallOrder[0]!).toBeLessThan(
      job.promote.mock.invocationCallOrder[0]!,
    );
  });

  test("left twice, the job is told the last of what it needs, once", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    handle.leaveToJob("paging", { said: "first" });
    handle.leaveToJob("paging", { said: "last" });
    handle.leaveToJob("another step");

    await handle.handOver();

    expect(job.data["firstStepsLeft"]).toEqual({
      paging: { said: "last" },
      "another step": {},
    });
  });

  test("nothing left: the hand-over names nothing, as it always did", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    await handle.handOver();

    expect(Object.keys(job.data)).not.toContain("firstStepsLeft");
  });

  test("a step left once the rest is handed over is not run again, and says so", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    await handle.handOver();
    handle.leaveToJob("paging");
    await handle.handOver();

    expect(job.updateData).toHaveBeenCalledTimes(1);
    expect(Object.keys(job.data)).not.toContain("firstStepsLeft");
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "failed after the rest of its steps were handed over, and is not run again: paging",
      ),
      expect.objectContaining({ incidentId: incidentId.toString() }),
    );
  });

  test("without a job, there is nobody to leave it to: every step runs here, and the hand-over says the step is not run again", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const handle: RecordCreatedFollowUpHandle = begin();
    handle.leaveToJob("paging");

    expect(await handle.handOver()).toBe(HandOverResult.RunHere);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "it has no follow-up job to leave them to (paging)",
      ),
      expect.anything(),
    );
  });

  test("a hand-over Valkey refuses leaves the job delayed: it takes over every step not done once its lease runs out, the one left among them", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    job.updateData.mockRejectedValue(new Error("Valkey is gone"));
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    handle.leaveToJob("paging");

    expect(await handle.handOver()).toBe(HandOverResult.Job);
    expect(job.data["stage"]).toBe(RecordCreatedFollowUpStage.FirstSteps);
    expect(job.promote).not.toHaveBeenCalled();
  });
});

/*
 * A first step done here tells the job (#12533), so a job that takes over
 * from a server that stopped does not do it a second time - what a monitor
 * handed over with the create, say (MonitorCreateAdditions).
 */
describe("telling the job which first steps are done here", () => {
  test("writes them to the job's progress, which a job that takes over reads, keeping what each part said", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    await handle.saveFirstStepsProgress({
      done: ["monitor additions"],
      values: { said: "first" },
    });
    await settle();

    expect(job.progress).toEqual({
      done: ["monitor additions"],
      values: { said: "first" },
    });

    // Another part of the first steps, with steps of its own: neither undoes the other.
    await handle.saveFirstStepsProgress({
      done: ["another step"],
      values: { also: true },
    });
    await settle();

    expect(job.progress).toEqual({
      done: ["monitor additions", "another step"],
      values: { said: "first", also: true },
    });
  });

  test("is never waited for: a Valkey slow to answer holds up no first step", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    let answer: () => void = (): void => {};
    job.updateProgress.mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        answer = resolve;
      });
    });
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    await settle();

    let returned: boolean = false;
    void handle
      .saveFirstStepsProgress({ done: ["monitor additions"], values: {} })
      .then(() => {
        returned = true;
      });
    await settle();

    expect(returned).toBe(true);
    expect(job.updateProgress).toHaveBeenCalledTimes(1);
    answer();
  });

  test("a job that cannot be told is no error for the create: it does the step again", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    job.updateProgress.mockRejectedValue(new Error("Valkey is gone"));
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();

    await expect(
      handle.saveFirstStepsProgress({
        done: ["monitor additions"],
        values: {},
      }),
    ).resolves.toBeUndefined();
    await settle();

    expect(logger.debug).toHaveBeenCalledWith(
      expect.stringContaining("does those again: Error: Valkey is gone"),
      expect.anything(),
    );
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("tells nothing once the rest is handed over - the job keeps its own progress - nor without a job", async () => {
    connectRedis();
    const job: FakeJob = fakeJob();
    addJob.mockResolvedValue(job as unknown as QueueJob);

    const handle: RecordCreatedFollowUpHandle = begin();
    expect(await handle.handOver()).toBe(HandOverResult.Job);

    await handle.saveFirstStepsProgress({
      done: ["monitor additions"],
      values: {},
    });
    await settle();

    expect(job.updateProgress).not.toHaveBeenCalled();

    // Without Valkey, every step runs here: there is no job to tell.
    await expect(
      RecordCreatedFollowUpHandle.runHere().saveFirstStepsProgress({
        done: ["monitor additions"],
        values: {},
      }),
    ).resolves.toBeUndefined();
  });
});

describe("RecordCreatedFollowUp.getPriority: a project's place in the line", () => {
  test("counts the project's records while it keeps making them, for PROJECT_COUNT_KEPT_FOR_MS after the last", async () => {
    const valkey: ReturnType<typeof counter> = connectRedis(7);

    expect(await RecordCreatedFollowUp.getPriority(projectId)).toBe(7);
    expect(valkey.pexpire).toHaveBeenCalledWith(
      `record-created-follow-up:project-count:${projectId.toString()}`,
      RecordCreatedFollowUp.PROJECT_COUNT_KEPT_FOR_MS,
    );
  });

  test("never past BullMQ's lowest priority", async () => {
    connectRedis(RecordCreatedFollowUp.LOWEST_PRIORITY + 10);

    expect(await RecordCreatedFollowUp.getPriority(projectId)).toBe(
      RecordCreatedFollowUp.LOWEST_PRIORITY,
    );
  });

  test.each([
    ["Valkey fails", new Error("Valkey is gone")],
    ["Valkey answers nonsense", Number.NaN],
  ])(
    "first in line when %s: no fairness, but no job held back for it",
    async (_what: string, count: number | Error) => {
      connectRedis(count);

      expect(await RecordCreatedFollowUp.getPriority(projectId)).toBe(1);
    },
  );

  test("first in line without Valkey", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    expect(await RecordCreatedFollowUp.getPriority(projectId)).toBe(1);
  });
});
