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
});
