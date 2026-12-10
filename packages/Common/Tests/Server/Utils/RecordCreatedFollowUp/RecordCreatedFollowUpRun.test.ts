/*
 * A new record's follow-up job, run on a worker (RecordCreatedFollowUpRun,
 * #12323): the rest of its steps once its server handed them over, or every
 * step when that server stopped first and the job's lease ran out. A run
 * that fails is run again by BullMQ, from the first step not done; its last
 * lets go of the messages held behind the record's "Created" message. The
 * record is an incident, an alert, or an incident or alert episode (#12531).
 *
 * The same worker runs a record's state-change job (RecordStateChangeFollowUp,
 * #12321): the state changes a monitor's evaluation made, posted in order by
 * the record's state timeline service.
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

import { QueueJob } from "../../../../Server/Infrastructure/Queue";
import AlertEpisodeService from "../../../../Server/Services/AlertEpisodeService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import IncidentEpisodeService from "../../../../Server/Services/IncidentEpisodeService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import CreatedFollowUpSteps from "../../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import {
  CreatedRecordType,
  RecordCreatedFollowUpStage,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import RecordStateChangeFollowUp, {
  PostWaitingStateChange,
  RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import WorkspaceCreatedMessageFirst from "../../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type Mock = ReturnType<typeof jest.fn>;

interface RunArgs {
  incidentId?: ObjectID;
  alertId?: ObjectID;
  incidentEpisodeId?: ObjectID;
  alertEpisodeId?: ObjectID;
  context: Record<string, unknown>;
  isTakeOver: boolean;
  steps: CreatedFollowUpSteps;
}

let incidentRun: Mock;
let alertRun: Mock;
let incidentEpisodeRun: Mock;
let alertEpisodeRun: Mock;
let postHeld: Mock;

function job(data: {
  recordType?: unknown;
  recordId?: unknown;
  stage?: RecordCreatedFollowUpStage;
  progress?: unknown;
  attemptsMade?: number;
  attempts?: number;
  firstStepsLeft?: unknown;
}): QueueJob & { updateProgress: Mock } {
  return {
    data: {
      recordType: data.recordType,
      recordId: data.recordId,
      projectId: ObjectID.generate().toString(),
      stage: data.stage || RecordCreatedFollowUpStage.Rest,
      context: { startingStage: "Open" },
      ...(data.firstStepsLeft !== undefined
        ? { firstStepsLeft: data.firstStepsLeft }
        : {}),
    },
    progress: data.progress ?? 0,
    attemptsMade: data.attemptsMade ?? 0,
    opts: { attempts: data.attempts ?? 6 },
    updateProgress: jest.fn(async () => {}),
  } as unknown as QueueJob & { updateProgress: Mock };
}

beforeEach(() => {
  incidentRun = jest.fn(async () => {});
  alertRun = jest.fn(async () => {});
  incidentEpisodeRun = jest.fn(async () => {});
  alertEpisodeRun = jest.fn(async () => {});
  postHeld = jest.fn(async () => {});

  jest
    .spyOn(IncidentService, "runCreatedFollowUpJob")
    .mockImplementation(incidentRun as never);
  jest
    .spyOn(AlertService, "runCreatedFollowUpJob")
    .mockImplementation(alertRun as never);
  jest
    .spyOn(IncidentEpisodeService, "runCreatedFollowUpJob")
    .mockImplementation(incidentEpisodeRun as never);
  jest
    .spyOn(AlertEpisodeService, "runCreatedFollowUpJob")
    .mockImplementation(alertEpisodeRun as never);
  jest
    .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
    .mockImplementation(postHeld as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("RecordCreatedFollowUpRun.run", () => {
  test("an incident handed over: its service runs the rest of its steps, with its create's context", async () => {
    const incidentId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      job({
        recordType: CreatedRecordType.Incident,
        recordId: incidentId.toString(),
      }),
    );

    expect(alertRun).not.toHaveBeenCalled();
    expect(incidentRun).toHaveBeenCalledTimes(1);
    const args: RunArgs = incidentRun.mock.calls[0]![0] as RunArgs;
    expect(args.incidentId!.toString()).toBe(incidentId.toString());
    expect(args.context).toEqual({ startingStage: "Open" });
    expect(args.isTakeOver).toBe(false);
  });

  test("a job still at its first steps - its server stopped before handing them over - takes every step over", async () => {
    const alertId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      job({
        recordType: CreatedRecordType.Alert,
        recordId: alertId.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
      }),
    );

    expect(incidentRun).not.toHaveBeenCalled();
    const args: RunArgs = alertRun.mock.calls[0]![0] as RunArgs;
    expect(args.alertId!.toString()).toBe(alertId.toString());
    expect(args.isTakeOver).toBe(true);
  });

  test("starts at the first step an earlier run did not do, and saves each step it does on the job", async () => {
    const running: QueueJob & { updateProgress: Mock } = job({
      recordType: CreatedRecordType.Incident,
      recordId: ObjectID.generate().toString(),
      progress: { done: ["channels"], values: {} },
    });

    incidentRun.mockImplementation((async (args: RunArgs): Promise<void> => {
      const ran: Array<string> = [];
      for (const name of ["channels", "created feed"]) {
        await args.steps.run(name, async () => {
          ran.push(name);
        });
      }
      expect(ran).toEqual(["created feed"]);
    }) as never);

    await RecordCreatedFollowUpRun.run(running);

    expect(incidentRun).toHaveBeenCalledTimes(1);
    expect(running.updateProgress).toHaveBeenCalledWith({
      done: ["channels", "created feed"],
      values: {},
    });
  });

  test("a run that fails is thrown to BullMQ, which runs it again; the held messages stay held for it", async () => {
    incidentRun.mockRejectedValue(new Error("The database is gone"));

    await expect(
      RecordCreatedFollowUpRun.run(
        job({
          recordType: CreatedRecordType.Incident,
          recordId: ObjectID.generate().toString(),
          attemptsMade: 2,
        }),
      ),
    ).rejects.toThrow("The database is gone");

    expect(postHeld).not.toHaveBeenCalled();
  });

  test('its last run that fails lets go of the messages held behind "Created", then fails', async () => {
    const incidentId: ObjectID = ObjectID.generate();
    incidentRun.mockRejectedValue(new Error("The database is gone"));

    await expect(
      RecordCreatedFollowUpRun.run(
        job({
          recordType: CreatedRecordType.Incident,
          recordId: incidentId.toString(),
          attemptsMade: 5,
          attempts: 6,
        }),
      ),
    ).rejects.toThrow("The database is gone");

    expect(postHeld).toHaveBeenCalledTimes(1);
    expect(
      (
        postHeld.mock.calls[0]![0] as { incidentId: ObjectID }
      ).incidentId.toString(),
    ).toBe(incidentId.toString());
  });

  test("REGRESSION: an incident episode handed over: its own service runs the rest of its steps, with its create's context (#12531)", async () => {
    const incidentEpisodeId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      job({
        recordType: CreatedRecordType.IncidentEpisode,
        recordId: incidentEpisodeId.toString(),
      }),
    );

    expect(incidentRun).not.toHaveBeenCalled();
    expect(alertRun).not.toHaveBeenCalled();
    expect(alertEpisodeRun).not.toHaveBeenCalled();
    expect(incidentEpisodeRun).toHaveBeenCalledTimes(1);
    const args: RunArgs = incidentEpisodeRun.mock.calls[0]![0] as RunArgs;
    expect(args.incidentEpisodeId!.toString()).toBe(
      incidentEpisodeId.toString(),
    );
    expect(args.context).toEqual({ startingStage: "Open" });
    expect(args.isTakeOver).toBe(false);
  });

  test("REGRESSION: an alert episode's job still at its first steps - its server stopped before handing them over - takes every step over (#12531)", async () => {
    const alertEpisodeId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      job({
        recordType: CreatedRecordType.AlertEpisode,
        recordId: alertEpisodeId.toString(),
        stage: RecordCreatedFollowUpStage.FirstSteps,
        progress: { done: ["privacy"], values: {} },
      }),
    );

    expect(incidentEpisodeRun).not.toHaveBeenCalled();
    expect(alertRun).not.toHaveBeenCalled();
    const args: RunArgs = alertEpisodeRun.mock.calls[0]![0] as RunArgs;
    expect(args.alertEpisodeId!.toString()).toBe(alertEpisodeId.toString());
    expect(args.isTakeOver).toBe(true);
    // What its server told the job it had done is not done again.
    expect(args.steps.isDone("privacy")).toBe(true);
    expect(args.steps.isDone("paging")).toBe(false);
  });

  test.each([
    [CreatedRecordType.IncidentEpisode, "incidentEpisodeId"],
    [CreatedRecordType.AlertEpisode, "alertEpisodeId"],
  ])(
    'an episode\'s last run that fails lets go of the messages held behind its "Created", by its own key - %s',
    async (recordType: CreatedRecordType, key: string) => {
      const episodeId: ObjectID = ObjectID.generate();
      incidentEpisodeRun.mockRejectedValue(new Error("The database is gone"));
      alertEpisodeRun.mockRejectedValue(new Error("The database is gone"));

      await expect(
        RecordCreatedFollowUpRun.run(
          job({
            recordType: recordType,
            recordId: episodeId.toString(),
            attemptsMade: 5,
            attempts: 6,
          }),
        ),
      ).rejects.toThrow("The database is gone");

      expect(postHeld).toHaveBeenCalledTimes(1);
      const released: Record<string, ObjectID> = postHeld.mock
        .calls[0]![0] as Record<string, ObjectID>;
      expect(Object.keys(released)).toEqual([key]);
      expect(released[key]!.toString()).toBe(episodeId.toString());
    },
  );

  /*
   * A first step that failed where the record was made, left to the job with
   * the rest (#13595), reaches its service with its steps - which runs it
   * before the rest, and again from it when a run fails, but on the job's
   * last attempt.
   */
  test.each([
    [CreatedRecordType.Incident, "incidentRun"],
    [CreatedRecordType.Alert, "alertRun"],
    [CreatedRecordType.IncidentEpisode, "incidentEpisodeRun"],
    [CreatedRecordType.AlertEpisode, "alertEpisodeRun"],
  ])(
    "REGRESSION: a %s's first step left to the job where it was made reaches its service with the steps it runs (#13595)",
    async (recordType: CreatedRecordType, runName: string) => {
      const runs: Record<string, Mock> = {
        incidentRun,
        alertRun,
        incidentEpisodeRun,
        alertEpisodeRun,
      };

      await RecordCreatedFollowUpRun.run(
        job({
          recordType: recordType,
          recordId: ObjectID.generate().toString(),
          firstStepsLeft: { paging: { observerPolicyIds: ["a policy"] } },
        }),
      );

      const args: RunArgs = runs[runName]!.mock.calls[0]![0] as RunArgs;
      expect(args.isTakeOver).toBe(false);
      expect(args.steps.getLeft("paging")).toEqual({
        observerPolicyIds: ["a policy"],
      });
      expect(args.steps.getLeft("channels")).toBeNull();
    },
  );

  test("a job that names no step left has none left", async () => {
    await RecordCreatedFollowUpRun.run(
      job({
        recordType: CreatedRecordType.Incident,
        recordId: ObjectID.generate().toString(),
      }),
    );

    const args: RunArgs = incidentRun.mock.calls[0]![0] as RunArgs;
    expect(args.steps.getLeft("paging")).toBeNull();
  });

  test.each([
    ["not its last", 4, false],
    ["its last", 5, true],
  ])(
    "on a run that is %s, a step left to the job that fails again throws, so the job runs again from it - or, at the last, goes on to the rest",
    async (_which: string, attemptsMade: number, isLast: boolean) => {
      let failed: unknown = null;

      incidentRun.mockImplementation((async (args: RunArgs): Promise<void> => {
        try {
          await args.steps.runLeft("paging", async () => {
            throw new Error("The database is gone");
          });
        } catch (error) {
          failed = error;
        }
      }) as never);

      await RecordCreatedFollowUpRun.run(
        job({
          recordType: CreatedRecordType.Incident,
          recordId: ObjectID.generate().toString(),
          firstStepsLeft: { paging: {} },
          attemptsMade: attemptsMade,
          attempts: 6,
        }),
      );

      if (isLast) {
        expect(failed).toBeNull();
      } else {
        expect(String(failed)).toContain("The database is gone");
      }
    },
  );

  test("an episode's run that fails, not for the last time, keeps its held messages held for the next", async () => {
    incidentEpisodeRun.mockRejectedValue(new Error("The database is gone"));

    await expect(
      RecordCreatedFollowUpRun.run(
        job({
          recordType: CreatedRecordType.IncidentEpisode,
          recordId: ObjectID.generate().toString(),
          attemptsMade: 1,
        }),
      ),
    ).rejects.toThrow("The database is gone");

    expect(postHeld).not.toHaveBeenCalled();
  });

  test.each([
    ["no record type", { recordId: ObjectID.generate().toString() }],
    [
      "a record type it does not know",
      { recordType: "Episode", recordId: "x" },
    ],
    ["no record id", { recordType: CreatedRecordType.Alert }],
  ])(
    "a job with %s is dropped, and never retried",
    async (
      _what: string,
      data: { recordType?: unknown; recordId?: unknown },
    ) => {
      await RecordCreatedFollowUpRun.run(job(data));

      expect(incidentRun).not.toHaveBeenCalled();
      expect(alertRun).not.toHaveBeenCalled();
      expect(incidentEpisodeRun).not.toHaveBeenCalled();
      expect(alertEpisodeRun).not.toHaveBeenCalled();
    },
  );
});

