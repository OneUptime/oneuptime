import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import Queue from "../../../../Server/Infrastructure/Queue";
import AuditLogService from "../../../../Server/Services/AuditLogService";
import RunbookExecutionService from "../../../../Server/Services/RunbookExecutionService";
import { type FindOperator } from "../../../../Server/Types/Database/QueryHelper";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import RunbookLostRuns, {
  RUNBOOK_LOST_RUN_GRACE_IN_MS,
  RUNBOOK_LOST_RUN_MAX_REQUEUES,
  RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS,
  RUNBOOK_LOST_RUN_READ_SIZE,
  RUNBOOK_RUN_LOST_AGAIN_REASON,
  RUNBOOK_RUN_LOST_TOO_LONG_REASON,
  RunbookLostRunOutcome,
  RunbookLostRunsSummary,
} from "../../../../Server/Utils/Runbook/RunbookLostRuns";
import { ACTIVE_RUNBOOK_EXECUTION_STATUSES } from "../../../../Server/Utils/Runbook/RunbookScheduler";
import OwnChangeRecorder from "../../../../Server/Utils/Telemetry/ChangeDetection/OwnChangeRecorder";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import RunbookExecutionStatus from "../../../../Types/Runbook/RunbookExecutionStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A RUNBOOK RUN WHOSE QUEUE JOB WAS LOST (#12934), with the queue and the
 * table stood in for: what each run Scheduled for five minutes and more
 * comes to, by where its job is.
 *
 *   - its job is still in the queue, however long it has waited: left as
 *     it is, never queued again nor failed;
 *   - its job is gone: queued again, counted, and its wait kept;
 *   - its job is gone after it was queued again three times, or it has
 *     been Scheduled for a day: failed, with why, which frees its schedule;
 *   - a run that moved on meanwhile is left to whatever moved it.
 *
 * And a pass: what it reads, in which order, past the runs it left
 * Scheduled; a run it cannot look at is counted and the pass goes on; it
 * stops at its deadline. RequeueLostScheduledRunsValkey (App) holds the
 * same against a real Valkey and BullMQ, and StuckRowSweepsPostgres (App)
 * its reads and writes against Postgres.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
const PROJECT_ID: string = ObjectID.generate().toString();
const RUNBOOK_ID: string = ObjectID.generate().toString();

interface QueuedJob {
  jobId: string;
  state: string;
}

interface Write {
  id: string;
  data: Record<string, unknown>;
  expectedData: Record<string, unknown>;
  skipUpdateDateColumn: boolean;
}

// Each execution's job, by the execution's id: absent when it was lost.
let jobs: Map<string, QueuedJob>;
// The deduplication keys taken away: [script, keys, key, job id].
let evals: Array<Array<unknown>>;
let enqueued: Array<string>;
let writes: Array<Write>;
// The executions that left Scheduled while the pass looked.
let movedOn: Set<string>;
let pages: Array<Array<RunbookExecution>>;

let findBy: SpyInstance<typeof RunbookExecutionService.findBy>;
let recordRunbookExecutions: SpyInstance<
  typeof OwnChangeRecorder.recordRunbookExecutions
>;
let recordUpdate: SpyInstance<typeof AuditLogService.recordUpdate>;

const DEDUPLICATION_PREFIX: string = "runbook-execution-";

function fakeQueue(): unknown {
  return {
    getDeduplicationJobId: async (
      deduplicationId: string,
    ): Promise<string | null> => {
      return (
        jobs.get(deduplicationId.substring(DEDUPLICATION_PREFIX.length))
          ?.jobId || null
      );
    },
    getJobState: async (jobId: string): Promise<string> => {
      for (const job of jobs.values()) {
        if (job.jobId === jobId) {
          return job.state;
        }
      }

      return "unknown";
    },
    client: Promise.resolve({
      eval: async (...args: Array<unknown>): Promise<number> => {
        evals.push(args);
        return 1;
      },
    }),
    toKey: (type: string): string => {
      return `bull:Runbook:${type}`;
    },
  };
}

function scheduledRun(data: {
  minutesScheduled: number;
  requeueCount?: number;
}): RunbookExecution {
  const run: RunbookExecution = new RunbookExecution();
  run._id = ObjectID.generate().toString();
  run.projectId = new ObjectID(PROJECT_ID);
  run.runbookId = new ObjectID(RUNBOOK_ID);
  run.runbookNameSnapshot = "Nightly restore drill";
  run.status = RunbookExecutionStatus.Scheduled;
  run.requeueCount = data.requeueCount ?? 0;
  run.updatedAt = new Date(NOW.getTime() - data.minutesScheduled * MINUTE_MS);
  return run;
}

