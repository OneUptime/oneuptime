import ProcessRunner, {
  SyntheticProcessRunnerError,
} from "../../../../Utils/Monitors/SyntheticRuntime/ProcessRunner";
import { SYNTHETIC_RUNTIME_FAULT_KIND } from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticRuntimeFault";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSize,
  SyntheticMonitorWorkerScreenSizeResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerTypes";
import { SyntheticWorkerFailure } from "../../../../Utils/Monitors/SyntheticRuntime/WorkerProtocol";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
} from "../../../../Utils/Monitors/SyntheticRuntime/Limits";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import { RetryAttempt } from "Common/Types/Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";

/*
 * ONE WORKER, ONE BROWSER, EVERY SCREEN SIZE (#12309).
 *
 * A check used to fork a worker and launch a browser for each browser and
 * screen size it named. Each browser now runs all of its screen sizes in one
 * worker, and every screen size still reports, retries and is timed on its
 * own. These tests hold the supervisor's half of that: what it asks a worker
 * for, and what it makes of the answer. ProcessRunner.run is the boundary.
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
  queueTimeoutInMs?: number | undefined;
}

interface WorkerRunResult {
  result: SyntheticMonitorWorkerResult;
  stdout: string;
  stderr: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
}

type ScreenSizeAnswer =
  | SyntheticMonitorWorkerExecution
  | { failure: SyntheticWorkerFailure }
  | { execution: SyntheticMonitorWorkerExecution; elapsedInMs: number };

const ALL_SCREEN_SIZES: Array<ScreenSizeType> = [
  ScreenSizeType.Desktop,
  ScreenSizeType.Mobile,
  ScreenSizeType.Tablet,
];

const RUNTIME_FAULT_MESSAGE: string =
  "Synthetic monitor could not start on this probe: the Chromium browser did not start. The monitored page was never opened, so this does not reflect the health of the monitored site.";

function ran(data: unknown): SyntheticMonitorWorkerExecution {
  return {
    returnValue: { data },
    logMessages: [],
    capturedMetrics: [],
    screenshots: {},
  };
}

function failedScript(scriptError: string): SyntheticMonitorWorkerExecution {
  return {
    logMessages: [],
    capturedMetrics: [],
    screenshots: {},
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

/*
 * A worker that answers for each screen size it was given, in order, from
 * `answers` (keyed by screen size).
 */
function answerEach(
  answers: Partial<Record<ScreenSizeType, ScreenSizeAnswer>>,
): (input: WorkerRunInput) => Promise<WorkerRunResult> {
  return async (input: WorkerRunInput): Promise<WorkerRunResult> => {
    return workerRunResult({
      screenSizes: input.payload.screenSizes.map(
        (
          screenSize: SyntheticMonitorWorkerScreenSize,
        ): SyntheticMonitorWorkerScreenSizeResult => {
          const answer: ScreenSizeAnswer | undefined =
            answers[screenSize.screenSizeType];

          if (!answer) {
            throw new Error(
              `The test gave no answer for ${screenSize.screenSizeType}.`,
            );
          }
          if ("failure" in answer) {
            return {
              screenSizeType: screenSize.screenSizeType,
              elapsedInMs: 0,
              failure: answer.failure,
            };
          }
          if ("execution" in answer) {
            return {
              screenSizeType: screenSize.screenSizeType,
              elapsedInMs: answer.elapsedInMs,
              execution: answer.execution,
            };
          }
          return {
            screenSizeType: screenSize.screenSizeType,
            elapsedInMs: 0,
            execution: answer,
          };
        },
      ),
    });
  };
}

function runtimeFault(message: string): SyntheticProcessRunnerError {
  const error: SyntheticProcessRunnerError = Object.create(
    SyntheticProcessRunnerError.prototype,
  ) as SyntheticProcessRunnerError;
  Object.assign(error, {
    name: "SyntheticProcessRunnerError",
    message,
    stdout: "",
    stderr: "",
    stdoutTruncated: false,
    stderrTruncated: false,
    kind: SYNTHETIC_RUNTIME_FAULT_KIND,
    remoteStack: `SyntheticRuntimeFault: ${message}\n    at SyntheticBrowser.start (/usr/src/app/Utils/Monitors/SyntheticRuntime/SyntheticBrowser.ts:240:13)`,
  });
  return error;
}

