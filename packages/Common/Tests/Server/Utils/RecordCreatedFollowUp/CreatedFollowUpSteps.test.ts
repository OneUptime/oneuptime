/*
 * The steps of a new record's follow-up job, each run once (#12323): a later
 * run of the job - a retry, or another worker after one stopped - skips what
 * an earlier one did, so "Incident Created" is never posted twice and no
 * second SLA is started, and picks up what one step handed the next.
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

import CreatedFollowUpSteps, {
  CreatedFollowUpProgress,
} from "../../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import logger from "../../../../Server/Utils/Logger";
import { describe, expect, jest, test } from "@jest/globals";

type Saved = Array<CreatedFollowUpProgress>;

function stepsSaving(saved: Saved, progress?: unknown): CreatedFollowUpSteps {
  return new CreatedFollowUpSteps({
    progress: progress,
    save: async (next: CreatedFollowUpProgress): Promise<void> => {
      saved.push(next);
    },
  });
}

describe("CreatedFollowUpSteps", () => {
  test("runs each step once, in order, and saves how far it got after each", async () => {
    const saved: Saved = [];
    const ran: Array<string> = [];
    const steps: CreatedFollowUpSteps = stepsSaving(saved);

    await steps.run("channels", async () => {
      ran.push("channels");
    });
    await steps.run("created feed", async () => {
      ran.push("created feed");
    });
    // The same step again does nothing.
    await steps.run("channels", async () => {
      ran.push("channels again");
    });

    expect(ran).toEqual(["channels", "created feed"]);
    expect(
      saved.map((progress: CreatedFollowUpProgress): Array<string> => {
        return progress.done;
      }),
    ).toEqual([["channels"], ["channels", "created feed"]]);
    expect(steps.isDone("channels")).toBe(true);
    expect(steps.isDone("sla")).toBe(false);
  });

  test("a later run of the job skips the steps an earlier run did, and starts at the first it did not", async () => {
    const ran: Array<string> = [];
    const steps: CreatedFollowUpSteps = stepsSaving([], {
      done: ["channels", "created feed"],
      values: {},
    });

    for (const name of ["channels", "created feed", "held messages", "sla"]) {
      await steps.run(name, async () => {
        ran.push(name);
      });
    }

    expect(ran).toEqual(["held messages", "sla"]);
  });

  test("a step that throws is not done: the throw goes to the job, which runs it again", async () => {
    const saved: Saved = [];
    const steps: CreatedFollowUpSteps = stepsSaving(saved);

    await expect(
      steps.run("paging", async () => {
        throw new Error("The database is gone");
      }),
    ).rejects.toThrow("The database is gone");

    expect(steps.isDone("paging")).toBe(false);
    expect(saved).toEqual([]);

    // The next run of the job does it.
    const ran: Array<string> = [];
    await stepsSaving(saved, steps.getProgress()).run("paging", async () => {
      ran.push("paging");
    });
    expect(ran).toEqual(["paging"]);
  });

  test("what one step hands a later one is kept with the progress, for a later run", async () => {
    const saved: Saved = [];
    const steps: CreatedFollowUpSteps = stepsSaving(saved);

    await steps.run("ai investigation", async () => {
      steps.set("aiInvestigationEnqueued", true);
    });

    expect(saved[saved.length - 1]).toEqual({
      done: ["ai investigation"],
      values: { aiInvestigationEnqueued: true },
    });

    const later: CreatedFollowUpSteps = stepsSaving([], saved[0]);
    expect(later.get("aiInvestigationEnqueued")).toBe(true);
    expect(later.get("anythingElse")).toBeUndefined();
  });

  /*
   * What a step works out part-way through, and a run after one that fails
   * or stops must find rather than work out again - what a record's on-call
   * rules paged (#13626) - is kept at once, not with the next step done.
   */
  test("a value kept part-way through a step is saved at once - the step not done - for a run after one that fails", async () => {
    const saved: Saved = [];
    const steps: CreatedFollowUpSteps = stepsSaving(saved, {
      done: ["privacy"],
      values: { earlier: 1 },
    });

    await expect(
      steps.run("paging", async () => {
        await steps.keep("on-call rules paging", { observerPolicyIds: ["a"] });
        throw new Error("The database is gone");
      }),
    ).rejects.toThrow("The database is gone");

    expect(saved).toEqual([
      {
        done: ["privacy"],
        values: {
          earlier: 1,
          "on-call rules paging": { observerPolicyIds: ["a"] },
        },
      },
    ]);

    const later: CreatedFollowUpSteps = stepsSaving([], saved[0]);
    expect(later.isDone("paging")).toBe(false);
    expect(later.get("on-call rules paging")).toEqual({
      observerPolicyIds: ["a"],
    });
  });

  test("a value kept where nothing is saved is still there for the steps after it", async () => {
    const steps: CreatedFollowUpSteps = CreatedFollowUpSteps.here();

    await steps.keep("on-call rules paging", { observerPolicyIds: [] });

    expect(steps.get("on-call rules paging")).toEqual({
      observerPolicyIds: [],
    });
  });

  test("a value kept whose save fails is no error: a later run works it out again", async () => {
    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      save: async (): Promise<void> => {
        throw new Error("Valkey is gone");
      },
    });

    await expect(
      steps.keep("on-call rules paging", { observerPolicyIds: [] }),
    ).resolves.toBeUndefined();
    expect(logger.warn).toHaveBeenCalled();
  });

  test("a save that fails only means the step is done again by a later run: the run goes on", async () => {
    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      save: async (): Promise<void> => {
        throw new Error("Valkey is gone");
      },
    });
    const ran: Array<string> = [];

    await steps.run("channels", async () => {
      ran.push("channels");
    });
    await steps.run("created feed", async () => {
      ran.push("created feed");
    });

    expect(ran).toEqual(["channels", "created feed"]);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "Could not save how far a new record's follow-up job got",
      ),
      expect.anything(),
    );
  });

  test.each([
    ["nothing", undefined],
    ["a number, as BullMQ starts a job's progress", 0],
    ["a list", ["channels"]],
    ["names that are not text", { done: [1, null, "channels"], values: [] }],
  ])(
    "progress that is %s is read as no step done",
    async (_what: string, progress: unknown) => {
      const steps: CreatedFollowUpSteps = stepsSaving([], progress);

      expect(steps.getProgress().values).toEqual({});
      expect(steps.isDone("created feed")).toBe(false);
    },
  );

  test("run where the record was made, every step runs once and nothing is kept", async () => {
    const steps: CreatedFollowUpSteps = CreatedFollowUpSteps.here();
    const ran: Array<string> = [];

    await steps.run("channels", async () => {
      ran.push("channels");
    });
    await steps.run("channels", async () => {
      ran.push("channels again");
    });

    expect(ran).toEqual(["channels"]);
    expect(steps.getProgress()).toEqual({ done: ["channels"], values: {} });
  });
});

