import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import {
  OnCallRulesPaging,
  getNoOnCallRulesPaging,
} from "../../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import OnCallRulesPagingOfCreate, {
  ON_CALL_RULES_PAGING_VALUE,
  RecordWithOnCallPolicies,
} from "../../../../Server/Utils/RecordCreatedFollowUp/OnCallRulesPagingOfCreate";
import { RecordCreatedFollowUpHandle } from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger");

/*
 * What a new record's on-call rules paged, worked out once for its create
 * (#13626): told to its follow-up job where it was made, as soon as the
 * rules ran; paged with by a job that takes the create over; worked out by
 * the take-over only when nothing was told, and kept for its next run.
 */

const PRIMARY: string = "13626000-5a7e-4ddd-8eee-0000000000a1";
const HELD: string = "13626000-5a7e-4ddd-8eee-0000000000a2";
const OBSERVERS: string = "13626000-5a7e-4ddd-8eee-0000000000a3";

const HOLD: OnCallRulePagingHold = {
  pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
  waitingStatusMessage:
    "Waiting for working hours. Paging starts Fri 09:00 (Europe/London).",
};

// The rules add HELD, held until working hours, and page OBSERVERS.
function rulesPaging(): OnCallRulesPaging {
  return {
    addedPolicyIds: [HELD],
    observerPolicyIds: [OBSERVERS],
    holds: new Map<string, OnCallRulePagingHold>([[HELD, HOLD]]),
  };
}

// The same, as a job's progress keeps it.
const RULES_PAGING_KEPT: JSONObject = {
  addedPolicyIds: [HELD],
  observerPolicyIds: [OBSERVERS],
  holds: {
    [HELD]: {
      pagingStartsAt: "2026-12-11T09:00:00.000Z",
      waitingStatusMessage: HOLD.waitingStatusMessage,
    },
  },
};

function policy(id: string): OnCallDutyPolicy {
  const onCallDutyPolicy: OnCallDutyPolicy = new OnCallDutyPolicy();
  onCallDutyPolicy._id = id;
  return onCallDutyPolicy;
}

function idsOf(record: RecordWithOnCallPolicies): Array<string> {
  return (record.onCallDutyPolicies || []).map(
    (listed: OnCallDutyPolicy): string => {
      return listed._id?.toString() || "";
    },
  );
}

// A job's steps, from `progress`, saving what they keep in `saved`.
function jobSteps(
  saved: Array<CreatedFollowUpProgress>,
  progress?: CreatedFollowUpProgress,
): CreatedFollowUpSteps {
  return new CreatedFollowUpSteps({
    progress: progress,
    save: async (next: CreatedFollowUpProgress): Promise<void> => {
      saved.push(JSON.parse(JSON.stringify(next)));
    },
  });
}