async function settle(run: RunbookExecution): Promise<RunbookLostRunOutcome> {
  return await RunbookLostRuns.requeueOrFailRun({
    run: run,
    now: NOW,
    enqueue: async (runbookExecutionId: ObjectID): Promise<void> => {
      enqueued.push(runbookExecutionId.toString());
    },
  });
}

async function pass(deadline?: JobDeadline): Promise<RunbookLostRunsSummary> {
  return await RunbookLostRuns.requeueOrFailLostRuns({
    now: NOW,
    deadline: deadline,
    enqueue: async (runbookExecutionId: ObjectID): Promise<void> => {
      enqueued.push(runbookExecutionId.toString());
    },
  });
}

interface Read {
  query: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
}

function reads(): Array<Read> {
  return findBy.mock.calls.map((call: Array<unknown>): Read => {
    return call[0] as Read;
  });
}

function sqlOf(operator: unknown): string {
  return (operator as FindOperator<unknown>).getSql!("column");
}

function valueOf(operator: unknown): unknown {
  return Object.values(
    (operator as FindOperator<unknown>).objectLiteralParameters || {},
  )[0];
}

beforeEach(() => {
  jobs = new Map<string, QueuedJob>();
  evals = [];
  enqueued = [];
  writes = [];
  movedOn = new Set<string>();
  pages = [];

  jest.spyOn(Queue, "getQueue").mockReturnValue(fakeQueue() as never);

  findBy = jest
    .spyOn(RunbookExecutionService, "findBy")
    .mockImplementation((async (): Promise<Array<RunbookExecution>> => {
      return pages.shift() || [];
    }) as never);

  jest
    .spyOn(RunbookExecutionService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: Record<string, unknown>;
      expectedData: Record<string, unknown>;
      skipUpdateDateColumn?: boolean;
    }): Promise<boolean> => {
      writes.push({
        id: input.id.toString(),
        data: input.data,
        expectedData: input.expectedData,
        skipUpdateDateColumn: Boolean(input.skipUpdateDateColumn),
      });
      return !movedOn.has(input.id.toString());
    }) as never);

  recordRunbookExecutions = jest
    .spyOn(OwnChangeRecorder, "recordRunbookExecutions")
    .mockImplementation((): void => {
      return undefined;
    });

  recordUpdate = jest
    .spyOn(AuditLogService, "recordUpdate")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a Scheduled run whose job is still in the queue", () => {
  test.each([
    "waiting",
    "prioritized",
    "delayed",
    "active",
    "waiting-children",
  ])(
    "is left as it is while its job is %s, however long it has waited and however often it was queued again",
    async (state: string) => {
      const run: RunbookExecution = scheduledRun({
        minutesScheduled: 30 * 60,
        requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES,
      });
      jobs.set(run._id!.toString(), { jobId: "41", state: state });

      expect(await settle(run)).toBe(RunbookLostRunOutcome.StillQueued);
      expect(writes).toEqual([]);
      expect(enqueued).toEqual([]);
      expect(evals).toEqual([]);
    },
  );
});

