import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import {
  ConcurrencyResult,
  forEachWithConcurrency,
} from "../../../FeatureSet/Workers/Utils/BatchedWork";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";

/*
 * THE ITEMS A SCHEDULED JOB WORKS ON A FEW AT A TIME, AND THE ONES THAT
 * FAILED (forEachWithConcurrency, #13052).
 *
 * A job goes on past an item whose work threw: one episode's failure must
 * not stop the others. It used to count the item, or not, and end its run
 * as one that went fine, with the failure only in the log - run after run,
 * when every item failed. Now the items that failed are told to the run's
 * report once the others were worked on, and the run ends as failed,
 * saying how many of how many failed. The items the deadline left are no
 * failure, nor is an error the caller expects.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return { __esModule: true, default: { debug: jest.fn(), error: jest.fn() } };
});

function items(count: number): Array<number> {
  return Array.from({ length: count }, (_: unknown, index: number) => {
    return index;
  });
}

let report: CronRunReport;

beforeEach(() => {
  jest.resetAllMocks();
  report = new CronRunReport();
});

describe("forEachWithConcurrency tells the items that failed to the run's report (#13052)", () => {
  test("a run whose every item was done has nothing to report", async () => {
    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(5),
      concurrency: 2,
      work: async (): Promise<void> => {},
      report: report,
      what: "episodes",
    });

    expect(result).toEqual({ started: 5, failed: 0, skippedAtDeadline: 0 });
    expect(report.hasFailed()).toBe(false);
    expect(report.getFailure()).toBeNull();
  });

  test("the items that failed fail the run, saying how many of how many, and the first error; the others are still worked on", async () => {
    const worked: Array<number> = [];
    const onError: jest.Mock = jest.fn();

    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(10),
      concurrency: 3,
      work: async (item: number): Promise<void> => {
        if (item === 2 || item === 7) {
          throw new Error(`item ${item} failed`);
        }

        worked.push(item);
      },
      onError: onError,
      report: report,
      what: "episodes",
    });

    expect(worked.sort()).toEqual([0, 1, 3, 4, 5, 6, 8, 9]);
    expect(result).toEqual({ started: 10, failed: 2, skippedAtDeadline: 0 });
    // The caller still hears each failure, to log it its own way.
    expect(onError).toHaveBeenCalledTimes(2);
    expect(onError).toHaveBeenCalledWith(2, new Error("item 2 failed"));
    expect(report.hasFailed()).toBe(true);
    expect(report.getFailure()?.message).toBe(
      "2 of 10 episodes failed, the first: item 2 failed",
    );
  });

  test("a failure with no onError is logged, and told to the report all the same", async () => {
    const failure: Error = new Error("disk full");

    await forEachWithConcurrency({
      items: items(1),
      concurrency: 4,
      work: async (): Promise<void> => {
        throw failure;
      },
      report: report,
      what: "tables",
    });

    expect(logger.error).toHaveBeenCalledWith(failure);
    expect(report.getFailure()?.message).toBe(
      "1 of 1 tables failed, the first: disk full",
    );
  });

  test("an error the caller expects is no failure of the run, and onError still hears it", async () => {
    // A monitor paused since its page was read, refused mid-check.
    const refused: Error = new Error("Monitor is disabled");
    const onError: jest.Mock = jest.fn();

    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(4),
      concurrency: 2,
      work: async (item: number): Promise<void> => {
        if (item === 0) {
          throw refused;
        }

        if (item === 3) {
          throw new Error("connection terminated");
        }
      },
      onError: onError,
      isExpected: (error: unknown): boolean => {
        return error === refused;
      },
      report: report,
      what: "monitors",
    });

    expect(result.failed).toBe(2);
    expect(onError).toHaveBeenCalledWith(0, refused);
    expect(report.getFailure()?.message).toBe(
      "1 of 4 monitors failed, the first: connection terminated",
    );
  });

  test("a run whose only errors were expected has nothing to report", async () => {
    const refused: Error = new Error("Monitor is disabled");

    await forEachWithConcurrency({
      items: items(3),
      concurrency: 3,
      work: async (): Promise<void> => {
        throw refused;
      },
      onError: (): void => {},
      isExpected: (error: unknown): boolean => {
        return error === refused;
      },
      report: report,
      what: "monitors",
    });

    expect(report.hasFailed()).toBe(false);
  });

  test("the items the deadline left are no failure: the next run gets to them", async () => {
    const deadline: JobDeadline = new JobDeadline();

    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(10),
      concurrency: 1,
      deadline: deadline,
      work: async (item: number): Promise<void> => {
        if (item === 2) {
          deadline.end();
          throw new Error("statement timeout");
        }
      },
      onError: (): void => {},
      report: report,
      what: "episodes",
    });

    expect(result).toEqual({ started: 3, failed: 1, skippedAtDeadline: 7 });
    expect(report.getFailure()?.message).toBe(
      "1 of 3 episodes failed, the first: statement timeout",
    );
  });

  test("a run with no items reports nothing", async () => {
    await forEachWithConcurrency({
      items: [],
      concurrency: 5,
      work: async (): Promise<void> => {},
      report: report,
      what: "episodes",
    });

    expect(report.hasFailed()).toBe(false);
  });

  test("the pages of a run add up under the same name: one line for the run, not one a page", async () => {
    for (let page: number = 0; page < 3; page++) {
      await forEachWithConcurrency({
        items: items(4),
        concurrency: 2,
        work: async (item: number): Promise<void> => {
          if (page > 0 && item === 1) {
            throw new Error(`page ${page}, item ${item} failed`);
          }
        },
        onError: (): void => {},
        report: report,
        what: "monitors",
      });
    }

    expect(report.getFailure()?.message).toBe(
      "2 of 12 monitors failed, the first: page 1, item 1 failed",
    );
  });

  test("shouldStop stops new items early while in-flight items finish, and unstarted items are not failures (#13243)", async () => {
    let stop: boolean = false;
    let active: number = 0;
    const startedItems: Array<number> = [];
    const resolvers: Array<(error?: Error) => void> = [];

    const runPromise: Promise<ConcurrencyResult> = forEachWithConcurrency({
      items: items(10),
      concurrency: 3,
      shouldStop: (): boolean => {
        return stop;
      },
      work: async (item: number): Promise<void> => {
        active++;
        startedItems.push(item);

        await new Promise<void>(
          (resolve: () => void, reject: (err: Error) => void) => {
            resolvers.push((error?: Error) => {
              if (error) {
                reject(error);
              } else {
                resolve();
              }
            });
          },
        );

        active--;
      },
      onError: (): void => {},
      report: report,
      what: "monitors",
    });

    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });

    expect(active).toBe(3);
    expect(startedItems).toEqual([0, 1, 2]);

    // Signal stop while items 0, 1, 2 are still in flight.
    stop = true;
    resolvers[0]!();
    resolvers[1]!(new Error("item 1 failed"));
    resolvers[2]!();

    const result: ConcurrencyResult = await runPromise;

    expect(startedItems).toEqual([0, 1, 2]);
    expect(result).toEqual({ started: 3, failed: 1, skippedAtDeadline: 7 });
    expect(report.getFailure()?.message).toBe(
      "1 of 3 monitors failed, the first: item 1 failed",
    );
  });

  test("shouldStop returning true before any item starts leaves all items skipped and reports nothing (#13243)", async () => {
    const work: jest.Mock = jest.fn().mockResolvedValue(undefined);

    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(5),
      concurrency: 2,
      shouldStop: (): boolean => {
        return true;
      },
      work: work,
      report: report,
      what: "monitors",
    });

    expect(work).not.toHaveBeenCalled();
    expect(result).toEqual({ started: 0, failed: 0, skippedAtDeadline: 5 });
    expect(report.hasFailed()).toBe(false);
  });

  test("shouldStop and deadline work together, stopping on whichever fires first (#13243)", async () => {
    // Case 1: shouldStop fires before deadline passes.
    const deadline1: JobDeadline = new JobDeadline();
    let stop1: boolean = false;
    const report1: CronRunReport = new CronRunReport();

    const result1: ConcurrencyResult = await forEachWithConcurrency({
      items: items(8),
      concurrency: 1,
      deadline: deadline1,
      shouldStop: (): boolean => {
        return stop1;
      },
      work: async (item: number): Promise<void> => {
        if (item === 1) {
          stop1 = true;
        }
      },
      report: report1,
      what: "monitors",
    });

    expect(deadline1.hasPassed()).toBe(false);
    expect(result1).toEqual({ started: 2, failed: 0, skippedAtDeadline: 6 });
    expect(report1.hasFailed()).toBe(false);

    // Case 2: deadline passes while shouldStop remains false.
    const deadline2: JobDeadline = new JobDeadline();
    const report2: CronRunReport = new CronRunReport();

    const result2: ConcurrencyResult = await forEachWithConcurrency({
      items: items(8),
      concurrency: 1,
      deadline: deadline2,
      shouldStop: (): boolean => {
        return false;
      },
      work: async (item: number): Promise<void> => {
        if (item === 3) {
          deadline2.end();
        }
      },
      report: report2,
      what: "monitors",
    });

    expect(deadline2.hasPassed()).toBe(true);
    expect(result2).toEqual({ started: 4, failed: 0, skippedAtDeadline: 4 });
    expect(report2.hasFailed()).toBe(false);
  });

  test("caps concurrent workers to concurrency, including values larger than items or invalid bounds", async () => {
    const measurePeak: (
      itemCount: number,
      concurrency: number,
    ) => Promise<{ peak: number; result: ConcurrencyResult }> = async (
      itemCount: number,
      concurrency: number,
    ): Promise<{ peak: number; result: ConcurrencyResult }> => {
      let active: number = 0;
      let peak: number = 0;

      const result: ConcurrencyResult = await forEachWithConcurrency({
        items: items(itemCount),
        concurrency: concurrency,
        work: async (): Promise<void> => {
          active++;
          peak = Math.max(peak, active);
          await new Promise<void>((resolve: () => void) => {
            setImmediate(resolve);
          });
          active--;
        },
        report: new CronRunReport(),
        what: "items",
      });

      return { peak, result };
    };

    const capped: { peak: number; result: ConcurrencyResult } =
      await measurePeak(12, 4);
    expect(capped.peak).toBe(4);
    expect(capped.result).toEqual({
      started: 12,
      failed: 0,
      skippedAtDeadline: 0,
    });

    const largerThanItems: { peak: number; result: ConcurrencyResult } =
      await measurePeak(2, 10);
    expect(largerThanItems.peak).toBe(2);
    expect(largerThanItems.result).toEqual({
      started: 2,
      failed: 0,
      skippedAtDeadline: 0,
    });

    const zeroConcurrency: { peak: number; result: ConcurrencyResult } =
      await measurePeak(3, 0);
    expect(zeroConcurrency.peak).toBe(1);
    expect(zeroConcurrency.result.started).toBe(3);

    const fractionalConcurrency: { peak: number; result: ConcurrencyResult } =
      await measurePeak(5, 2.9);
    expect(fractionalConcurrency.peak).toBe(2);
    expect(fractionalConcurrency.result.started).toBe(5);

    const nanConcurrency: { peak: number; result: ConcurrencyResult } =
      await measurePeak(3, Number.NaN);
    expect(nanConcurrency.peak).toBe(1);
    expect(nanConcurrency.result.started).toBe(3);
  });

  test("catches both synchronous throws and asynchronous rejections from work", async () => {
    const onError: jest.Mock = jest.fn();

    const result: ConcurrencyResult = await forEachWithConcurrency({
      items: items(4),
      concurrency: 1,
      work: ((item: number): Promise<void> => {
        if (item === 0) {
          throw new Error("sync boom");
        }

        if (item === 2) {
          return Promise.reject(new Error("async boom"));
        }

        return Promise.resolve();
      }) as (item: number) => Promise<void>,
      onError: onError,
      report: report,
      what: "monitors",
    });

    expect(result).toEqual({ started: 4, failed: 2, skippedAtDeadline: 0 });
    expect(onError).toHaveBeenCalledTimes(2);
    expect(onError).toHaveBeenNthCalledWith(1, 0, new Error("sync boom"));
    expect(onError).toHaveBeenNthCalledWith(2, 2, new Error("async boom"));
    expect(report.getFailure()?.message).toBe(
      "2 of 4 monitors failed, the first: sync boom",
    );
  });
});
