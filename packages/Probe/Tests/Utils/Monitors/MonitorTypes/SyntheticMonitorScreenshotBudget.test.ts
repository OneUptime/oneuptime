import ProcessRunner from "../../../../Utils/Monitors/SyntheticRuntime/ProcessRunner";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSize,
  SyntheticMonitorWorkerScreenSizeResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import { MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK } from "../../../../Utils/Monitors/SyntheticRuntime/Limits";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";

/*
 * A CHECK'S SCREENSHOT BUDGET, AS THE SUPERVISOR HANDS IT OUT (#12310).
 *
 * A check keeps at most PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK
 * of screenshots over every browser and screen size it runs. Each worker run
 * is given its combinations' share of what is left (maxScreenshotBytes),
 * what a run did not use goes to the runs after it, and an attempt that is
 * run again gives back what it kept. ProcessRunner.run is the boundary: the
 * workers here keep what the test says, up to what they were given.
 */

interface SyntheticMonitorClass {
  execute(options: {
    script: string;
    browserTypes: BrowserType[];
    screenSizeTypes: ScreenSizeType[];
    retryCountOnError?: number;
  }): Promise<SyntheticMonitorResponse[] | null>;
  getChromeExecutablePath(): Promise<string>;
  getFirefoxExecutablePath(): Promise<string>;
}

interface LoggerClass {
  error(message: unknown, attributes?: unknown): void;
}

interface WorkerRunInput {
  payload: SyntheticMonitorWorkerConfig;
  timeoutInMs: number;
}

interface WorkerRunResult {
  result: SyntheticMonitorWorkerResult;
  stdout: string;
  stderr: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
}

const MIB: number = 1024 * 1024;

const ALL_SCREEN_SIZES: Array<ScreenSizeType> = [
  ScreenSizeType.Desktop,
  ScreenSizeType.Mobile,
  ScreenSizeType.Tablet,
];

// A base64 screenshot of `bytes` bytes.
function encoded(bytes: number): string {
  return Buffer.alloc(bytes, 1).toString("base64");
}

function execution(
  screenshots: Record<string, string>,
  scriptError?: string,
): SyntheticMonitorWorkerExecution {
  return {
    returnValue: { data: true },
    logMessages: [],
    capturedMetrics: [],
    screenshots,
    scriptError,
  };
}

function workerRunResult(
  result: SyntheticMonitorWorkerResult,
): WorkerRunResult {
  return {
    result,
    stdout: "",
    stderr: "",
    stdoutTruncated: false,
    stderrTruncated: false,
  };
}

function bytesOf(response: SyntheticMonitorResponse): number {
  return Object.values(response.screenshots || {}).reduce(
    (total: number, screenshot: string): number => {
      return total + Buffer.from(screenshot, "base64").byteLength;
    },
    0,
  );
}

/*
 * A worker that keeps, at each screen size, `perScreenSize` bytes of
 * screenshots, or all it may (its equal share of what it was given) when
 * that is less: the rule SyntheticMonitorWorkerRun keeps.
 */
function keepUpTo(
  perScreenSize: number,
  scriptErrorAt?: (input: WorkerRunInput, index: number) => string | undefined,
): (input: WorkerRunInput) => Promise<WorkerRunResult> {
  return async (input: WorkerRunInput): Promise<WorkerRunResult> => {
    let left: number = input.payload.maxScreenshotBytes as number;
    const sizes: Array<SyntheticMonitorWorkerScreenSize> =
      input.payload.screenSizes;

    return workerRunResult({
      screenSizes: sizes.map(
        (
          screenSize: SyntheticMonitorWorkerScreenSize,
          index: number,
        ): SyntheticMonitorWorkerScreenSizeResult => {
          const share: number = Math.floor(left / (sizes.length - index));
          const kept: number = Math.min(perScreenSize, share);
          left -= kept;
          return {
            screenSizeType: screenSize.screenSizeType,
            elapsedInMs: 0,
            execution: execution(
              kept > 0 ? { page: encoded(kept) } : {},
              scriptErrorAt?.(input, index),
            ),
          };
        },
      ),
    });
  };
}