describe("a Scheduled run whose job was lost", () => {
  test("is queued again, counted with when, held to the run still Scheduled with the count read, and its wait kept", async () => {
    const run: RunbookExecution = scheduledRun({ minutesScheduled: 7 });

    expect(await settle(run)).toBe(RunbookLostRunOutcome.Requeued);
    // Only a run's end is in the audit log, not OneUptime queuing it again.
    expect(recordUpdate).not.toHaveBeenCalled();

    expect(writes).toEqual([
      {
        id: run._id!.toString(),
        data: { requeueCount: 1, lastRequeuedAt: NOW },
        expectedData: {
          status: RunbookExecutionStatus.Scheduled,
          requeueCount: 0,
        },
        skipUpdateDateColumn: true,
      },
    ]);
    expect(enqueued).toEqual([run._id!.toString()]);
  });

  test.each(["completed", "failed", "unknown"])(
    "whose deduplication id still names a job that is %s: the id is taken away, only while it names that job, and the run is queued again",
    async (state: string) => {
      const run: RunbookExecution = scheduledRun({
        minutesScheduled: 60,
        requeueCount: 1,
      });
      jobs.set(run._id!.toString(), { jobId: "41", state: state });

      expect(await settle(run)).toBe(RunbookLostRunOutcome.Requeued);

      expect(evals).toHaveLength(1);
      expect(evals[0]!.slice(1)).toEqual([
        1,
        `bull:Runbook:de:runbook-execution-${run._id!.toString()}`,
        "41",
      ]);
      expect(String(evals[0]![0])).toContain(
        'redis.call("GET", KEYS[1]) == ARGV[1]',
      );
      expect(writes[0]!.data["requeueCount"]).toBe(2);
      expect(enqueued).toEqual([run._id!.toString()]);
    },
  );

  test(`is failed, with why, once it is lost again after it was queued again ${RUNBOOK_LOST_RUN_MAX_REQUEUES} times - and its schedule is free`, async () => {
    const run: RunbookExecution = scheduledRun({
      minutesScheduled: 25,
      requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES,
    });

    expect(await settle(run)).toBe(RunbookLostRunOutcome.Failed);

    expect(writes).toEqual([
      {
        id: run._id!.toString(),
        data: {
          status: RunbookExecutionStatus.Failed,
          completedAt: NOW,
          failureReason: RUNBOOK_RUN_LOST_AGAIN_REASON,
        },
        expectedData: { status: RunbookExecutionStatus.Scheduled },
        skipUpdateDateColumn: false,
      },
    ]);
    expect(enqueued).toEqual([]);
    expect(ACTIVE_RUNBOOK_EXECUTION_STATUSES).not.toContain(
      RunbookExecutionStatus.Failed,
    );
    // As every write that ends a run does.
    expect(recordRunbookExecutions).toHaveBeenCalledWith([
      new ObjectID(run._id!.toString()),
    ]);

    // In the audit log as OneUptime's, as a run timed out is.
    expect(recordUpdate).toHaveBeenCalledTimes(1);

    const recorded: Parameters<typeof AuditLogService.recordUpdate>[0] =
      recordUpdate.mock.calls[0]![0];

    expect(recorded.model).toBeInstanceOf(RunbookExecution);
    expect(recorded.before).toBeInstanceOf(RunbookExecution);
    expect(recorded.itemId.toString()).toBe(run._id!.toString());

    const before: RunbookExecution = recorded.before as RunbookExecution;

    expect(before.status).toBe(RunbookExecutionStatus.Scheduled);
    expect(before.projectId?.toString()).toBe(PROJECT_ID);
    expect(before.runbookNameSnapshot).toBe("Nightly restore drill");
    expect(recorded.updatedFields).toEqual({
      status: RunbookExecutionStatus.Failed,
      completedAt: NOW,
      failureReason: RUNBOOK_RUN_LOST_AGAIN_REASON,
    });
    expect(recorded.props).toEqual({
      isRoot: true,
      tenantId: new ObjectID(PROJECT_ID),
    });
  });

  test("is failed, with why, when it has been Scheduled for more than a day", async () => {
    const run: RunbookExecution = scheduledRun({
      minutesScheduled: RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS / MINUTE_MS + 1,
    });

    expect(await settle(run)).toBe(RunbookLostRunOutcome.Failed);
    expect(writes[0]!.data["failureReason"]).toBe(
      RUNBOOK_RUN_LOST_TOO_LONG_REASON,
    );
    expect(enqueued).toEqual([]);
  });

  test("is queued again, not failed, a minute short of a day", async () => {
    const run: RunbookExecution = scheduledRun({
      minutesScheduled: RUNBOOK_LOST_RUN_MAX_WAIT_IN_MS / MINUTE_MS - 1,
      requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES - 1,
    });

    expect(await settle(run)).toBe(RunbookLostRunOutcome.Requeued);
  });

  test("that a worker took, or someone cancelled, meanwhile is neither queued again nor failed", async () => {
    const lost: RunbookExecution = scheduledRun({ minutesScheduled: 10 });
    const tooOld: RunbookExecution = scheduledRun({
      minutesScheduled: 2 * 24 * 60,
    });
    movedOn.add(lost._id!.toString());
    movedOn.add(tooOld._id!.toString());

    expect(await settle(lost)).toBe(RunbookLostRunOutcome.MovedOn);
    expect(await settle(tooOld)).toBe(RunbookLostRunOutcome.MovedOn);
    expect(enqueued).toEqual([]);
    expect(recordRunbookExecutions).not.toHaveBeenCalled();
    expect(recordUpdate).not.toHaveBeenCalled();
  });

  test("its failure says why in a sentence the reason column takes", () => {
    expect(RUNBOOK_RUN_LOST_AGAIN_REASON).toBe(
      "Queued, but no worker took this run: its job in OneUptime's queue was lost 4 times, for example because the queue's server (Valkey) restarted without keeping its data, and OneUptime stopped queuing it again. Run the runbook again.",
    );
    expect(RUNBOOK_RUN_LOST_TOO_LONG_REASON).toBe(
      "Queued, but no worker took this run within 24 hours: its job in OneUptime's queue was lost, for example because the queue's server (Valkey) restarted without keeping its data. Run the runbook again.",
    );

    for (const reason of [
      RUNBOOK_RUN_LOST_AGAIN_REASON,
      RUNBOOK_RUN_LOST_TOO_LONG_REASON,
    ]) {
      expect(reason.length).toBeLessThanOrEqual(500);
    }
  });
});

