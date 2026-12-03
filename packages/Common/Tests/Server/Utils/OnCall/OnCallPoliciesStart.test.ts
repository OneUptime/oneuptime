/*
 * Whether a new record's on-call policies were started before
 * (OnCallPoliciesStart, #12323): the run of its create's steps that marks
 * the start pages them all; a later one - the follow-up job taking over from
 * a server that stopped, or its own retry - pages only those no execution
 * log names. A page is never skipped for want of the mark, and never
 * guessed at when the logs cannot be read.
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

import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import logger from "../../../../Server/Utils/Logger";
import OnCallPoliciesStart, {
  OnCallPoliciesStarted,
} from "../../../../Server/Utils/OnCall/OnCallPoliciesStart";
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

let findBy: Mock;
const incidentId: ObjectID = ObjectID.generate();

function log(policyId: string | undefined): OnCallDutyPolicyExecutionLog {
  const row: OnCallDutyPolicyExecutionLog = new OnCallDutyPolicyExecutionLog();
  if (policyId) {
    row.onCallDutyPolicyId = new ObjectID(policyId);
  }
  return row;
}

function claim(answer: boolean | Error): Promise<OnCallPoliciesStarted> {
  return OnCallPoliciesStart.claim({
    claim: async (): Promise<boolean> => {
      if (answer instanceof Error) {
        throw answer;
      }
      return answer;
    },
    record: { triggeredByIncidentId: incidentId },
    logAttributes: { incidentId: incidentId.toString() },
  });
}

beforeEach(() => {
  findBy = jest.fn(async () => {
    return [];
  });
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService, "findBy")
    .mockImplementation(findBy as never);
  (logger.warn as Mock).mockClear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("OnCallPoliciesStart.claim", () => {
  test("the run that marks the start pages every policy, and reads no log", async () => {
    const started: OnCallPoliciesStarted = await claim(true);

    expect(started.startedBefore).toBe(false);
    expect(started.policiesRun.size).toBe(0);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("a run that finds the start marked pages only the policies no execution log for the record names", async () => {
    const ran: ObjectID = ObjectID.generate();
    const notReached: ObjectID = ObjectID.generate();
    findBy.mockResolvedValue([
      log(ran.toString().toUpperCase()),
      log(undefined),
    ]);

    const started: OnCallPoliciesStarted = await claim(false);

    expect(started.startedBefore).toBe(true);
    expect(OnCallPoliciesStart.hasRun(started, ran)).toBe(true);
    expect(OnCallPoliciesStart.hasRun(started, ran.toString())).toBe(true);
    expect(OnCallPoliciesStart.hasRun(started, notReached)).toBe(false);

    // The logs of this record, as OneUptime reads them.
    const query: { query: Record<string, unknown>; props: unknown } = findBy
      .mock.calls[0]![0] as { query: Record<string, unknown>; props: unknown };
    expect(query.query).toEqual({ triggeredByIncidentId: incidentId });
    expect(query.props).toEqual({ isRoot: true });
  });

  test("a mark that cannot be written never skips a page: every policy is paged, as if it had been", async () => {
    const started: OnCallPoliciesStarted = await claim(
      new Error("The database is gone"),
    );

    expect(started.startedBefore).toBe(false);
    expect(findBy).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("They are paged anyway"),
      { incidentId: incidentId.toString() },
    );
  });

  test("logs that cannot be read are not guessed at: the claim throws, so the job runs the step again", async () => {
    findBy.mockRejectedValue(new Error("The database is gone"));

    await expect(claim(false)).rejects.toThrow("The database is gone");
  });
});
