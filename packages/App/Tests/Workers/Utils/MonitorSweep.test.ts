import Monitor from "Common/Models/DatabaseModels/Monitor";
import Semaphore, {
  SemaphoreLockTimeoutError,
} from "Common/Server/Infrastructure/Semaphore";
import MonitorService from "Common/Server/Services/MonitorService";
import QueryHelper, {
  type FindOperator,
} from "Common/Server/Types/Database/QueryHelper";
import FindBy from "Common/Server/Types/Database/FindBy";
import logger from "Common/Server/Utils/Logger";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import BadDataException from "Common/Types/Exception/BadDataException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import runMonitorSweep, {
  MONITOR_SWEEP_BATCH_SIZE,
  MONITOR_SWEEP_CONCURRENCY,
  MonitorSweepInput,
  MonitorSweepPageContext,
  runPageMonitorsWithConcurrency,
} from "../../../FeatureSet/Workers/Utils/MonitorSweep";
import RunLockUnavailableError from "../../../FeatureSet/Workers/Utils/RunLockUnavailableError";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";

jest.mock("Common/Server/Services/MonitorService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});
jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    SemaphoreLockTimeoutError: class extends Error {},
    default: { lock: jest.fn(), release: jest.fn() },
  };
});
jest.mock("Common/Server/Utils/Logger", () => {
  return { __esModule: true, default: { debug: jest.fn(), error: jest.fn() } };
});

const findBy: jest.Mock = MonitorService.findBy as jest.Mock;
const lock: jest.Mock = Semaphore.lock as jest.Mock;
const release: jest.Mock = Semaphore.release as jest.Mock;
let mutex: { isAcquired: boolean };
// The run's report, as RunCron hands it to the run function.
let report: CronRunReport;

function monitors(count: number, offset: number = 0): Array<Monitor> {
  return Array.from({ length: count }, (_: unknown, index: number) => {
    return new Monitor(
      new ObjectID(`monitor-${String(index + offset).padStart(6, "0")}`),
    );
  });
}

function tick(): Promise<void> {
  return new Promise((resolve: () => void) => {
    setImmediate(resolve);
  });
}

function run(
  processMonitor: (monitor: Monitor) => Promise<void> = async () => {},
): Promise<void> {
  return runMonitorSweep({
    jobName: "test-sweep",
    queries: [{ disableActiveMonitoring: false }],
    select: { monitorSteps: true },
    processMonitor,
    report: report,
  });
}

beforeEach(() => {
  jest.resetAllMocks();
  mutex = { isAcquired: true };
  report = new CronRunReport();
  lock.mockResolvedValue(mutex);
  release.mockResolvedValue(undefined);
  findBy.mockResolvedValue([]);
});