describe("OnCallRulesPagingOfCreate.tellJob - where the record was made", () => {
  function handle(): {
    followUp: RecordCreatedFollowUpHandle;
    told: Mock<(progress: CreatedFollowUpProgress) => Promise<void>>;
  } {
    const told: Mock<(progress: CreatedFollowUpProgress) => Promise<void>> =
      jest.fn(async (): Promise<void> => {});

    return {
      told: told,
      followUp: {
        saveFirstStepsProgress: told,
      } as unknown as RecordCreatedFollowUpHandle,
    };
  }

  test("tells the job what the rules paged, with the first steps' progress, as JSON", () => {
    const { followUp, told } = handle();

    OnCallRulesPagingOfCreate.tellJob({
      followUp: followUp,
      paging: rulesPaging(),
    });

    expect(told).toHaveBeenCalledTimes(1);
    expect(JSON.parse(JSON.stringify(told.mock.calls[0]![0]))).toEqual({
      done: [],
      values: { [ON_CALL_RULES_PAGING_VALUE]: RULES_PAGING_KEPT },
    });
  });

  test("tells nothing when the rules page nothing: a take-over working them out again repeats nothing", () => {
    const { followUp, told } = handle();

    OnCallRulesPagingOfCreate.tellJob({
      followUp: followUp,
      paging: getNoOnCallRulesPaging(),
    });

    expect(told).not.toHaveBeenCalled();
  });

  test("tells the job when the rules only page observers", () => {
    const { followUp, told } = handle();

    OnCallRulesPagingOfCreate.tellJob({
      followUp: followUp,
      paging: {
        addedPolicyIds: [],
        observerPolicyIds: [OBSERVERS],
        holds: new Map<string, OnCallRulePagingHold>(),
      },
    });

    expect(told).toHaveBeenCalledTimes(1);
  });

  test("a paging missing a part is told with that part empty - on the way to the pages, nothing throws", () => {
    const { followUp, told } = handle();

    expect(() => {
      OnCallRulesPagingOfCreate.tellJob({
        followUp: followUp,
        paging: {
          observerPolicyIds: [OBSERVERS],
        } as unknown as OnCallRulesPaging,
      });
    }).not.toThrow();

    expect(JSON.parse(JSON.stringify(told.mock.calls[0]![0]))).toEqual({
      done: [],
      values: {
        [ON_CALL_RULES_PAGING_VALUE]: {
          addedPolicyIds: [],
          observerPolicyIds: [OBSERVERS],
          holds: {},
        },
      },
    });
  });

  test("a job that cannot be told is no error: a take-over works the rules out", async () => {
    const rejecting: Mock<() => Promise<void>> = jest.fn(
      async (): Promise<void> => {
        throw new Error("Valkey is gone");
      },
    );
    const throwing: Mock<() => Promise<void>> = jest.fn((): Promise<void> => {
      throw new Error("Valkey is gone");
    });

    for (const saveFirstStepsProgress of [rejecting, throwing]) {
      expect(() => {
        OnCallRulesPagingOfCreate.tellJob({
          followUp: {
            saveFirstStepsProgress: saveFirstStepsProgress,
          } as unknown as RecordCreatedFollowUpHandle,
          paging: rulesPaging(),
        });
      }).not.toThrow();
    }

    // The rejection is caught, not left unhandled.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
    expect(rejecting).toHaveBeenCalledTimes(1);
    expect(throwing).toHaveBeenCalledTimes(1);
  });

  test("never waits on the job, and never throws, without one too", () => {
    OnCallRulesPagingOfCreate.tellJob({
      followUp: RecordCreatedFollowUpHandle.runHere(),
      paging: rulesPaging(),
    });

    const never: Mock<() => Promise<void>> = jest.fn((): Promise<void> => {
      return new Promise<void>(() => {
        // Valkey never answers.
      });
    });

    expect(
      OnCallRulesPagingOfCreate.tellJob({
        followUp: {
          saveFirstStepsProgress: never,
        } as unknown as RecordCreatedFollowUpHandle,
        paging: rulesPaging(),
      }),
    ).toBeUndefined();
    expect(never).toHaveBeenCalledTimes(1);
  });
});