describe("RecordCreatedFollowUpRun.run - a record's state-change job (#12321)", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();

  interface PostWaitingArgs {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    isFinalAttempt: boolean;
    post: PostWaitingStateChange;
  }

  let postWaiting: Mock;
  let queueJob: Mock;
  let incidentPost: Mock;
  let alertPost: Mock;

  function stateChangeJob(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    attemptsMade?: number;
  }): QueueJob {
    return {
      name: RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
      data: {
        recordType: data.recordType,
        recordId: data.recordId.toString(),
        projectId: PROJECT_ID.toString(),
      },
      attemptsMade: data.attemptsMade ?? 0,
      opts: { attempts: RecordStateChangeFollowUp.JOB_ATTEMPTS },
    } as unknown as QueueJob;
  }

  beforeEach(() => {
    postWaiting = jest.fn(async () => {
      return { posted: 1, unreadable: 0, leftOut: 0, isMoreWaiting: false };
    });
    queueJob = jest.fn(async () => {});
    incidentPost = jest.fn(async () => {});
    alertPost = jest.fn(async () => {});

    jest
      .spyOn(RecordStateChangeFollowUp, "postWaiting")
      .mockImplementation(postWaiting as never);
    jest
      .spyOn(RecordStateChangeFollowUp, "queueJob")
      .mockImplementation(queueJob as never);
    jest
      .spyOn(IncidentStateTimelineService, "postWaitingStateChange")
      .mockImplementation(incidentPost as never);
    jest
      .spyOn(AlertStateTimelineService, "postWaitingStateChange")
      .mockImplementation(alertPost as never);
  });

  test("an incident's: posts the state changes waiting in its line, each through the incident's state timeline - no step of its create runs", async () => {
    const incidentId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      stateChangeJob({
        recordType: CreatedRecordType.Incident,
        recordId: incidentId,
      }),
    );

    expect(incidentRun).not.toHaveBeenCalled();
    expect(alertRun).not.toHaveBeenCalled();
    expect(postWaiting).toHaveBeenCalledTimes(1);

    const args: PostWaitingArgs = postWaiting.mock
      .calls[0]![0] as PostWaitingArgs;
    expect(args.recordType).toBe(CreatedRecordType.Incident);
    expect(args.recordId.toString()).toBe(incidentId.toString());
    expect(args.isFinalAttempt).toBe(false);

    await args.post({
      projectId: PROJECT_ID,
      post: { feedInfoInMarkdown: "x" },
    });
    expect(alertPost).not.toHaveBeenCalled();
    expect(incidentPost).toHaveBeenCalledWith({
      incidentId: incidentId,
      projectId: PROJECT_ID,
      post: { feedInfoInMarkdown: "x" },
    });
  });

  test("an alert's: each through the alert's state timeline", async () => {
    const alertId: ObjectID = ObjectID.generate();

    await RecordCreatedFollowUpRun.run(
      stateChangeJob({
        recordType: CreatedRecordType.Alert,
        recordId: alertId,
      }),
    );

    const args: PostWaitingArgs = postWaiting.mock
      .calls[0]![0] as PostWaitingArgs;
    expect(args.recordType).toBe(CreatedRecordType.Alert);

    await args.post({
      projectId: PROJECT_ID,
      post: { feedInfoInMarkdown: "x" },
    });
    expect(incidentPost).not.toHaveBeenCalled();
    expect(alertPost).toHaveBeenCalledWith({
      alertId: alertId,
      projectId: PROJECT_ID,
      post: { feedInfoInMarkdown: "x" },
    });
  });

  test.each([
    CreatedRecordType.IncidentEpisode,
    CreatedRecordType.AlertEpisode,
  ])(
    "a state-change job for an episode - whose state changes wait in no line - is dropped: %s",
    async (recordType: CreatedRecordType) => {
      await RecordCreatedFollowUpRun.run(
        stateChangeJob({
          recordType: recordType,
          recordId: ObjectID.generate(),
        }),
      );

      expect(postWaiting).not.toHaveBeenCalled();
      expect(incidentEpisodeRun).not.toHaveBeenCalled();
      expect(alertEpisodeRun).not.toHaveBeenCalled();
    },
  );

  test("tells the line whether this is the job's last attempt", async () => {
    await RecordCreatedFollowUpRun.run(
      stateChangeJob({
        recordType: CreatedRecordType.Incident,
        recordId: ObjectID.generate(),
        attemptsMade: RecordStateChangeFollowUp.JOB_ATTEMPTS - 1,
      }),
    );

    expect(
      (postWaiting.mock.calls[0]![0] as PostWaitingArgs).isFinalAttempt,
    ).toBe(true);
  });

  test("a run that fails is thrown to BullMQ, which runs it again - and queues no other job, nor lets go of any held message", async () => {
    postWaiting.mockImplementation(async () => {
      throw new Error("Valkey is not connected");
    });

    await expect(
      RecordCreatedFollowUpRun.run(
        stateChangeJob({
          recordType: CreatedRecordType.Incident,
          recordId: ObjectID.generate(),
        }),
      ),
    ).rejects.toThrow("Valkey is not connected");

    expect(queueJob).not.toHaveBeenCalled();
    expect(postHeld).not.toHaveBeenCalled();
  });

  test("its last run that fails first queues the record's next job, a while later, so what still waits is never left without one - then fails", async () => {
    const alertId: ObjectID = ObjectID.generate();
    postWaiting.mockImplementation(async () => {
      throw new Error("Valkey is not connected");
    });

    await expect(
      RecordCreatedFollowUpRun.run(
        stateChangeJob({
          recordType: CreatedRecordType.Alert,
          recordId: alertId,
          attemptsMade: RecordStateChangeFollowUp.JOB_ATTEMPTS - 1,
        }),
      ),
    ).rejects.toThrow("Valkey is not connected");

    expect(queueJob).toHaveBeenCalledTimes(1);
    const queued: {
      recordType: CreatedRecordType;
      recordId: ObjectID;
      projectId: ObjectID;
      delayInMs: number;
    } = queueJob.mock.calls[0]![0] as never;
    expect(queued.recordType).toBe(CreatedRecordType.Alert);
    expect(queued.recordId.toString()).toBe(alertId.toString());
    expect(queued.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(queued.delayInMs).toBe(RecordStateChangeFollowUp.RETRY_LATER_MS);
  });

  test("its last run still fails with its own error when even the next job cannot be queued", async () => {
    postWaiting.mockImplementation(async () => {
      throw new Error("Valkey is not connected");
    });
    queueJob.mockImplementation(async () => {
      throw new Error("queue unavailable");
    });

    await expect(
      RecordCreatedFollowUpRun.run(
        stateChangeJob({
          recordType: CreatedRecordType.Incident,
          recordId: ObjectID.generate(),
          attemptsMade: RecordStateChangeFollowUp.JOB_ATTEMPTS - 1,
        }),
      ),
    ).rejects.toThrow("Valkey is not connected");
  });
});

describe("RecordCreatedFollowUpRun.isFinalAttempt", () => {
  test.each([
    [0, 6, false],
    [4, 6, false],
    [5, 6, true],
    [0, 1, true],
    [0, undefined, true],
  ])(
    "%i attempts failed before, of %s: final is %s",
    (attemptsMade: number, attempts: number | undefined, final: boolean) => {
      expect(
        RecordCreatedFollowUpRun.isFinalAttempt({
          attemptsMade: attemptsMade,
          opts: attempts === undefined ? {} : { attempts: attempts },
        } as unknown as QueueJob),
      ).toBe(final);
    },
  );
});