function results(
  responses: SyntheticMonitorResponse[] | null,
): Array<unknown> | undefined {
  return responses?.map((response: SyntheticMonitorResponse): unknown => {
    return response.result;
  });
}

function screenSizesOf(call: unknown[]): Array<ScreenSizeType> {
  return (call[0] as WorkerRunInput).payload.screenSizes.map(
    (screenSize: SyntheticMonitorWorkerScreenSize): ScreenSizeType => {
      return screenSize.screenSizeType;
    },
  );
}

describe("SyntheticMonitor runs every screen size of a browser in one worker", () => {
  const originalOneUptimeUrl: string | undefined = process.env["ONEUPTIME_URL"];
  const originalProbeKey: string | undefined = process.env["PROBE_KEY"];
  let SyntheticMonitor: SyntheticMonitorClass;
  let probeConfig: { PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS: number };
  let logger: LoggerClass;
  let runSpy: jest.SpyInstance;
  let chromePathSpy: jest.SpyInstance;
  let firefoxPathSpy: jest.SpyInstance;
  let timeoutSpy: jest.SpyInstance;
  let errorSpy: jest.SpyInstance;

  beforeAll(() => {
    process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
    process.env["PROBE_KEY"] = "test-probe-key";
    runSpy = jest.spyOn(ProcessRunner.prototype, "run");
    SyntheticMonitor = jest.requireActual<{
      default: SyntheticMonitorClass;
    }>("../../../../Utils/Monitors/MonitorTypes/SyntheticMonitor").default;
    probeConfig = jest.requireActual<typeof probeConfig>("../../../../Config");
    logger = jest.requireActual<{ default: LoggerClass }>(
      "Common/Server/Utils/Logger",
    ).default;
    chromePathSpy = jest
      .spyOn(SyntheticMonitor, "getChromeExecutablePath")
      .mockResolvedValue("/playwright/chromium");
    firefoxPathSpy = jest
      .spyOn(SyntheticMonitor, "getFirefoxExecutablePath")
      .mockResolvedValue("/playwright/firefox");
  });

  beforeEach(() => {
    runSpy.mockReset();
    chromePathSpy.mockClear();
    firefoxPathSpy.mockClear();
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

  function loggedErrors(): Array<string> {
    return errorSpy.mock.calls.map((call: unknown[]): string => {
      return String(call[0]);
    });
  }

  test("starts one worker for a browser at three screen sizes, and reports each size on its own", async () => {
    runSpy.mockImplementation(
      answerEach({
        [ScreenSizeType.Desktop]: ran("desktop"),
        [ScreenSizeType.Mobile]: ran("mobile"),
        [ScreenSizeType.Tablet]: ran("tablet"),
      }),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: screenSizeType };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    expect(runSpy).toHaveBeenCalledTimes(1);
    expect(chromePathSpy).toHaveBeenCalledTimes(1);
    const input: WorkerRunInput = runSpy.mock.calls[0]![0] as WorkerRunInput;
    expect(input.payload.browserType).toBe(BrowserType.Chromium);
    expect(input.payload.screenSizes).toEqual([
      {
        screenSizeType: ScreenSizeType.Desktop,
        viewport: { width: 1920, height: 1080 },
      },
      {
        screenSizeType: ScreenSizeType.Mobile,
        viewport: { width: 360, height: 640 },
      },
      {
        screenSizeType: ScreenSizeType.Tablet,
        viewport: { width: 1024, height: 768 },
      },
    ]);
    // What three workers of one screen size each were given, together.
    expect(input.timeoutInMs).toBe(
      3 *
        (probeConfig.PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS +
          SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS),
    );
    expect(input.queueTimeoutInMs).toBe(
      SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
    );

    expect(
      responses?.map((response: SyntheticMonitorResponse) => {
        return [
          response.browserType,
          response.screenSizeType,
          response.result,
          response.totalAttempts,
          response.retryAttempts,
        ];
      }),
    ).toEqual([
      [BrowserType.Chromium, ScreenSizeType.Desktop, "desktop", 1, undefined],
      [BrowserType.Chromium, ScreenSizeType.Mobile, "mobile", 1, undefined],
      [BrowserType.Chromium, ScreenSizeType.Tablet, "tablet", 1, undefined],
    ]);
  });

  test("gives a worker of one screen size the time a worker always had", async () => {
    runSpy.mockImplementation(answerEach({ [ScreenSizeType.Mobile]: ran(1) }));

    await SyntheticMonitor.execute({
      script: "return { data: 1 };",
      browserTypes: [BrowserType.Firefox],
      screenSizeTypes: [ScreenSizeType.Mobile],
    });

    expect((runSpy.mock.calls[0]![0] as WorkerRunInput).timeoutInMs).toBe(
      probeConfig.PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS +
        SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
    );
  });

  test("starts one worker for each browser, and keeps the browser-outer, screen-inner order", async () => {
    runSpy.mockImplementation(async (input: WorkerRunInput) => {
      return await answerEach({
        [ScreenSizeType.Desktop]: ran(`${input.payload.browserType}:Desktop`),
        [ScreenSizeType.Tablet]: ran(`${input.payload.browserType}:Tablet`),
      })(input);
    });

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Firefox, BrowserType.Chromium],
        screenSizeTypes: [ScreenSizeType.Tablet, ScreenSizeType.Desktop],
      });

    expect(runSpy).toHaveBeenCalledTimes(2);
    expect(
      runSpy.mock.calls.map((call: unknown[]) => {
        return (call[0] as WorkerRunInput).payload.browserType;
      }),
    ).toEqual([BrowserType.Firefox, BrowserType.Chromium]);
    expect(results(responses)).toEqual([
      "Firefox:Tablet",
      "Firefox:Desktop",
      "Chromium:Tablet",
      "Chromium:Desktop",
    ]);
  });

  test("retries only the screen size whose script failed, and keeps each size's own history", async () => {
    runSpy
      .mockImplementationOnce(
        answerEach({
          [ScreenSizeType.Desktop]: ran("desktop"),
          [ScreenSizeType.Mobile]: failedScript("button not found"),
          [ScreenSizeType.Tablet]: ran("tablet"),
        }),
      )
      .mockImplementationOnce(
        answerEach({ [ScreenSizeType.Mobile]: ran("mobile, second try") }),
      );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "await page.click('#buy');",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
        retryCountOnError: 2,
      });

    expect(runSpy.mock.calls.map(screenSizesOf)).toEqual([
      ALL_SCREEN_SIZES,
      [ScreenSizeType.Mobile],
    ]);
    // A retry of one screen size gets the time of one.
    expect((runSpy.mock.calls[1]![0] as WorkerRunInput).timeoutInMs).toBe(
      probeConfig.PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS +
        SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
    );
    expect(results(responses)).toEqual([
      "desktop",
      "mobile, second try",
      "tablet",
    ]);
    expect(responses?.[0]).toMatchObject({ totalAttempts: 1 });
    expect(responses?.[0]?.retryAttempts).toBeUndefined();
    expect(responses?.[1]).toMatchObject({
      scriptError: undefined,
      totalAttempts: 2,
      retryAttempts: [
        { attemptNumber: 1, scriptError: "button not found" },
        { attemptNumber: 2, scriptError: undefined },
      ],
    });
    expect(responses?.[2]).toMatchObject({ totalAttempts: 1 });
    expect(responses?.[2]?.retryAttempts).toBeUndefined();
  });

  test("stops retrying each screen size at its own limit", async () => {
    runSpy
      .mockImplementationOnce(
        answerEach({
          [ScreenSizeType.Desktop]: failedScript("desktop 1"),
          [ScreenSizeType.Mobile]: failedScript("mobile 1"),
        }),
      )
      .mockImplementationOnce(
        answerEach({
          [ScreenSizeType.Desktop]: ran("desktop"),
          [ScreenSizeType.Mobile]: failedScript("mobile 2"),
        }),
      )
      .mockImplementationOnce(
        answerEach({ [ScreenSizeType.Mobile]: failedScript("mobile 3") }),
      );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "throw new Error('failure');",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [ScreenSizeType.Desktop, ScreenSizeType.Mobile],
        retryCountOnError: 2,
      });

    expect(runSpy.mock.calls.map(screenSizesOf)).toEqual([
      [ScreenSizeType.Desktop, ScreenSizeType.Mobile],
      [ScreenSizeType.Desktop, ScreenSizeType.Mobile],
      [ScreenSizeType.Mobile],
    ]);
    expect(responses?.[0]).toMatchObject({
      result: "desktop",
      scriptError: undefined,
      totalAttempts: 2,
    });
    expect(responses?.[1]?.scriptError).toBe("mobile 3");
    expect(
      responses?.[1]?.retryAttempts?.map((attempt: RetryAttempt) => {
        return attempt.scriptError;
      }),
    ).toEqual(["mobile 1", "mobile 2", "mobile 3"]);
  });

  test("retries a runtime fault at one screen size even when the tenant asked for no retries, and that size alone", async () => {
    runSpy
      .mockImplementationOnce(
        answerEach({
          [ScreenSizeType.Desktop]: ran("desktop"),
          [ScreenSizeType.Mobile]: {
            failure: {
              message: RUNTIME_FAULT_MESSAGE,
              stack: `SyntheticRuntimeFault: ${RUNTIME_FAULT_MESSAGE}\n    at SyntheticBrowser.openPage (/usr/src/app/Utils/Monitors/SyntheticRuntime/SyntheticBrowser.ts:301:13)`,
              kind: SYNTHETIC_RUNTIME_FAULT_KIND,
              internalDetail:
                "The browser did not open a context and a page within 30000 ms.",
            },
          },
          [ScreenSizeType.Tablet]: ran("tablet"),
        }),
      )
      .mockImplementationOnce(
        answerEach({ [ScreenSizeType.Mobile]: ran("mobile") }),
      );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    expect(runSpy.mock.calls.map(screenSizesOf)).toEqual([
      ALL_SCREEN_SIZES,
      [ScreenSizeType.Mobile],
    ]);
    expect(results(responses)).toEqual(["desktop", "mobile", "tablet"]);
    expect(responses?.[1]?.retryAttempts).toEqual([
      expect.objectContaining({
        attemptNumber: 1,
        scriptError: RUNTIME_FAULT_MESSAGE,
      }),
      expect.objectContaining({ attemptNumber: 2, scriptError: undefined }),
    ]);
    // Logged as ours, naming the screen size, the diagnosis beside it.
    const errors: Array<string> = loggedErrors();
    expect(errors).toEqual([
      expect.stringMatching(
        /^Synthetic Monitor runtime fault after \d+ ms \(browser: Chromium, screen size: Mobile\): Synthetic monitor could not start on this probe/,
      ),
      expect.stringContaining(
        "The browser did not open a context and a page within 30000 ms.",
      ),
    ]);
    expect(errorSpy.mock.calls[0]?.[1]).toBeUndefined();
  });

  test("keeps an ordinary worker failure at one screen size to that screen size", async () => {
    runSpy.mockImplementationOnce(
      answerEach({
        [ScreenSizeType.Desktop]: {
          failure: {
            message: "Synthetic worker result is malformed.",
            stack:
              "Error: Synthetic worker result is malformed.\n    at WorkerController.validateWorkerResult",
          },
        },
        [ScreenSizeType.Tablet]: ran("tablet"),
      }),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Firefox],
        screenSizeTypes: [ScreenSizeType.Desktop, ScreenSizeType.Tablet],
      });

    // As a run that failed this way always reported it: its stack included.
    expect(responses?.[0]).toMatchObject({
      browserType: BrowserType.Firefox,
      screenSizeType: ScreenSizeType.Desktop,
      scriptError:
        "Synthetic worker result is malformed.\nError: Synthetic worker result is malformed.\n    at WorkerController.validateWorkerResult",
      totalAttempts: 1,
      logMessages: [],
      screenshots: {},
    });
    expect(responses?.[1]).toMatchObject({
      result: "tablet",
      scriptError: undefined,
      totalAttempts: 1,
    });
    expect(runSpy).toHaveBeenCalledTimes(1);
  });

  test("fails every screen size of a worker that failed as a whole, logs it once, and retries them together", async () => {
    runSpy
      .mockRejectedValueOnce(runtimeFault(RUNTIME_FAULT_MESSAGE))
      .mockImplementationOnce(
        answerEach({
          [ScreenSizeType.Desktop]: ran("desktop"),
          [ScreenSizeType.Mobile]: ran("mobile"),
          [ScreenSizeType.Tablet]: ran("tablet"),
        }),
      );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    expect(runSpy.mock.calls.map(screenSizesOf)).toEqual([
      ALL_SCREEN_SIZES,
      ALL_SCREEN_SIZES,
    ]);
    expect(results(responses)).toEqual(["desktop", "mobile", "tablet"]);
    for (const response of responses || []) {
      expect(response.totalAttempts).toBe(2);
      expect(response.retryAttempts?.[0]?.scriptError).toBe(
        RUNTIME_FAULT_MESSAGE,
      );
    }
    expect(
      loggedErrors().filter((entry: string): boolean => {
        return entry.startsWith("Synthetic Monitor runtime fault");
      }),
    ).toEqual([
      expect.stringContaining(
        "(browser: Chromium, screen sizes: Desktop, Mobile, Tablet)",
      ),
    ]);
  });

  test("reports an ordinary failure of the whole worker at every screen size", async () => {
    runSpy.mockRejectedValue(
      new Error("Synthetic worker timed out after 540000ms."),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

    expect(runSpy).toHaveBeenCalledTimes(1);
    expect(
      responses?.map((response: SyntheticMonitorResponse) => {
        return [response.screenSizeType, response.scriptError];
      }),
    ).toEqual([
      [ScreenSizeType.Desktop, "Synthetic worker timed out after 540000ms."],
      [ScreenSizeType.Mobile, "Synthetic worker timed out after 540000ms."],
      [ScreenSizeType.Tablet, "Synthetic worker timed out after 540000ms."],
    ]);
  });

  test("times each screen size as the run it used to have: the shared start-up, then its own part", async () => {
    let nowInNs: number = 5_000_000_000;
    const hrtimeSpy: jest.SpyInstance = jest
      .spyOn(process, "hrtime")
      .mockImplementation(((previous?: [number, number]): [number, number] => {
        const elapsedInNs: number = previous
          ? nowInNs - (previous[0] * 1_000_000_000 + previous[1])
          : nowInNs;
        return [
          Math.floor(elapsedInNs / 1_000_000_000),
          elapsedInNs % 1_000_000_000,
        ];
      }) as unknown as typeof process.hrtime);
    runSpy.mockImplementationOnce(async (input: WorkerRunInput) => {
      // 3 s of start-up, then 2 s, 3 s and 1 s at each size.
      nowInNs += 9_000 * 1_000_000;
      return await answerEach({
        [ScreenSizeType.Desktop]: {
          execution: ran("desktop"),
          elapsedInMs: 2_000,
        },
        [ScreenSizeType.Mobile]: {
          execution: { ...ran("mobile"), totpWaitInMs: 500 },
          elapsedInMs: 3_000,
        },
        [ScreenSizeType.Tablet]: {
          execution: ran("tablet"),
          elapsedInMs: 1_000,
        },
      })(input);
    });

    try {
      const responses: SyntheticMonitorResponse[] | null =
        await SyntheticMonitor.execute({
          script: "return { data: true };",
          browserTypes: [BrowserType.Chromium],
          screenSizeTypes: ALL_SCREEN_SIZES,
        });

      expect(
        responses?.map((response: SyntheticMonitorResponse): number => {
          return response.executionTimeInMS;
        }),
      ).toEqual([
        3_000 + 2_000,
        // Its wait for a one-time code is OneUptime's, not the site's.
        3_000 + 3_000 - 500,
        3_000 + 1_000,
      ]);
    } finally {
      hrtimeSpy.mockRestore();
    }
  });

  test("fails every screen size of a worker that answered for screen sizes it was not given", async () => {
    runSpy.mockResolvedValueOnce(
      workerRunResult({
        screenSizes: [
          {
            screenSizeType: ScreenSizeType.Mobile,
            elapsedInMs: 0,
            execution: ran("mobile"),
          },
          {
            screenSizeType: ScreenSizeType.Desktop,
            elapsedInMs: 0,
            execution: ran("desktop"),
          },
        ],
      }),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [ScreenSizeType.Desktop, ScreenSizeType.Mobile],
      });

    expect(
      responses?.map((response: SyntheticMonitorResponse) => {
        return [response.screenSizeType, response.result, response.scriptError];
      }),
    ).toEqual([
      [
        ScreenSizeType.Desktop,
        undefined,
        "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
      ],
      [
        ScreenSizeType.Mobile,
        undefined,
        "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
      ],
    ]);
  });

  test("runs a screen size named twice in a worker of its own, and answers for both", async () => {
    runSpy.mockImplementation(
      answerEach({
        [ScreenSizeType.Desktop]: ran("desktop"),
        [ScreenSizeType.Mobile]: ran("mobile"),
        [ScreenSizeType.Tablet]: ran("tablet"),
      }),
    );

    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [...ALL_SCREEN_SIZES, ScreenSizeType.Desktop],
      });

    expect(runSpy.mock.calls.map(screenSizesOf)).toEqual([
      ALL_SCREEN_SIZES,
      [ScreenSizeType.Desktop],
    ]);
    expect(
      responses?.map((response: SyntheticMonitorResponse) => {
        return response.screenSizeType;
      }),
    ).toEqual([...ALL_SCREEN_SIZES, ScreenSizeType.Desktop]);
  });

  test("starts no worker for a browser with no screen size", async () => {
    const responses: SyntheticMonitorResponse[] | null =
      await SyntheticMonitor.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: [],
      });

    expect(responses).toEqual([]);
    expect(runSpy).not.toHaveBeenCalled();
  });

  test("never gives a worker longer than a Node.js timer can wait", async () => {
    const originalTimeout: string | undefined =
      process.env["PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS"];
    process.env["PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS"] = String(
      MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
    );

    try {
      let isolatedRun: jest.SpyInstance | undefined;
      let isolatedMonitor: SyntheticMonitorClass | undefined;
      jest.isolateModules(() => {
        isolatedRun = jest
          .spyOn(
            jest.requireActual<{ default: typeof ProcessRunner }>(
              "../../../../Utils/Monitors/SyntheticRuntime/ProcessRunner",
            ).default.prototype,
            "run",
          )
          .mockImplementation(
            answerEach({
              [ScreenSizeType.Desktop]: ran(1),
              [ScreenSizeType.Mobile]: ran(2),
              [ScreenSizeType.Tablet]: ran(3),
            }) as never,
          );
        isolatedMonitor = jest.requireActual<{
          default: SyntheticMonitorClass;
        }>("../../../../Utils/Monitors/MonitorTypes/SyntheticMonitor").default;
      });
      jest
        .spyOn(isolatedMonitor!, "getChromeExecutablePath")
        .mockResolvedValue("/playwright/chromium");

      await isolatedMonitor!.execute({
        script: "return { data: true };",
        browserTypes: [BrowserType.Chromium],
        screenSizeTypes: ALL_SCREEN_SIZES,
      });

      expect(
        (isolatedRun!.mock.calls[0]![0] as WorkerRunInput).timeoutInMs,
      ).toBe(MAX_NODE_TIMER_DELAY_IN_MS);
    } finally {
      if (originalTimeout === undefined) {
        delete process.env["PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS"];
      } else {
        process.env["PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS"] =
          originalTimeout;
      }
    }
  });
});