describe("SyntheticMonitor keeps a check's screenshots within its budget", () => {
  const originalOneUptimeUrl: string | undefined = process.env["ONEUPTIME_URL"];
  const originalProbeKey: string | undefined = process.env["PROBE_KEY"];
  let SyntheticMonitor: SyntheticMonitorClass;
  let budget: number;
  let logger: LoggerClass;
  let runSpy: jest.SpyInstance;
  let timeoutSpy: jest.SpyInstance;
  let errorSpy: jest.SpyInstance;

  beforeAll(() => {
    process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
    process.env["PROBE_KEY"] = "test-probe-key";
    runSpy = jest.spyOn(ProcessRunner.prototype, "run");
    SyntheticMonitor = jest.requireActual<{
      default: SyntheticMonitorClass;
    }>("../../../../Utils/Monitors/MonitorTypes/SyntheticMonitor").default;
    budget = jest.requireActual<{
      PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK: number;
    }>(
      "../../../../Config",
    ).PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK;
    logger = jest.requireActual<{ default: LoggerClass }>(
      "Common/Server/Utils/Logger",
    ).default;
    jest
      .spyOn(SyntheticMonitor, "getChromeExecutablePath")
      .mockResolvedValue("/playwright/chromium");
    jest
      .spyOn(SyntheticMonitor, "getFirefoxExecutablePath")
      .mockResolvedValue("/playwright/firefox");
  });

  beforeEach(() => {
    runSpy.mockReset();
    // Retries wait a second or two: here, not at all.
    timeoutSpy = jest.spyOn(global, "setTimeout").mockImplementation(((
      callback: () => void,
    ): NodeJS.Timeout => {
      callback();
      return {} as NodeJS.Timeout;
    }) as typeof setTimeout);
    errorSpy = jest.spyOn(logger, "error").mockImplementation((): void => {});
  });

  afterEach(() => {
    timeoutSpy.mockRestore();
    errorSpy.mockRestore();
  });

  afterAll(() => {
    jest.restoreAllMocks();
    if (originalOneUptimeUrl === undefined) {
      delete process.env["ONEUPTIME_URL"];
    } else {
      process.env["ONEUPTIME_URL"] = originalOneUptimeUrl;
    }
    if (originalProbeKey === undefined) {
      delete process.env["PROBE_KEY"];
    } else {
      process.env["PROBE_KEY"] = originalProbeKey;
    }
  });

  function allowances(): Array<number | undefined> {
    return runSpy.mock.calls.map((call: unknown[]): number | undefined => {
      return (call[0] as WorkerRunInput).payload.maxScreenshotBytes;
    });
  }

  test("keeps 8 MiB of screenshots a check unless the probe says otherwise, and at most 24 MiB", () => {
    expect(budget).toBe(8 * MIB);
    expect(MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK).toBe(24 * MIB);
  });

  test("gives each browser's run its screen sizes' share of the check's budget", async () => {
    runSpy.mockImplementation(keepUpTo(0));

    await SyntheticMonitor.execute({
      script: "return { data: true };",
      browserTypes: [BrowserType.Chromium, BrowserType.Firefox],
      screenSizeTypes: ALL_SCREEN_SIZES,
    });

    // Two browsers at three screen sizes: half each, the first keeping none.
    expect(allowances()).toEqual([budget / 2, budget]);
  });

  test("leaves what a browser's run did not keep to the next browser's", async () => {
    runSpy.mockImplementation(keepUpTo(MIB));

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium, BrowserType.Firefox],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    expect(allowances()).toEqual([budget / 2, budget - 3 * MIB]);
    expect(responses?.map(bytesOf)).toEqual([MIB, MIB, MIB, MIB, MIB, MIB]);
  });

  test("never lets a check keep more than its budget, when every run keeps all it may", async () => {
    runSpy.mockImplementation(keepUpTo(Number.MAX_SAFE_INTEGER));

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium, BrowserType.Firefox],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    const kept: Array<number> = (responses || []).map(bytesOf);
    expect(kept).toHaveLength(6);
    expect(
      kept.reduce((total: number, bytes: number): number => {
        return total + bytes;
      }, 0),
    ).toBeLessThanOrEqual(budget);
    // Each of the six got about a sixth.
    for (const bytes of kept) {
      expect(bytes).toBeGreaterThanOrEqual(Math.floor(budget / 6) - 2);
    }
  });

  test("gives back what an attempt kept when its screen size runs again, so the attempt the check reports may keep it", async () => {
    // Mobile's script fails the first time only.
    let mobileRuns: number = 0;
    runSpy.mockImplementation(
      keepUpTo(
        Number.MAX_SAFE_INTEGER,
        (input: WorkerRunInput, index: number) => {
          const screenSizeType: ScreenSizeType =
            input.payload.screenSizes[index]!.screenSizeType;
          if (screenSizeType !== ScreenSizeType.Mobile) {
            return undefined;
          }
          mobileRuns++;
          return mobileRuns === 1 ? "Timeout 5000ms exceeded." : undefined;
        },
      ),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
        retryCountOnError: 1,
      });

    const third: number = Math.floor(budget / 3);
    /*
     * The first run had the whole budget for three sizes, and kept all of
     * it. Mobile's attempt is run again: what it kept comes back, and the
     * retry may keep it.
     */
    expect(runSpy).toHaveBeenCalledTimes(2);
    expect(allowances()[0]).toBe(budget);
    expect(allowances()[1]).toBeGreaterThanOrEqual(third);
    expect(responses?.[1]?.scriptError).toBeUndefined();
    expect(responses?.[1]?.totalAttempts).toBe(2);
    const kept: Array<number> = (responses || []).map(bytesOf);
    expect(kept[1]).toBeGreaterThan(0);
    expect(
      kept.reduce((total: number, bytes: number): number => {
        return total + bytes;
      }, 0),
    ).toBeLessThanOrEqual(budget);
  });

  test("fails a run whose worker kept more than it was given, rather than report it", async () => {
    runSpy.mockImplementation(
      async (input: WorkerRunInput): Promise<WorkerRunResult> => {
        return workerRunResult({
          screenSizes: input.payload.screenSizes.map(
            (
              screenSize: SyntheticMonitorWorkerScreenSize,
            ): SyntheticMonitorWorkerScreenSizeResult => {
              return {
                screenSizeType: screenSize.screenSizeType,
                elapsedInMs: 0,
                execution: execution({
                  page: encoded(
                    (input.payload.maxScreenshotBytes as number) + 1,
                  ),
                }),
              };
            },
          ),
        });
      },
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [ScreenSizeType.Desktop],
      });

    expect(responses?.[0]?.scriptError).toBe(
      "Synthetic worker kept more screenshot bytes than its share of the check's screenshot budget.",
    );
    expect(responses?.[0]?.screenshots).toEqual({});
  });
});
