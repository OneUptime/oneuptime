/*
 * A new record's follow-up job, run on a worker (RecordCreatedFollowUpRun,
 * #12323): the rest of its steps once its server handed them over, or every
 * step when that server stopped first and the job's lease ran out. A run
 * that fails is run again by BullMQ, from the first step not done; its last
 * lets go of the messages held behind the record's "Created" message.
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
import AlertService from "../../../../Server/Services/AlertService";
import IncidentService from "../../../../Server/Services/IncidentService";
import CreatedFollowUpSteps from "../../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import {
  CreatedRecordType,
  RecordCreatedFollowUpStage,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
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
  context: Record<string, unknown>;
  isTakeOver: boolean;
  steps: CreatedFollowUpSteps;
}

let incidentRun: Mock;
let alertRun: Mock;
let postHeld: Mock;

function job(data: {
  recordType?: unknown;
  recordId?: unknown;
  stage?: RecordCreatedFollowUpStage;
  progress?: unknown;
  attemptsMade?: number;
  attempts?: number;
}): QueueJob & { updateProgress: Mock } {
  return {
    data: {
      recordType: data.recordType,
      recordId: data.recordId,
      projectId: ObjectID.generate().toString(),
      stage: data.stage || RecordCreatedFollowUpStage.Rest,
      context: { startingStage: "Open" },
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
  postHeld = jest.fn(async () => {});

  jest
    .spyOn(IncidentService, "runCreatedFollowUpJob")
    .mockImplementation(incidentRun as never);
  jest
    .spyOn(AlertService, "runCreatedFollowUpJob")
    .mockImplementation(alertRun as never);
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
    },
  );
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