describe("OnCallRulesPagingOfCreate.getForTakeOver - a job that takes the create over", () => {
  test("pages with what the rules paged where it was made, as the job's progress keeps it: the rules are not worked out again", async () => {
    const saved: Array<CreatedFollowUpProgress> = [];
    const workOut: Mock<() => Promise<OnCallRulesPaging>> = jest.fn(
      async (): Promise<OnCallRulesPaging> => {
        return getNoOnCallRulesPaging();
      },
    );
    const record: RecordWithOnCallPolicies = {
      onCallDutyPolicies: [policy(PRIMARY), policy(HELD)],
    };

    const paging: OnCallRulesPaging =
      await OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps(saved, {
          done: ["privacy"],
          values: { [ON_CALL_RULES_PAGING_VALUE]: RULES_PAGING_KEPT },
        }),
        record: record,
        workOut: workOut,
      });

    expect(paging).toEqual(rulesPaging());
    expect(workOut).not.toHaveBeenCalled();
    // Nothing more to keep.
    expect(saved).toEqual([]);
    // The policies it lists already, each once.
    expect(idsOf(record)).toEqual([PRIMARY, HELD]);
  });

  test("puts the policies the rules added back on the record it read, after those it lists - one whose save failed is paged still", async () => {
    const record: RecordWithOnCallPolicies = {
      onCallDutyPolicies: [policy(PRIMARY)],
    };

    await OnCallRulesPagingOfCreate.getForTakeOver({
      steps: jobSteps([], {
        done: [],
        values: { [ON_CALL_RULES_PAGING_VALUE]: RULES_PAGING_KEPT },
      }),
      record: record,
      workOut: async (): Promise<OnCallRulesPaging> => {
        return getNoOnCallRulesPaging();
      },
    });

    expect(idsOf(record)).toEqual([PRIMARY, HELD]);
  });

  test("a policy the record lists in another letter case is not listed twice", async () => {
    const record: RecordWithOnCallPolicies = {
      onCallDutyPolicies: [policy(HELD.toUpperCase())],
    };

    await OnCallRulesPagingOfCreate.getForTakeOver({
      steps: jobSteps([], {
        done: [],
        values: { [ON_CALL_RULES_PAGING_VALUE]: RULES_PAGING_KEPT },
      }),
      record: record,
      workOut: async (): Promise<OnCallRulesPaging> => {
        return getNoOnCallRulesPaging();
      },
    });

    expect(idsOf(record)).toEqual([HELD.toUpperCase()]);
  });

  test("nothing kept - the server stopped before its rules: works them out now, and keeps what they page at once, the step not done", async () => {
    const saved: Array<CreatedFollowUpProgress> = [];
    const workOut: Mock<() => Promise<OnCallRulesPaging>> = jest.fn(
      async (): Promise<OnCallRulesPaging> => {
        return rulesPaging();
      },
    );

    const paging: OnCallRulesPaging =
      await OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps(saved, { done: ["privacy"], values: {} }),
        record: { onCallDutyPolicies: [policy(PRIMARY)] },
        workOut: workOut,
      });

    expect(workOut).toHaveBeenCalledTimes(1);
    expect(paging).toEqual(rulesPaging());
    expect(saved).toEqual([
      {
        done: ["privacy"],
        values: { [ON_CALL_RULES_PAGING_VALUE]: RULES_PAGING_KEPT },
      },
    ]);

    // A later run of the job, after one that failed, pages with it.
    const later: Mock<() => Promise<OnCallRulesPaging>> = jest.fn(
      async (): Promise<OnCallRulesPaging> => {
        return getNoOnCallRulesPaging();
      },
    );

    expect(
      await OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps([], saved[0]),
        record: { onCallDutyPolicies: [policy(PRIMARY)] },
        workOut: later,
      }),
    ).toEqual(rulesPaging());
    expect(later).not.toHaveBeenCalled();
  });

  test("rules worked out that page nothing are not kept: a later run works them out again, repeating nothing", async () => {
    const saved: Array<CreatedFollowUpProgress> = [];

    expect(
      await OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps(saved),
        record: { onCallDutyPolicies: [policy(PRIMARY)] },
        workOut: async (): Promise<OnCallRulesPaging> => {
          return getNoOnCallRulesPaging();
        },
      }),
    ).toEqual(getNoOnCallRulesPaging());
    expect(saved).toEqual([]);
  });

  test.each([
    ["a list", [RULES_PAGING_KEPT]],
    ["a string", "paging"],
    ["nothing", null],
  ])(
    "a kept value that is %s is none: the rules are worked out",
    async (_what: string, kept: unknown) => {
      const workOut: Mock<() => Promise<OnCallRulesPaging>> = jest.fn(
        async (): Promise<OnCallRulesPaging> => {
          return rulesPaging();
        },
      );

      await OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps([], {
          done: [],
          values: { [ON_CALL_RULES_PAGING_VALUE]: kept as never },
        }),
        record: {},
        workOut: workOut,
      });

      expect(workOut).toHaveBeenCalledTimes(1);
    },
  );

  test("rules that fail to be worked out throw, and nothing is kept", async () => {
    const saved: Array<CreatedFollowUpProgress> = [];

    await expect(
      OnCallRulesPagingOfCreate.getForTakeOver({
        steps: jobSteps(saved),
        record: {},
        workOut: async (): Promise<OnCallRulesPaging> => {
          throw new Error("The database is gone");
        },
      }),
    ).rejects.toThrow("The database is gone");
    expect(saved).toEqual([]);
  });

  test("the value it is kept under", () => {
    expect(ON_CALL_RULES_PAGING_VALUE).toBe("on-call rules paging");
  });
});
