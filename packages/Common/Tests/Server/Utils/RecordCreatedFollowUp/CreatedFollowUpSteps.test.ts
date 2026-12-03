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
