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

/*
 * MANY MONITORS' STATUS CHANGES MADE A FEW AT A TIME, FOLLOWED UP IN ORDER
 * (#12189).
 *
 * forEachInOrder runs each item's work at most `concurrency` at once, and
 * puts the status changes they make in the batch in the items' order -
 * as one at a time would have made them - whichever finishes first.
 */
describe("MonitorStatusChangeBatch.forEachInOrder", () => {
  // Waits `ms` on a timer: lets the other items' work run meanwhile.
  function pause(ms: number): Promise<void> {
    return new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, ms);
    }) as Promise<void>;
  }

  // The items' work: monitor n's status changed after a wait of its own.
  function changeAfter(
    waits: Record<number, number>,
  ): (n: number) => Promise<void> {
    return async (n: number): Promise<void> => {
      await pause(waits[n] || 0);
      expect(makeChange(n)).toBe(true);
    };
  }

  test("the status changes are followed up in the items' order, whichever was made first", async () => {
    const made: Array<number> = [];

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        await MonitorStatusChangeBatch.forEachInOrder({
          items: [1, 2, 3, 4, 5],
          concurrency: 5,
          work: async (n: number): Promise<void> => {
            // The first is made last, the last first.
            await pause((6 - n) * 5);
            made.push(n);
            makeChange(n);
          },
        });
      },
      followUp: followUp,
    });

    expect(made).toEqual([5, 4, 3, 2, 1]);
    expect(namesOf(followUps)).toEqual([
      ["Monitor 1", "Monitor 2", "Monitor 3", "Monitor 4", "Monitor 5"],
    ]);
  });

  test("never more than `concurrency` items' work runs at once, and every item's runs", async () => {
    let running: number = 0;
    let mostAtOnce: number = 0;
    const items: Array<number> = Array.from(
      { length: 40 },
      (_value: unknown, index: number): number => {
        return index + 1;
      },
    );

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        await MonitorStatusChangeBatch.forEachInOrder({
          items: items,
          concurrency: 8,
          work: async (n: number): Promise<void> => {
            running++;
            mostAtOnce = Math.max(mostAtOnce, running);
            await pause(n % 3);
            makeChange(n);
            running--;
          },
        });
      },
      followUp: followUp,
    });

    expect(mostAtOnce).toBe(8);
    expect(running).toBe(0);
    expect(namesOf(followUps)).toEqual([
      items.map((n: number): string => {
        return `Monitor ${n}`;
      }),
    ]);
  });

  test("one at a time when asked for one - or for none, or for something that is not a number", async () => {
    for (const concurrency of [1, 0, -3, Number.NaN]) {
      let running: number = 0;
      let mostAtOnce: number = 0;

      await MonitorStatusChangeBatch.forEachInOrder({
        items: [1, 2, 3],
        concurrency: concurrency,
        work: async (): Promise<void> => {
          running++;
          mostAtOnce = Math.max(mostAtOnce, running);
          await pause(1);
          running--;
        },
      });

      expect(mostAtOnce).toBe(1);
    }
  });

  test("no items: no work, and nothing followed up", async () => {
    let worked: number = 0;

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        await MonitorStatusChangeBatch.forEachInOrder({
          items: [] as Array<number>,
          concurrency: 8,
          work: async (): Promise<void> => {
            worked++;
          },
        });
      },
      followUp: followUp,
    });

    expect(worked).toBe(0);
    expect(followUps).toHaveLength(0);
  });

  test("they join the status changes made before and after them in the batch, in the order made", async () => {
    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        makeChange(1);

        await MonitorStatusChangeBatch.forEachInOrder({
          items: [2, 3, 4],
          concurrency: 3,
          work: changeAfter({ 2: 15, 3: 5, 4: 10 }),
        });

        makeChange(5);
      },
      followUp: followUp,
    });

    expect(namesOf(followUps)).toEqual([
      ["Monitor 1", "Monitor 2", "Monitor 3", "Monitor 4", "Monitor 5"],
    ]);
  });

  test("an item's work that runs a batch of its own joins its item: what one item changes stays together, in its place", async () => {
    let innerFollowedUp: number = 0;

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        await MonitorStatusChangeBatch.forEachInOrder({
          items: [10, 20],
          concurrency: 2,
          work: async (n: number): Promise<void> => {
            await pause(n === 10 ? 10 : 0);

            // A change of many monitors made for this item (changeMonitorStatus).
            await MonitorStatusChangeBatch.run({
              work: async (): Promise<void> => {
                await MonitorStatusChangeBatch.forEachInOrder({
                  items: [n + 1, n + 2],
                  concurrency: 2,
                  work: changeAfter({ [n + 1]: 5, [n + 2]: 0 }),
                });
              },
              followUp: async (): Promise<void> => {
                innerFollowedUp++;
              },
            });
          },
        });
      },
      followUp: followUp,
    });

    expect(innerFollowedUp).toBe(0);
    expect(namesOf(followUps)).toEqual([
      ["Monitor 11", "Monitor 12", "Monitor 21", "Monitor 22"],
    ]);
  });

  test("outside a batch each status change is made alone, as always, and the items still run a few at a time", async () => {
    let running: number = 0;
    let mostAtOnce: number = 0;
    const alone: Array<boolean> = [];

    await MonitorStatusChangeBatch.forEachInOrder({
      items: [1, 2, 3, 4],
      concurrency: 2,
      work: async (n: number): Promise<void> => {
        running++;
        mostAtOnce = Math.max(mostAtOnce, running);
        await pause(1);
        // No batch to join: the status change is followed up on its own.
        alone.push(!makeChange(n));
        running--;
      },
    });

    expect(mostAtOnce).toBe(2);
    expect(alone).toEqual([true, true, true, true]);
    expect(followUps).toHaveLength(0);
  });

  test("the first error stops the items not yet started; those started finish, their status changes are followed up in order, then the error is passed on", async () => {
    const started: Array<number> = [];

    await expect(
      MonitorStatusChangeBatch.run({
        work: async (): Promise<void> => {
          await MonitorStatusChangeBatch.forEachInOrder({
            items: [1, 2, 3, 4, 5, 6],
            concurrency: 3,
            work: async (n: number): Promise<void> => {
              started.push(n);

              if (n === 2) {
                await pause(1);
                throw new Error("monitor 2 could not be changed");
              }

              // Made after the error: still kept, as their work had started.
              await pause(n === 1 ? 20 : 10);
              makeChange(n);
            },
          });
        },
        followUp: followUp,
      }),
    ).rejects.toThrow("monitor 2 could not be changed");

    expect(started).toEqual([1, 2, 3]);
    expect(namesOf(followUps)).toEqual([["Monitor 1", "Monitor 3"]]);
  });

  test("only the first error is passed on", async () => {
    await expect(
      MonitorStatusChangeBatch.forEachInOrder({
        items: [1, 2],
        concurrency: 2,
        work: async (n: number): Promise<void> => {
          await pause(n === 1 ? 10 : 1);
          throw new Error(`monitor ${n} could not be changed`);
        },
      }),
    ).rejects.toThrow("monitor 2 could not be changed");
  });

  test("a status change made by work an item did not wait for is followed up with the rest while the items run, and alone once they are done", async () => {
    const later: Array<Promise<boolean>> = [];

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        await MonitorStatusChangeBatch.forEachInOrder({
          items: [1, 2],
          concurrency: 2,
          work: async (n: number): Promise<void> => {
            makeChange(n);

            if (n === 1) {
              // Started, not waited for: made while monitor 2's work runs.
              later.push(
                pause(2).then((): boolean => {
                  return makeChange(3);
                }),
              );
              // Started, not waited for: made once every item's work is done.
              later.push(
                pause(60).then((): boolean => {
                  return makeChange(4);
                }),
              );
            } else {
              await pause(20);
            }
          },
        });
      },
      followUp: followUp,
    });

    expect(await Promise.all(later)).toEqual([true, false]);
    expect(namesOf(followUps)).toEqual([
      ["Monitor 1", "Monitor 3", "Monitor 2"],
    ]);
  });

  test("status changes that reach a batch already done are followed up on their own, in order, by its follow-up", async () => {
    // Set inside the batch's work, which narrowing of plain variables does not follow.
    const started: {
      batch: MonitorStatusChangeBatch | null;
      items: Promise<void> | null;
    } = { batch: null, items: null };

    await MonitorStatusChangeBatch.run({
      work: async (): Promise<void> => {
        started.batch = MonitorStatusChangeBatch.getOpen();
        makeChange(1);

        // Started, not waited for: its items finish after the batch is done.
        started.items = MonitorStatusChangeBatch.forEachInOrder({
          items: [2, 3],
          concurrency: 2,
          work: changeAfter({ 2: 20, 3: 10 }),
        });
      },
      followUp: followUp,
    });

    expect(started.batch).not.toBeNull();
    expect(started.items).not.toBeNull();
    await started.items;

    expect(namesOf(followUps)).toEqual([
      ["Monitor 1"],
      ["Monitor 2", "Monitor 3"],
    ]);
  });
});