describe("bounded monitor sweeps", () => {
  test("acquires one renewing cluster lock without waiting behind another tick", async () => {
    await run();
    expect(lock).toHaveBeenCalledWith({
      namespace: "monitor-heartbeat-sweep",
      key: "test-sweep",
      lockTimeout: 60_000,
      acquireAttemptsLimit: 1,
    });
    expect(release).toHaveBeenCalledWith(mutex);
  });

  test("lock contention skips the tick quietly without querying monitors", async () => {
    lock.mockRejectedValue(new SemaphoreLockTimeoutError("already locked"));
    await run();
    expect(findBy).not.toHaveBeenCalled();
    expect(release).not.toHaveBeenCalled();
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("overlapping worker ticks cannot start a second sweep before pending evaluations settle", async () => {
    let held: boolean = false;
    lock.mockImplementation(async () => {
      if (held) {
        throw new SemaphoreLockTimeoutError("already locked");
      }
      held = true;
      return mutex;
    });
    release.mockImplementation(async () => {
      held = false;
    });
    findBy.mockResolvedValue(monitors(1));
    let finish!: () => void;
    const pending: Promise<void> = new Promise((resolve: () => void) => {
      finish = resolve;
    });
    const first: Promise<void> = run(async () => {
      await pending;
    });
    await tick();
    const secondProcess: jest.Mock = jest.fn();
    await run(secondProcess);
    expect(secondProcess).not.toHaveBeenCalled();
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(release).not.toHaveBeenCalled();
    finish();
    await first;
    await run(secondProcess);
    expect(secondProcess).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(2);
  });

  /*
   * Valkey not answering is no other sweep running: the run checked no
   * monitor, and ends as failed, naming the job and its lock (#13050).
   */
  test("a lock that cannot be taken for any other reason fails the run, naming the job and the lock", async () => {
    lock.mockRejectedValue(new Error("Redis client is not connected"));
    const failure: Error = await run().then(
      () => {
        throw new Error("the sweep should have failed");
      },
      (error: Error) => {
        return error;
      },
    );
    expect(failure).toBeInstanceOf(RunLockUnavailableError);
    expect(failure.message).toBe(
      "test-sweep: could not take the sweep lock in Valkey, so this run did none of its work: Redis client is not connected",
    );
    expect(findBy).not.toHaveBeenCalled();
    expect(release).not.toHaveBeenCalled();
  });

  test("a Valkey command that fails while taking the lock fails the run too", async () => {
    lock.mockRejectedValue(
      new Error("Command timed out\n    at Timeout._onTimeout"),
    );
    await expect(run()).rejects.toThrow(
      "test-sweep: could not take the sweep lock in Valkey, so this run did none of its work: Command timed out",
    );
    expect(findBy).not.toHaveBeenCalled();
  });

  test("empty pages require no processing and release the lock", async () => {
    const process: jest.Mock = jest.fn();
    await run(process);
    expect(process).not.toHaveBeenCalled();
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test.each([
    1,
    MONITOR_SWEEP_BATCH_SIZE - 1,
    MONITOR_SWEEP_BATCH_SIZE,
    MONITOR_SWEEP_BATCH_SIZE + 1,
    1003,
  ])(
    "processes all %i monitors once using bounded pages and immutable ID cursors",
    async (count: number) => {
      const rows: Array<Monitor> = monitors(count);
      findBy.mockImplementation(async (args: FindBy<Monitor>) => {
        expect(args.skip).toBe(0);
        expect(args.limit).toBe(MONITOR_SWEEP_BATCH_SIZE);
        expect(args.sort).toEqual({ _id: SortOrder.Ascending });
        expect(args.select).toEqual({ _id: true, monitorSteps: true });
        expect(args.props).toEqual({ isRoot: true });
        expect(args.query.disableActiveMonitoring).toBe(false);
        const cursor: FindOperator<ObjectID> | undefined = args.query._id as
          | FindOperator<ObjectID>
          | undefined;
        if (cursor) {
          expect(cursor.getSql!("_id")).toMatch(/_id > :/);
        }
        const after: string = cursor
          ? String(Object.values(cursor.objectLiteralParameters!)[0])
          : "";
        return rows
          .filter((row: Monitor) => {
            return row.id!.toString() > after;
          })
          .slice(0, Number(args.limit));
      });
      const process: jest.Mock = jest.fn().mockResolvedValue(undefined);
      await run(process);
      expect(
        process.mock.calls.map((call: Array<Monitor>) => {
          return call[0]!.id!.toString();
        }),
      ).toEqual(
        rows.map((row: Monitor) => {
          return row.id!.toString();
        }),
      );
      expect(findBy).toHaveBeenCalledTimes(
        Math.floor(count / MONITOR_SWEEP_BATCH_SIZE) + 1,
      );
    },
  );

  test("a malformed page cannot turn into an endless sweep", async () => {
    findBy.mockResolvedValueOnce([new Monitor()]);
    await expect(run()).rejects.toThrow("did not advance its ID cursor");
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("a repeated page fails instead of continuously processing the same monitors", async () => {
    findBy.mockResolvedValue(monitors(MONITOR_SWEEP_BATCH_SIZE));
    const process: jest.Mock = jest.fn().mockResolvedValue(undefined);
    await expect(run(process)).rejects.toThrow("did not advance its ID cursor");
    expect(process).toHaveBeenCalledTimes(MONITOR_SWEEP_BATCH_SIZE);
    expect(findBy).toHaveBeenCalledTimes(2);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("holds at most ten evaluations and fetches no next page until all active work completes", async () => {
    findBy
      .mockResolvedValueOnce(monitors(MONITOR_SWEEP_BATCH_SIZE))
      .mockResolvedValueOnce(monitors(1, MONITOR_SWEEP_BATCH_SIZE));
    const pending: Array<() => void> = [];
    let active: number = 0;
    let peak: number = 0;
    let completed: boolean = false;
    const work: Promise<void> = run(async () => {
      active++;
      peak = Math.max(peak, active);
      await new Promise<void>((resolve: () => void) => {
        pending.push(resolve);
      });
      active--;
    }).then(() => {
      completed = true;
    });
    await tick();
    expect(active).toBe(MONITOR_SWEEP_CONCURRENCY);
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(completed).toBe(false);
    expect(release).not.toHaveBeenCalled();
    for (
      let batch: number = 0;
      batch < MONITOR_SWEEP_BATCH_SIZE / MONITOR_SWEEP_CONCURRENCY;
      batch++
    ) {
      pending.splice(0).forEach((resolve: () => void) => {
        resolve();
      });
      await tick();
      if (batch < MONITOR_SWEEP_BATCH_SIZE / MONITOR_SWEEP_CONCURRENCY - 1) {
        expect(findBy).toHaveBeenCalledTimes(1);
      }
    }
    expect(findBy).toHaveBeenCalledTimes(2);
    expect(active).toBe(1);
    expect(completed).toBe(false);
    pending.splice(0).forEach((resolve: () => void) => {
      resolve();
    });
    await work;
    expect(peak).toBe(MONITOR_SWEEP_CONCURRENCY);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("continues through synchronous and asynchronous per-monitor failures", async () => {
    const rows: Array<Monitor> = monitors(MONITOR_SWEEP_BATCH_SIZE + 1);
    findBy
      .mockResolvedValueOnce(rows.slice(0, MONITOR_SWEEP_BATCH_SIZE))
      .mockResolvedValueOnce(rows.slice(MONITOR_SWEEP_BATCH_SIZE));
    const process: jest.Mock = jest
      .fn()
      .mockImplementationOnce(() => {
        throw new Error("sync failure");
      })
      .mockRejectedValueOnce(new Error("async failure"))
      .mockResolvedValue(undefined);
    await run(process);
    expect(process).toHaveBeenCalledTimes(rows.length);
    expect(logger.error).toHaveBeenCalledTimes(4);
    expect(release).toHaveBeenCalledTimes(1);
    /*
     * The sweep went on past them, and its run ends as failed, saying how
     * many of the monitors it checked failed, over both pages (#13052).
     */
    expect(report.getFailure()?.message).toBe(
      `2 of ${rows.length} monitors failed, the first: sync failure`,
    );
  });

  test("a sweep whose every monitor was checked has nothing to report", async () => {
    findBy.mockResolvedValueOnce(monitors(3));
    await run(jest.fn().mockResolvedValue(undefined));
    expect(report.hasFailed()).toBe(false);
    expect(report.getFailure()).toBeNull();
  });

  test("a page handler is handed the run's report, to tell the monitors that failed to (#13052)", async () => {
    findBy.mockResolvedValueOnce(monitors(2));
    const onPage: jest.Mock = jest.fn().mockResolvedValue(undefined);
    await runMonitorSweep({
      jobName: "test-sweep",
      queries: [{ disableActiveMonitoring: false }],
      select: { monitorSteps: true },
      onPage: onPage,
      report: report,
    });
    expect(onPage).toHaveBeenCalledTimes(1);
    expect(onPage.mock.calls[0]![1].report).toBe(report);
    expect(onPage.mock.calls[0]![1].isAcquired()).toBe(true);
  });

  /*
   * A monitor paused, archived or disabled after the page was read is
   * refused by MonitorResource (issue #8069): a Probe Status monitor's
   * evaluation throws it to the sweep. Logged at debug, never at error, and
   * the sweep goes on.
   */
  test("a monitor refused mid-check is logged at debug, not error, and the sweep goes on", async () => {
    const rows: Array<Monitor> = monitors(3);
    findBy.mockResolvedValueOnce(rows);
    const process: jest.Mock = jest
      .fn()
      .mockRejectedValueOnce(
        new BadDataException(
          ExceptionMessages.MonitorDisabledBecauseOfScheduledMaintenanceEvent,
        ),
      )
      .mockResolvedValue(undefined);

    await run(process);

    expect(process).toHaveBeenCalledTimes(3);
    expect(logger.error).not.toHaveBeenCalled();
    // Nor is it a failure of the run (#13052).
    expect(report.hasFailed()).toBe(false);
    expect(
      (logger.debug as jest.Mock).mock.calls.filter((call: Array<unknown>) => {
        return (
          String(call[0]).includes(rows[0]!.id!.toString()) &&
          String(call[0]).includes(
            ExceptionMessages.MonitorDisabledBecauseOfScheduledMaintenanceEvent,
          )
        );
      }),
    ).toHaveLength(1);
  });

  test("releases the lock and propagates a page query failure", async () => {
    const failure: Error = new Error("database offline");
    findBy.mockRejectedValue(failure);
    await expect(run()).rejects.toBe(failure);
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("release failures do not hide the original query failure", async () => {
    const failure: Error = new Error("database offline");
    findBy.mockRejectedValue(failure);
    release.mockRejectedValue(new Error("redis offline"));
    await expect(run()).rejects.toBe(failure);
    expect(logger.error).toHaveBeenCalled();
  });

  test("stops starting work after losing the renewing lock", async () => {
    findBy.mockResolvedValueOnce(monitors(MONITOR_SWEEP_BATCH_SIZE));
    const process: jest.Mock = jest.fn().mockImplementation(async () => {
      mutex.isAcquired = false;
    });
    await run(process);
    expect(process).toHaveBeenCalledTimes(1);
    expect(findBy).toHaveBeenCalledTimes(1);
  });

  test("changing membership during processing does not skip later rows or revisit newly stamped rows in the second phase", async () => {
    const startedAt: Date = new Date("2026-09-04T12:00:00Z");
    const rows: Array<Monitor> = monitors(253);
    rows.forEach((row: Monitor, index: number) => {
      if (index >= 203) {
        row.incomingRequestMonitorHeartbeatCheckedAt = new Date(
          "2026-09-04T11:00:00Z",
        );
      }
    });
    findBy.mockImplementation(async (args: FindBy<Monitor>) => {
      const stamp: FindOperator<Date> = args.query
        .incomingRequestMonitorHeartbeatCheckedAt as FindOperator<Date>;
      const isNull: boolean = stamp.getSql!("stamp").includes("IS NULL");
      const cursor: FindOperator<ObjectID> | undefined = args.query._id as
        | FindOperator<ObjectID>
        | undefined;
      const after: string = cursor
        ? String(Object.values(cursor.objectLiteralParameters!)[0])
        : "";
      return rows
        .filter((row: Monitor) => {
          return (
            row.id!.toString() > after &&
            (isNull
              ? !row.incomingRequestMonitorHeartbeatCheckedAt
              : Boolean(
                  row.incomingRequestMonitorHeartbeatCheckedAt &&
                    row.incomingRequestMonitorHeartbeatCheckedAt < startedAt,
                ))
          );
        })
        .slice(0, Number(args.limit));
    });
    const processed: Array<string> = [];
    await runMonitorSweep({
      jobName: "heartbeat",
      queries: [
        { incomingRequestMonitorHeartbeatCheckedAt: QueryHelper.isNull() },
        {
          incomingRequestMonitorHeartbeatCheckedAt:
            QueryHelper.lessThan(startedAt),
        },
      ],
      select: { _id: true },
      processMonitor: async (row: Monitor) => {
        processed.push(row.id!.toString());
        row.incomingRequestMonitorHeartbeatCheckedAt = startedAt;
      },
      report: report,
    });
    expect(processed).toHaveLength(rows.length);
    expect(new Set(processed).size).toBe(rows.length);
    expect(findBy).toHaveBeenCalledTimes(4);
  });

  test("pages through multiple batches via onPage and stops if the sweep lock is lost", async () => {
    const page1: Array<Monitor> = monitors(MONITOR_SWEEP_BATCH_SIZE, 0);
    const page2: Array<Monitor> = monitors(2, MONITOR_SWEEP_BATCH_SIZE);
    findBy.mockResolvedValueOnce(page1).mockResolvedValueOnce(page2);

    const seenPages: Array<Array<string>> = [];
    const onPage: jest.Mock = jest.fn(
      async (
        page: Array<Monitor>,
        context: MonitorSweepPageContext,
      ): Promise<void> => {
        seenPages.push(
          page.map((monitor: Monitor): string => {
            return monitor.id!.toString();
          }),
        );
        expect(context.report).toBe(report);
        expect(context.isAcquired()).toBe(true);
      },
    );

    await runMonitorSweep({
      jobName: "test-sweep",
      queries: [{ disableActiveMonitoring: false }],
      select: { monitorSteps: true },
      onPage: onPage,
      report: report,
    });

    expect(onPage).toHaveBeenCalledTimes(2);
    expect(seenPages[0]).toHaveLength(MONITOR_SWEEP_BATCH_SIZE);
    expect(seenPages[1]).toEqual(
      page2.map((monitor: Monitor): string => {
        return monitor.id!.toString();
      }),
    );
    expect(release).toHaveBeenCalledTimes(1);

    // Losing the lock during page 1 prevents reading page 2.
    findBy.mockReset();
    findBy.mockResolvedValueOnce(page1).mockResolvedValueOnce(page2);
    const stopOnPage: jest.Mock = jest.fn(async (): Promise<void> => {
      mutex.isAcquired = false;
    });

    await runMonitorSweep({
      jobName: "test-sweep",
      queries: [{ disableActiveMonitoring: false }],
      select: { monitorSteps: true },
      onPage: stopOnPage,
      report: report,
    });

    expect(stopOnPage).toHaveBeenCalledTimes(1);
    expect(findBy).toHaveBeenCalledTimes(1);
    expect(release).toHaveBeenCalledTimes(2);
  });

  test("releases the lock and propagates errors thrown by onPage", async () => {
    const failure: Error = new Error("page handler failed");
    findBy.mockResolvedValueOnce(monitors(2));

    await expect(
      runMonitorSweep({
        jobName: "test-sweep",
        queries: [{ disableActiveMonitoring: false }],
        select: { monitorSteps: true },
        onPage: async (): Promise<void> => {
          throw failure;
        },
        report: report,
      }),
    ).rejects.toBe(failure);

    expect(release).toHaveBeenCalledTimes(1);
  });

  /*
   * compile-tests type-checks this file, so each @ts-expect-error below fails
   * the build if runMonitorSweep ever allows passing both handlers (leaving
   * processMonitor as dead code, #13244), neither handler, or concurrency
   * alongside onPage (where it is ignored).
   */
  test("passing both onPage and processMonitor, neither handler, or concurrency with onPage does not compile (#13244)", () => {
    // Made, never called: what each checks is that it does not compile.
    const invalidCalls: Array<() => Promise<void>> = [
      (): Promise<void> => {
        // @ts-expect-error - cannot pass both onPage and processMonitor (#13244)
        return runMonitorSweep({
          jobName: "test-sweep",
          queries: [{ disableActiveMonitoring: false }],
          select: { monitorSteps: true },
          onPage: async (): Promise<void> => {},
          processMonitor: async (): Promise<void> => {},
          report: report,
        });
      },
      (): Promise<void> => {
        // @ts-expect-error - must pass either onPage or processMonitor (#13244)
        return runMonitorSweep({
          jobName: "test-sweep",
          queries: [{ disableActiveMonitoring: false }],
          select: { monitorSteps: true },
          report: report,
        });
      },
      (): Promise<void> => {
        // @ts-expect-error - concurrency is only used by processMonitor, not onPage (#13244)
        return runMonitorSweep({
          jobName: "test-sweep",
          queries: [{ disableActiveMonitoring: false }],
          select: { monitorSteps: true },
          onPage: async (): Promise<void> => {},
          concurrency: 5,
          report: report,
        });
      },
    ];

    expect(invalidCalls).toHaveLength(3);
  });

  test("rejects at runtime before taking the lock if both or neither handler is passed past the compiler (#13244)", async () => {
    const bothHandlers: MonitorSweepInput = {
      jobName: "test-sweep",
      queries: [{ disableActiveMonitoring: false }],
      select: { monitorSteps: true },
      onPage: async (): Promise<void> => {},
      processMonitor: async (): Promise<void> => {},
      report: report,
    } as unknown as MonitorSweepInput;

    await expect(runMonitorSweep(bothHandlers)).rejects.toThrow(
      "test-sweep: runMonitorSweep requires exactly one of onPage or processMonitor",
    );

    const noHandler: MonitorSweepInput = {
      jobName: "test-sweep",
      queries: [{ disableActiveMonitoring: false }],
      select: { monitorSteps: true },
      report: report,
    } as unknown as MonitorSweepInput;

    await expect(runMonitorSweep(noHandler)).rejects.toThrow(
      "test-sweep: runMonitorSweep requires exactly one of onPage or processMonitor",
    );

    expect(lock).not.toHaveBeenCalled();
    expect(findBy).not.toHaveBeenCalled();
    expect(release).not.toHaveBeenCalled();
  });
});

describe("runPageMonitorsWithConcurrency (#13243)", () => {
  test("respects custom concurrency and caps in-flight monitor evaluations", async () => {
    const rows: Array<Monitor> = monitors(9);
    let active: number = 0;
    let peak: number = 0;
    const processed: Array<string> = [];

    await runPageMonitorsWithConcurrency({
      jobName: "test-page-sweep",
      monitors: rows,
      concurrency: 3,
      isAcquired: (): boolean => {
        return true;
      },
      processMonitor: async (monitor: Monitor): Promise<void> => {
        active++;
        peak = Math.max(peak, active);
        processed.push(monitor.id!.toString());
        await tick();
        active--;
      },
      report: report,
    });

    expect(peak).toBe(3);
    expect(processed).toHaveLength(9);
    expect(report.hasFailed()).toBe(false);
  });

  test("losing the lock mid-page lets in-flight evaluations finish, starts no more, and reports only started failures", async () => {
    const rows: Array<Monitor> = monitors(10);
    let acquired: boolean = true;
    const started: Array<string> = [];
    const finishers: Array<(error?: Error) => void> = [];

    const runPromise: Promise<void> = runPageMonitorsWithConcurrency({
      jobName: "test-page-sweep",
      monitors: rows,
      concurrency: 3,
      isAcquired: (): boolean => {
        return acquired;
      },
      processMonitor: async (monitor: Monitor): Promise<void> => {
        started.push(monitor.id!.toString());
        await new Promise<void>(
          (resolve: () => void, reject: (err: Error) => void) => {
            finishers.push((error?: Error) => {
              if (error) {
                reject(error);
              } else {
                resolve();
              }
            });
          },
        );
      },
      report: report,
    });

    await tick();
    expect(started).toEqual([
      rows[0]!.id!.toString(),
      rows[1]!.id!.toString(),
      rows[2]!.id!.toString(),
    ]);

    // Lock lost while 3 monitors are in flight.
    acquired = false;
    finishers[0]!();
    finishers[1]!(new Error("eval boom"));
    finishers[2]!();

    await runPromise;

    expect(started).toHaveLength(3);
    expect(logger.error).toHaveBeenCalledTimes(2);
    expect(report.getFailure()?.message).toBe(
      "1 of 3 monitors failed, the first: eval boom",
    );
  });

  test("refused monitors are logged at debug and excluded from reported failures alongside real failures", async () => {
    const rows: Array<Monitor> = monitors(4);

    await runPageMonitorsWithConcurrency({
      jobName: "test-page-sweep",
      monitors: rows,
      concurrency: 2,
      isAcquired: (): boolean => {
        return true;
      },
      processMonitor: async (monitor: Monitor): Promise<void> => {
        if (monitor.id!.toString() === rows[0]!.id!.toString()) {
          throw new BadDataException(ExceptionMessages.MonitorArchived);
        }

        if (monitor.id!.toString() === rows[2]!.id!.toString()) {
          throw new Error("db reset");
        }
      },
      report: report,
    });

    expect(logger.debug).toHaveBeenCalledTimes(1);
    expect(String((logger.debug as jest.Mock).mock.calls[0]![0])).toContain(
      rows[0]!.id!.toString(),
    );
    expect(String((logger.debug as jest.Mock).mock.calls[0]![0])).toContain(
      ExceptionMessages.MonitorArchived,
    );
    // logMonitorEvaluationError logs the message line and the error object for the one real failure.
    expect(logger.error).toHaveBeenCalledTimes(2);
    expect(String((logger.error as jest.Mock).mock.calls[0]![0])).toContain(
      rows[2]!.id!.toString(),
    );
    expect(report.getFailure()?.message).toBe(
      "1 of 4 monitors failed, the first: db reset",
    );
  });

  test("handles an empty monitors page without calling processMonitor or failing the report", async () => {
    const processMonitor: jest.Mock = jest.fn();

    await runPageMonitorsWithConcurrency({
      jobName: "test-page-sweep",
      monitors: [],
      isAcquired: (): boolean => {
        return true;
      },
      processMonitor: processMonitor,
      report: report,
    });

    expect(processMonitor).not.toHaveBeenCalled();
    expect(report.hasFailed()).toBe(false);
  });
});
