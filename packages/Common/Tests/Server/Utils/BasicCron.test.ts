import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import cron from "node-cron";
import logger from "../../../Server/Utils/Logger";
import BasicCron, { runBasicCronJobNow } from "../../../Server/Utils/BasicCron";

/*
 * The wrapper every scheduled job in the app is registered through.
 *
 * Its job is not scheduling — node-cron does that — it is making sure one bad
 * run cannot end the schedule. A cron callback that throws takes its timer
 * with it, so a job that failed once at 03:00 would simply never run again,
 * and nothing would say so: the next morning looks exactly like a night with
 * nothing to do. That is why the tick is wrapped, and it is the behaviour
 * worth pinning here.
 *
 * The startup run is deliberately NOT inside that guard, and the asymmetry is
 * the interesting part of this module — see the last block.
 */

jest.mock("node-cron", () => {
  return { __esModule: true, default: { schedule: jest.fn() } };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const mockedCron: { schedule: jest.Mock } = cron as unknown as {
  schedule: jest.Mock;
};

const mockedLogger: {
  debug: jest.Mock;
  warn: jest.Mock;
  error: jest.Mock;
} = logger as unknown as {
  debug: jest.Mock;
  warn: jest.Mock;
  error: jest.Mock;
};

const EVERY_FIVE_MINUTES: string = "*/5 * * * *";

/*
 * The run function BasicCron is handed. jest.Mock's first type parameter is
 * the RETURN type, so this is "a mock taking no arguments and answering with
 * a promise" - named once here rather than restated at every call site.
 */
type RunMock = jest.Mock<(...args: []) => Promise<void>>;

function succeedingRun(): RunMock {
  const mock: RunMock = jest.fn() as unknown as RunMock;
  mock.mockImplementation((): Promise<void> => {
    return Promise.resolve();
  });
  return mock;
}

function failingRun(message: string): RunMock {
  const mock: RunMock = jest.fn() as unknown as RunMock;
  mock.mockImplementation((): Promise<void> => {
    return Promise.reject(new Error(message));
  });
  return mock;
}

/*
 * BasicCron is declared as returning void but its implementation is async, so
 * every call site here goes through this. That mismatch is not incidental
 * tidying - it is the reason a startup failure reaches callers as an
 * unhandled rejection rather than a thrown error, which the last test covers.
 */
function startCron(data: {
  jobName: string;
  schedule: string;
  runOnStartup: boolean;
  runFunction: RunMock;
}): Promise<void> {
  return BasicCron({
    jobName: data.jobName,
    options: {
      schedule: data.schedule,
      runOnStartup: data.runOnStartup,
    },
    runFunction: data.runFunction as never,
  }) as unknown as Promise<void>;
}

/*
 * The callback node-cron was handed. Invoking it is what "the schedule fired"
 * means, without waiting five real minutes for it.
 */
function scheduledTick(): () => Promise<void> {
  return mockedCron.schedule.mock.calls[0]![1] as () => Promise<void>;
}

// Lets the ticks a release lets go of run to their next await.
async function flushPromises(): Promise<void> {
  for (let i: number = 0; i < 20; i++) {
    await Promise.resolve();
  }
}

describe("BasicCron", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  describe("registration", () => {
    test("registers the job on the schedule it was given", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      expect(mockedCron.schedule).toHaveBeenCalledTimes(1);
      expect(mockedCron.schedule.mock.calls[0]![0]).toBe(EVERY_FIVE_MINUTES);
    });

    /*
     * Registering must not run the job. A job that ran once per process start
     * would fire on every rolling restart and every replica.
     */
    test("registering alone does not run the job", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      expect(run).not.toHaveBeenCalled();
    });
  });

  describe("a scheduled run", () => {
    test("runs the job when the schedule fires", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      await scheduledTick()();

      expect(run).toHaveBeenCalledTimes(1);
    });

    /*
     * The whole point of the wrapper. An unhandled throw inside a node-cron
     * callback ends that timer, so the job silently stops running for the
     * lifetime of the process - and a job that never runs looks identical to
     * a job with nothing to do.
     */
    test("a throwing run is swallowed, so the schedule survives it", async () => {
      const run: RunMock = failingRun("job blew up");

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      await expect(scheduledTick()()).resolves.toBeUndefined();
      expect(mockedLogger.error).toHaveBeenCalled();
    });

    test("a failed run does not stop later runs from firing", async () => {
      const run: RunMock = succeedingRun();
      run.mockImplementationOnce((): Promise<void> => {
        return Promise.reject(new Error("first run blew up"));
      });

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      await scheduledTick()();
      await scheduledTick()();

      expect(run).toHaveBeenCalledTimes(2);
    });

    /*
     * The job's name is what makes a line in the log attributable to one of
     * many scheduled jobs. Logged without it, a failure says only that
     * something somewhere failed.
     */
    test("the job's name is in what it logs", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "DistinctiveJobName",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      await scheduledTick()();

      const logged: string = mockedLogger.debug.mock.calls
        .map((callArgs: Array<unknown>): string => {
          return String(callArgs[0]);
        })
        .join("\n");

      expect(logged).toContain("DistinctiveJobName");
    });
  });

  describe("the startup run", () => {
    test("runs the job immediately when asked to", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: true,
        runFunction: run,
      });

      expect(run).toHaveBeenCalledTimes(1);
    });

    /*
     * The startup run is in addition to the schedule, not instead of it - a
     * job that ran once at boot and was never registered would go quiet after
     * the first tick.
     */
    test("it still registers the recurring schedule", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "TestJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: true,
        runFunction: run,
      });

      expect(mockedCron.schedule).toHaveBeenCalledTimes(1);

      await scheduledTick()();

      expect(run).toHaveBeenCalledTimes(2);
    });

    /*
     * BasicCronFunction returns void and callers do not await it, so a
     * startup failure must be caught and logged rather than leaking as an
     * unhandled promise rejection that crashes the process.
     */
    test("a startup failure is caught and logged instead of leaking as an unhandled rejection", async () => {
      const run: RunMock = failingRun("transient failure at boot");

      await expect(
        startCron({
          jobName: "TestJob",
          schedule: EVERY_FIVE_MINUTES,
          runOnStartup: true,
          runFunction: run,
        }),
      ).resolves.toBeUndefined();

      expect(mockedLogger.error).toHaveBeenCalled();

      // Recurring schedule still runs cleanly on the next tick.
      run.mockImplementationOnce((): Promise<void> => {
        return Promise.resolve();
      });
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(2);
    });
  });

  describe("overlap guard", () => {
    test("skips overlapping scheduled ticks while a previous run is still in progress", async () => {
      let releaseFirstRun: (() => void) | null = null;
      const run: RunMock = jest.fn(() => {
        return new Promise<void>((resolve: () => void) => {
          releaseFirstRun = resolve;
        });
      }) as unknown as RunMock;

      await startCron({
        jobName: "SlowJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      const firstTick: Promise<void> = scheduledTick()();
      await Promise.resolve();

      // Second tick fires while first is still running: must be skipped.
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(1);
      expect(mockedLogger.warn).toHaveBeenCalledWith(
        expect.stringContaining("Skipping overlapping run"),
        { jobName: "SlowJob" },
      );

      // Once the first run finishes, subsequent ticks execute normally.
      releaseFirstRun!();
      await firstTick;

      run.mockImplementationOnce((): Promise<void> => {
        return Promise.resolve();
      });
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(2);
    });

    test("clears the overlap guard even when a tick throws", async () => {
      const run: RunMock = failingRun("boom");

      await startCron({
        jobName: "FlakyJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(1);

      run.mockImplementationOnce((): Promise<void> => {
        return Promise.resolve();
      });
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(2);
    });
  });

  /*
   * A probe's job woken when work is created for it, rather than at its next
   * tick (OneUptime issue #12300).
   */
  describe("run now, out of schedule", () => {
    test("runs the job at once, and says it ran", async () => {
      const run: RunMock = succeedingRun();

      await startCron({
        jobName: "WakeableJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      expect(run).not.toHaveBeenCalled();
      expect(await runBasicCronJobNow("WakeableJob")).toBe(true);
      expect(run).toHaveBeenCalledTimes(1);

      // Its schedule carries on as before.
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(2);
    });

    test("a job of no such name: nothing runs", async () => {
      expect(await runBasicCronJobNow("NoSuchJob")).toBe(false);
    });

    test("woken while a tick of it runs: not alongside it, and without the overlap warning, but once more when it ends", async () => {
      const releases: Array<() => void> = [];
      const run: RunMock = jest.fn(() => {
        return new Promise<void>((resolve: () => void) => {
          releases.push(resolve);
        });
      }) as unknown as RunMock;

      await startCron({
        jobName: "BusyWakeableJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      const tick: Promise<void> = scheduledTick()();
      await Promise.resolve();

      /*
       * The tick may have looked for work before what woke the job was
       * made: woken twice meanwhile, it runs once more, once.
       */
      expect(await runBasicCronJobNow("BusyWakeableJob")).toBe(false);
      expect(await runBasicCronJobNow("BusyWakeableJob")).toBe(false);
      expect(run).toHaveBeenCalledTimes(1);
      expect(mockedLogger.warn).not.toHaveBeenCalled();

      releases[0]!();
      await flushPromises();
      expect(run).toHaveBeenCalledTimes(2);

      releases[1]!();
      await tick;
      expect(run).toHaveBeenCalledTimes(2);

      // Woken now, and a scheduled tick meanwhile is the one skipped.
      const woken: Promise<boolean> = runBasicCronJobNow("BusyWakeableJob");
      await Promise.resolve();
      await scheduledTick()();
      expect(run).toHaveBeenCalledTimes(3);
      expect(mockedLogger.warn).toHaveBeenCalledWith(
        expect.stringContaining("Skipping overlapping run"),
        { jobName: "BusyWakeableJob" },
      );

      releases[2]!();
      expect(await woken).toBe(true);
      // A skipped scheduled tick asks for no run after it.
      expect(run).toHaveBeenCalledTimes(3);
    });

    test("never two ticks of it at once, however wakes and ticks interleave", async () => {
      let running: number = 0;
      let mostAtOnce: number = 0;
      const releases: Array<() => void> = [];
      const run: RunMock = jest.fn(() => {
        running++;
        mostAtOnce = Math.max(mostAtOnce, running);
        return new Promise<void>((resolve: () => void) => {
          releases.push((): void => {
            running--;
            resolve();
          });
        });
      }) as unknown as RunMock;

      await startCron({
        jobName: "InterleavedWakeableJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      const pending: Array<Promise<unknown>> = [];

      for (let i: number = 0; i < 20; i++) {
        pending.push(
          i % 3 === 0
            ? scheduledTick()()
            : runBasicCronJobNow("InterleavedWakeableJob"),
        );
        await flushPromises();

        if (i % 4 === 3) {
          while (releases.length > 0) {
            releases.shift()!();
            await flushPromises();
          }
        }
      }

      while (releases.length > 0) {
        releases.shift()!();
        await flushPromises();
      }

      await Promise.all(pending);
      expect(mostAtOnce).toBe(1);
      expect(running).toBe(0);
    });

    test("a run that throws is caught and logged, and the job runs again later", async () => {
      const run: RunMock = failingRun("woken and failed");

      await startCron({
        jobName: "FailingWakeableJob",
        schedule: EVERY_FIVE_MINUTES,
        runOnStartup: false,
        runFunction: run,
      });

      expect(await runBasicCronJobNow("FailingWakeableJob")).toBe(true);
      expect(mockedLogger.error).toHaveBeenCalled();

      run.mockImplementationOnce((): Promise<void> => {
        return Promise.resolve();
      });
      expect(await runBasicCronJobNow("FailingWakeableJob")).toBe(true);
      expect(run).toHaveBeenCalledTimes(2);
    });
  });
});