describe("a pass", () => {
  test("reads the runs Scheduled for five minutes and more, the one waiting longest first", async () => {
    await pass();

    expect(reads()).toHaveLength(1);

    const read: Read = reads()[0]!;

    expect(read.query["status"]).toBe(RunbookExecutionStatus.Scheduled);
    expect(sqlOf(read.query["updatedAt"])).toMatch(/^\(column < :/);
    expect((valueOf(read.query["updatedAt"]) as Date).getTime()).toBe(
      NOW.getTime() - RUNBOOK_LOST_RUN_GRACE_IN_MS,
    );
    expect(read.sort).toEqual({ updatedAt: SortOrder.Ascending });
    expect(read.limit).toBe(RUNBOOK_LOST_RUN_READ_SIZE);
    expect(read.skip).toBe(0);
  });

  test("reads past the runs it left Scheduled, so a backlog still queued does not hide a lost run behind it", async () => {
    const backlog: Array<RunbookExecution> = Array.from(
      { length: RUNBOOK_LOST_RUN_READ_SIZE },
      (): RunbookExecution => {
        const run: RunbookExecution = scheduledRun({ minutesScheduled: 90 });
        jobs.set(run._id!.toString(), { jobId: run._id!, state: "waiting" });
        return run;
      },
    );
    // Lost too long ago: failed, so it leaves the runs read.
    backlog[3] = scheduledRun({ minutesScheduled: 3 * 24 * 60 });
    const lost: RunbookExecution = scheduledRun({ minutesScheduled: 20 });
    pages = [backlog, [lost]];

    const summary: RunbookLostRunsSummary = await pass();

    expect(
      reads().map((read: Read): number => {
        return read.skip;
      }),
    ).toEqual([0, RUNBOOK_LOST_RUN_READ_SIZE - 1]);
    expect(summary).toMatchObject({
      checked: RUNBOOK_LOST_RUN_READ_SIZE + 1,
      stillQueued: RUNBOOK_LOST_RUN_READ_SIZE - 1,
      requeued: 1,
      failed: 1,
      movedOn: 0,
      errors: 0,
      isCutShort: false,
    });
    expect(enqueued).toEqual([lost._id!.toString()]);
  });

  test("counts a run it cannot look at, logs it, and goes on with the others", async () => {
    const unreadable: RunbookExecution = scheduledRun({ minutesScheduled: 40 });
    const lost: RunbookExecution = scheduledRun({ minutesScheduled: 30 });
    pages = [[unreadable, lost]];

    const refusal: Error = new Error("Connection is closed.");
    jest
      .spyOn(RunbookLostRuns, "isJobInQueue")
      .mockImplementation(async (runbookExecutionId: ObjectID) => {
        if (runbookExecutionId.toString() === unreadable._id!.toString()) {
          throw refusal;
        }

        return false;
      });

    const summary: RunbookLostRunsSummary = await pass();

    expect(summary).toMatchObject({
      checked: 2,
      requeued: 1,
      errors: 1,
      firstError: refusal,
    });
    expect(enqueued).toEqual([lost._id!.toString()]);
  });

  test("starts nothing once its deadline has passed", async () => {
    pages = [[scheduledRun({ minutesScheduled: 30 })]];

    const deadline: JobDeadline = JobDeadline.none();
    deadline.end();

    const summary: RunbookLostRunsSummary = await pass(deadline);

    expect(findBy).not.toHaveBeenCalled();
    expect(summary.isCutShort).toBe(true);
    expect(enqueued).toEqual([]);
  });
});
