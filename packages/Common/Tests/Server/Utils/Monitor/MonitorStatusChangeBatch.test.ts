import MonitorStatusChangeBatch, {
  BatchedMonitorStatusChange,
} from "../../../../Server/Utils/Monitor/MonitorStatusChangeBatch";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * STATUS CHANGES MADE TOGETHER ARE FOLLOWED UP TOGETHER (#12330).
 *
 * A batch takes the status changes made inside its `run`, in the order they
 * are made, and hands them to its follow-up once the work is done - also
 * when the work throws. Work in a batch already joins it; two batches run
 * at once keep to their own; a batch that is done takes nothing more.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-000000000001",
);
const STATUS_ID: ObjectID = new ObjectID(
  "12330000-0000-4000-8000-000000000002",
);

function changeOf(n: number): BatchedMonitorStatusChange {
  const suffix: string = n.toString().padStart(12, "0");

  return {
    statusChangeId: new ObjectID(`12330000-0000-4000-9000-${suffix}`),
    projectId: PROJECT_ID,
    monitorId: new ObjectID(`12330000-0000-4000-a000-${suffix}`),
    monitorStatusId: STATUS_ID,
    isCurrent: true,
    text: {
      monitorName: `Monitor ${n}`,
      monitorLink: `https://oneuptime.example/monitors/${n}`,
      stateName: "Under Maintenance",
      stateEmoji: "➡️",
    },
  };
}

// The monitors of each follow-up, by number.
function namesOf(
  followUps: Array<Array<BatchedMonitorStatusChange>>,
): Array<Array<string | null>> {
  return followUps.map((changes: Array<BatchedMonitorStatusChange>) => {
    return changes.map((change: BatchedMonitorStatusChange) => {
      return change.text?.monitorName || null;
    });
  });
}

// What a status change does in a batch: joins the one open, or says there is none.
function makeChange(n: number): boolean {
  const batch: MonitorStatusChangeBatch | null =
    MonitorStatusChangeBatch.getOpen();

  return batch ? batch.add(changeOf(n)) : false;
}

let followUps: Array<Array<BatchedMonitorStatusChange>>;

const followUp: (
  changes: Array<BatchedMonitorStatusChange>,
) => Promise<void> = async (
  changes: Array<BatchedMonitorStatusChange>,
): Promise<void> => {
  followUps.push(changes);
};

beforeEach(() => {
  followUps = [];
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorStatusChangeBatch", () => {
  test("hands the status changes made in it to its follow-up once the work is done, in order", async () => {
    const result: string = await MonitorStatusChangeBatch.run({
      work: async (): Promise<string> => {
        for (let n: number = 1; n <= 3; n++) {
          expect(makeChange(n)).toBe(true);
          // Nothing is followed up while the work runs.
          expect(followUps).toHaveLength(0);
          await Promise.resolve();
        }

        return "done";
      },
      followUp: followUp,
    });

    expect(result).toBe("done");
    expect(namesOf(followUps)).toEqual([
      ["Monitor 1", "Monitor 2", "Monitor 3"],
    ]);
  });

  test("a status change made deep inside the work's awaits joins it", async () => {
    const deeper: () => Promise<boolean> = async (): Promise<boolean> => {
      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, 1);
      });
      return makeChange(2);
    };

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        makeChange(1);
        await deeper();
      },
      followUp: followUp,
    });

    expect(namesOf(followUps)).toEqual([["Monitor 1", "Monitor 2"]]);
  });

  test("outside a batch there is none to join", () => {
    expect(MonitorStatusChangeBatch.getOpen()).toBeNull();
    expect(makeChange(1)).toBe(false);
  });

  test("a batch with no status changes follows nothing up", async () => {
    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {},
      followUp: followUp,
    });

    expect(followUps).toHaveLength(0);
  });

  test("work in a batch already joins it: the outer batch follows up both, once", async () => {
    let innerFollowedUp: number = 0;

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        makeChange(1);

        await MonitorStatusChangeBatch.run({
          work: async (): Promise<void> => {
            makeChange(2);
          },
          followUp: async (): Promise<void> => {
            innerFollowedUp++;
          },
        });

        // Still the outer one's to follow up.
        expect(followUps).toHaveLength(0);
        makeChange(3);
      },
      followUp: followUp,
    });

    expect(innerFollowedUp).toBe(0);
    expect(namesOf(followUps)).toEqual([
      ["Monitor 1", "Monitor 2", "Monitor 3"],
    ]);
  });

  test("the status changes made before the work threw are followed up, then its error is passed on", async () => {
    await expect(
      MonitorStatusChangeBatch.run({
        work: async (): Promise<void> => {
          makeChange(1);
          makeChange(2);
          throw new Error("the third monitor could not be changed");
        },
        followUp: followUp,
      }),
    ).rejects.toThrow("the third monitor could not be changed");

    expect(namesOf(followUps)).toEqual([["Monitor 1", "Monitor 2"]]);
  });

  test("a follow-up that throws is logged, never passed on: the status changes stand", async () => {
    const result: number = await MonitorStatusChangeBatch.run({
      work: async (): Promise<number> => {
        makeChange(1);
        return 7;
      },
      followUp: async (): Promise<void> => {
        throw new Error("Slack is down");
      },
    });

    expect(result).toBe(7);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("Slack is down"),
    );
  });

  test("once done it takes nothing more: work it did not wait for makes its status changes alone", async () => {
    const started: {
      later: Promise<boolean> | null;
      batch: MonitorStatusChangeBatch | null;
    } = { later: null, batch: null };

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        started.batch = MonitorStatusChangeBatch.getOpen();
        makeChange(1);

        // Started, not waited for: it runs on after the batch is done.
        started.later = new Promise<boolean>(
          (resolve: (value: boolean) => void): void => {
            setTimeout(() => {
              resolve(makeChange(2));
            }, 5);
          },
        );
      },
      followUp: followUp,
    });

    // Found no open batch, so it was not taken.
    expect(await started.later!).toBe(false);
    expect(started.batch!.add(changeOf(3))).toBe(false);
    expect(namesOf(followUps)).toEqual([["Monitor 1"]]);
  });

  test("two batches at once keep to their own status changes", async () => {
    const firstFollowUps: Array<Array<BatchedMonitorStatusChange>> = [];
    const secondFollowUps: Array<Array<BatchedMonitorStatusChange>> = [];

    const pause: () => Promise<void> = (): Promise<void> => {
      return new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, 1);
      }) as Promise<void>;
    };

    await Promise.all([
      MonitorStatusChangeBatch.run({
        work: async (): Promise<void> => {
          for (const n of [1, 3, 5]) {
            makeChange(n);
            await pause();
          }
        },
        followUp: async (
          changes: Array<BatchedMonitorStatusChange>,
        ): Promise<void> => {
          firstFollowUps.push(changes);
        },
      }),
      MonitorStatusChangeBatch.run({
        work: async (): Promise<void> => {
          for (const n of [2, 4]) {
            makeChange(n);
            await pause();
          }
        },
        followUp: async (
          changes: Array<BatchedMonitorStatusChange>,
        ): Promise<void> => {
          secondFollowUps.push(changes);
        },
      }),
    ]);

    expect(namesOf(firstFollowUps)).toEqual([
      ["Monitor 1", "Monitor 3", "Monitor 5"],
    ]);
    expect(namesOf(secondFollowUps)).toEqual([["Monitor 2", "Monitor 4"]]);
  });
});