/*
 * A first step that failed where the record was made, left to its job with
 * the rest (RecordCreatedFollowUpHandle.leaveToJob, #13595): the job runs
 * it before the rest, again from it when a run fails - but on its last
 * attempt, when the rest goes on without it.
 */
describe("CreatedFollowUpSteps - the first steps left to the job (#13595)", () => {
  const PAGING: { holds: Record<string, unknown> } = { holds: {} };

  function stepsLeft(
    saved: Saved,
    options: { progress?: unknown; isFinalAttempt?: boolean } = {},
  ): CreatedFollowUpSteps {
    return new CreatedFollowUpSteps({
      progress: options.progress,
      save: async (next: CreatedFollowUpProgress): Promise<void> => {
        saved.push(next);
      },
      left: { paging: PAGING },
      isFinalAttempt: options.isFinalAttempt,
    });
  }

  test("says what a step left to the job needs, and that no other step was left to it", () => {
    const steps: CreatedFollowUpSteps = stepsLeft([]);

    expect(steps.getLeft("paging")).toEqual(PAGING);
    expect(steps.getLeft("channels")).toBeNull();
  });

  test.each([
    ["nothing", undefined],
    ["a list", [{ paging: {} }]],
    ["a string", "paging"],
  ])(
    "a job told %s of the steps left to it has none left",
    (_what: string, left: unknown) => {
      const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
        left: left,
      });

      expect(steps.getLeft("paging")).toBeNull();
    },
  );

  test("a step left with what is not an object of its own was not left", () => {
    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      left: { paging: "yes", grouping: ["a"], owners: null },
    });

    expect(steps.getLeft("paging")).toBeNull();
    expect(steps.getLeft("grouping")).toBeNull();
    expect(steps.getLeft("owners")).toBeNull();
  });

  test("runs a step left to it once, and saves it done, as any step", async () => {
    const saved: Saved = [];
    const steps: CreatedFollowUpSteps = stepsLeft(saved);
    const ran: Array<string> = [];

    await steps.runLeft("paging", async () => {
      ran.push("paging");
    });
    await steps.runLeft("paging", async () => {
      ran.push("paging again");
    });

    expect(ran).toEqual(["paging"]);
    expect(steps.isDone("paging")).toBe(true);
    expect(saved).toEqual([{ done: ["paging"], values: {} }]);
  });

  test("a later run of the job does not run it again once an earlier one did", async () => {
    const steps: CreatedFollowUpSteps = stepsLeft([], {
      progress: { done: ["paging"], values: {} },
    });
    const ran: Array<string> = [];

    await steps.runLeft("paging", async () => {
      ran.push("paging");
    });

    expect(ran).toEqual([]);
  });

  test("one that throws is not done, and the throw goes to the job, which runs again from it", async () => {
    const saved: Saved = [];
    const steps: CreatedFollowUpSteps = stepsLeft(saved, {
      isFinalAttempt: false,
    });

    await expect(
      steps.runLeft("paging", async () => {
        throw new Error("The database is gone");
      }),
    ).rejects.toThrow("The database is gone");

    expect(steps.isDone("paging")).toBe(false);
    expect(saved).toEqual([]);
  });

  test("on the job's last attempt, one that throws is logged and not done, and the job goes on to the rest", async () => {
    (logger.error as ReturnType<typeof jest.fn>).mockClear();
    const steps: CreatedFollowUpSteps = stepsLeft([], {
      isFinalAttempt: true,
    });

    await expect(
      steps.runLeft("paging", async () => {
        throw new Error("The database is gone");
      }),
    ).resolves.toBeUndefined();

    expect(steps.isDone("paging")).toBe(false);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "failed for the last time; the rest of its steps go on without it (paging): Error: The database is gone",
      ),
      expect.anything(),
    );
  });

  test("a step run as any other still throws on the job's last attempt", async () => {
    const steps: CreatedFollowUpSteps = stepsLeft([], {
      isFinalAttempt: true,
    });

    await expect(
      steps.run("channels", async () => {
        throw new Error("Slack is gone");
      }),
    ).rejects.toThrow("Slack is gone");
  });

  test("run where the record was made, nothing is left to anybody", () => {
    expect(CreatedFollowUpSteps.here().getLeft("paging")).toBeNull();
  });
});
