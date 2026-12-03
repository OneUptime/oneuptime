import fs from "fs";
import os from "os";
import path from "path";
import { performance } from "perf_hooks";
import { Browser, BrowserContext, Page } from "playwright";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorWorkerRun from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerRun";
import SyntheticBrowser, {
  SyntheticBrowserPage,
  SyntheticBrowserSession,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticBrowser";
import WorkerController, {
  WorkerControllerOptions,
} from "../../../../Utils/Monitors/SyntheticRuntime/WorkerController";
import SyntheticEgressProxy from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticEgressProxy";
import SyntheticRuntimeFault, {
  SYNTHETIC_RUNTIME_FAULT_KIND,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticRuntimeFault";
import {
  MAX_SANDBOX_LOG_BYTES,
  MAX_SANDBOX_LOG_MESSAGES,
  MAX_SCREENSHOT_BYTES,
  SandboxExecutionResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/RpcProtocol";
import {
  MAX_RUN_SCREENSHOT_BYTES,
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerResult,
  isSyntheticMonitorWorkerResult,
} from "../../../../Utils/Monitors/SyntheticRuntime/SyntheticMonitorWorkerTypes";

/*
 * The worker's side of #12309: one browser for a check's screen sizes, a
 * context of its own for each, and an answer for each. The browser and the
 * sandbox are stood in for here, so the order of what the run does can be
 * read off exactly; SyntheticMonitorWorkerRunBrowser.test.ts runs the same
 * code against a real browser.
 */

interface FakeScreenSizePage {
  browserContext: BrowserContext;
  page: Page;
  label: string;
}

const VIEWPORTS: Record<ScreenSizeType, { width: number; height: number }> = {
  [ScreenSizeType.Desktop]: { width: 1920, height: 1080 },
  [ScreenSizeType.Mobile]: { width: 360, height: 640 },
  [ScreenSizeType.Tablet]: { width: 1024, height: 768 },
};

function configFor(
  screenSizeTypes: Array<ScreenSizeType>,
): SyntheticMonitorWorkerConfig {
  return {
    code: "return { data: screenSizeType };",
    browserType: BrowserType.Chromium,
    screenSizes: screenSizeTypes.map((screenSizeType: ScreenSizeType) => {
      return { screenSizeType, viewport: VIEWPORTS[screenSizeType] };
    }),
    executablePath: "/playwright/chromium",
    timeoutInMs: 60_000,
    chromiumSandboxEnabled: true,
    args: { region: "eu" },
  };
}

function executionAt(screenSizeType: string): SandboxExecutionResult {
  return {
    returnValue: { data: screenSizeType },
    logMessages: [`ran at ${screenSizeType}`],
    capturedMetrics: [{ name: "steps", value: 3 }],
    screenshots: { [screenSizeType]: Buffer.from(`png:${screenSizeType}`) },
    scriptError: undefined,
  };
}

describe("SyntheticMonitorWorkerRun", () => {
  const originalHome: string | undefined = process.env["HOME"];
  let runDirectory: string;
  let events: Array<string>;
  let browser: Browser;
  let egress: SyntheticEgressProxy;
  let opened: Array<FakeScreenSizePage>;
  let startSpy: jest.SpyInstance;
  let openPageSpy: jest.SpyInstance;
  let closePageSpy: jest.SpyInstance;
  let executeSpy: jest.SpyInstance;

  beforeEach(() => {
    runDirectory = fs.mkdtempSync(path.join(os.tmpdir(), "synthetic-run-"));
    process.env["HOME"] = runDirectory;
    jest.spyOn(os, "tmpdir").mockReturnValue(runDirectory);

    events = [];
    opened = [];
    browser = { label: "the one browser" } as unknown as Browser;
    egress = {
      resetBrowserRefusals: jest.fn((): void => {
        events.push("reset refusals");
      }),
    } as unknown as SyntheticEgressProxy;

    startSpy = jest
      .spyOn(SyntheticBrowser, "start")
      .mockImplementation(
        async (data: {
          config: SyntheticMonitorWorkerConfig;
          onLaunched?: ((browser: Browser) => void) | undefined;
        }): Promise<SyntheticBrowserSession> => {
          events.push(`launch ${data.config.browserType}`);
          data.onLaunched?.(browser);
          return { browser, egress };
        },
      );
    openPageSpy = jest
      .spyOn(SyntheticBrowser, "openPage")
      .mockImplementation(
        async (data: {
          browser: Browser;
          viewport: { width: number; height: number };
        }): Promise<SyntheticBrowserPage> => {
          const label: string = `${data.viewport.width}x${data.viewport.height}`;
          events.push(`open ${label}`);
          const page: FakeScreenSizePage = {
            browserContext: { label } as unknown as BrowserContext,
            page: { label } as unknown as Page,
            label,
          };
          opened.push(page);
          return page;
        },
      );
    closePageSpy = jest
      .spyOn(SyntheticBrowser, "closePage")
      .mockImplementation(
        async (data: { browserContext: BrowserContext }): Promise<void> => {
          events.push(
            `close ${(data.browserContext as unknown as { label: string }).label}`,
          );
        },
      );
    executeSpy = jest
      .spyOn(WorkerController, "execute")
      .mockImplementation(
        async (
          options: WorkerControllerOptions,
        ): Promise<SandboxExecutionResult> => {
          events.push(`run ${options.screenSizeType}`);
          return executionAt(options.screenSizeType);
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
    fs.rmSync(runDirectory, { recursive: true, force: true });
    if (originalHome === undefined) {
      delete process.env["HOME"];
    } else {
      process.env["HOME"] = originalHome;
    }
  });

  test("launches the browser once and runs each screen size in a context of its own", async () => {
    const config: SyntheticMonitorWorkerConfig = configFor([
      ScreenSizeType.Desktop,
      ScreenSizeType.Mobile,
      ScreenSizeType.Tablet,
    ]);
    const launched: Array<Browser> = [];
    const started: Array<SyntheticBrowserSession> = [];

    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config,
        onLaunched: (value: Browser): void => {
          launched.push(value);
        },
        onStarted: (session: SyntheticBrowserSession): void => {
          started.push(session);
        },
      });

    expect(startSpy).toHaveBeenCalledTimes(1);
    expect(launched).toEqual([browser]);
    expect(started).toEqual([{ browser, egress }]);
    /*
     * Each size: its refusals forgotten, its own context opened, its script
     * run, and its context closed before the next size opens one - all but
     * the last, which closes with the browser after the worker replies.
     */
    expect(events).toEqual([
      "launch Chromium",
      "reset refusals",
      "open 1920x1080",
      "run Desktop",
      "close 1920x1080",
      "reset refusals",
      "open 360x640",
      "run Mobile",
      "close 360x640",
      "reset refusals",
      "open 1024x768",
      "run Tablet",
    ]);
    expect(
      openPageSpy.mock.calls.map((call: unknown[]) => {
        return call[0];
      }),
    ).toEqual([
      {
        browser,
        browserType: BrowserType.Chromium,
        viewport: { width: 1920, height: 1080 },
      },
      {
        browser,
        browserType: BrowserType.Chromium,
        viewport: { width: 360, height: 640 },
      },
      {
        browser,
        browserType: BrowserType.Chromium,
        viewport: { width: 1024, height: 768 },
      },
    ]);
    expect(closePageSpy).toHaveBeenCalledTimes(2);

    // The sandbox of each size gets that size's page, and the check's own settings.
    expect(
      executeSpy.mock.calls.map((call: unknown[]) => {
        const options: WorkerControllerOptions =
          call[0] as WorkerControllerOptions;
        return [
          (options.page as unknown as { label: string }).label,
          (options.browserContext as unknown as { label: string }).label,
          options.screenSizeType,
          options.browserType,
          options.code,
          options.args,
          options.timeoutInMs,
          options.egress,
        ];
      }),
    ).toEqual([
      [
        "1920x1080",
        "1920x1080",
        ScreenSizeType.Desktop,
        BrowserType.Chromium,
        config.code,
        { region: "eu" },
        60_000,
        egress,
      ],
      [
        "360x640",
        "360x640",
        ScreenSizeType.Mobile,
        BrowserType.Chromium,
        config.code,
        { region: "eu" },
        60_000,
        egress,
      ],
      [
        "1024x768",
        "1024x768",
        ScreenSizeType.Tablet,
        BrowserType.Chromium,
        config.code,
        { region: "eu" },
        60_000,
        egress,
      ],
    ]);

    expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
    expect(
      result.screenSizes.map(
        (screenSize: SyntheticMonitorWorkerResult["screenSizes"][number]) => {
          return [screenSize.screenSizeType, screenSize.execution];
        },
      ),
    ).toEqual([
      [
        ScreenSizeType.Desktop,
        {
          returnValue: { data: "Desktop" },
          logMessages: ["ran at Desktop"],
          capturedMetrics: [{ name: "steps", value: 3 }],
          screenshots: {
            Desktop: Buffer.from("png:Desktop").toString("base64"),
          },
          scriptError: undefined,
        },
      ],
      [
        ScreenSizeType.Mobile,
        {
          returnValue: { data: "Mobile" },
          logMessages: ["ran at Mobile"],
          capturedMetrics: [{ name: "steps", value: 3 }],
          screenshots: { Mobile: Buffer.from("png:Mobile").toString("base64") },
          scriptError: undefined,
        },
      ],
      [
        ScreenSizeType.Tablet,
        {
          returnValue: { data: "Tablet" },
          logMessages: ["ran at Tablet"],
          capturedMetrics: [{ name: "steps", value: 3 }],
          screenshots: { Tablet: Buffer.from("png:Tablet").toString("base64") },
          scriptError: undefined,
        },
      ],
    ]);
  });

  test("closes no context before replying for a check of one screen size", async () => {
    await SyntheticMonitorWorkerRun.execute({
      config: configFor([ScreenSizeType.Mobile]),
    });

    expect(events).toEqual([
      "launch Chromium",
      "reset refusals",
      "open 360x640",
      "run Mobile",
    ]);
    expect(closePageSpy).not.toHaveBeenCalled();
  });

  test("reports why a screen size's page did not open, and still runs the next one", async () => {
    openPageSpy.mockImplementationOnce(
      async (): Promise<SyntheticBrowserPage> => {
        events.push("open fails");
        throw new SyntheticRuntimeFault({
          message:
            "Synthetic monitor could not start on this probe: the Chromium browser did not start. The monitored page was never opened, so this does not reflect the health of the monitored site.",
          internalDetail: new Error(
            "The browser did not open a context and a page within 30000 ms.",
          ),
        });
      },
    );

    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop, ScreenSizeType.Mobile]),
      });

    expect(events).toEqual([
      "launch Chromium",
      "reset refusals",
      "open fails",
      "reset refusals",
      "open 360x640",
      "run Mobile",
    ]);
    expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
    expect(result.screenSizes[0]?.execution).toBeUndefined();
    expect(result.screenSizes[0]?.failure).toMatchObject({
      message: expect.stringContaining("could not start on this probe"),
      kind: SYNTHETIC_RUNTIME_FAULT_KIND,
      internalDetail: expect.stringContaining(
        "The browser did not open a context and a page within 30000 ms.",
      ),
    });
    expect(result.screenSizes[1]?.execution?.returnValue).toEqual({
      data: "Mobile",
    });
  });

  test("keeps a failure of one screen size's run to it, and closes its context all the same", async () => {
    executeSpy.mockImplementationOnce(
      async (): Promise<SandboxExecutionResult> => {
        events.push("run fails");
        throw new Error("Synthetic worker result is malformed.");
      },
    );

    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Tablet, ScreenSizeType.Desktop]),
      });

    expect(events).toEqual([
      "launch Chromium",
      "reset refusals",
      "open 1024x768",
      "run fails",
      "close 1024x768",
      "reset refusals",
      "open 1920x1080",
      "run Desktop",
    ]);
    expect(result.screenSizes[0]).toMatchObject({
      screenSizeType: ScreenSizeType.Tablet,
      failure: {
        message: "Synthetic worker result is malformed.",
        stack: expect.stringContaining("Synthetic worker result is malformed."),
      },
    });
    // An ordinary failure is no runtime fault, and carries no diagnosis.
    expect(result.screenSizes[0]?.failure?.kind).toBeUndefined();
    expect(result.screenSizes[0]?.failure?.internalDetail).toBeUndefined();
    expect(result.screenSizes[1]?.execution?.returnValue).toEqual({
      data: "Desktop",
    });
  });

  test("reports the script's own error as the script's, not as the worker's", async () => {
    executeSpy.mockImplementationOnce(
      async (): Promise<SandboxExecutionResult> => {
        return {
          ...executionAt("Desktop"),
          returnValue: undefined,
          scriptError: "Synthetic monitor script timed out after 60000 ms.",
          totpWaitInMs: 1_200,
        };
      },
    );

    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop]),
      });

    expect(result.screenSizes[0]?.failure).toBeUndefined();
    expect(result.screenSizes[0]?.execution).toMatchObject({
      scriptError: "Synthetic monitor script timed out after 60000 ms.",
      totpWaitInMs: 1_200,
    });
  });

  test("times each screen size from opening its context to closing it", async () => {
    let now: number = 1_000;
    jest.spyOn(performance, "now").mockImplementation((): number => {
      return now;
    });
    openPageSpy.mockImplementation(
      async (data: {
        viewport: { width: number; height: number };
      }): Promise<SyntheticBrowserPage> => {
        now += 100;
        const label: string = `${data.viewport.width}x${data.viewport.height}`;
        return {
          browserContext: { label } as unknown as BrowserContext,
          page: { label } as unknown as Page,
        };
      },
    );
    executeSpy.mockImplementation(
      async (
        options: WorkerControllerOptions,
      ): Promise<SandboxExecutionResult> => {
        now +=
          options.screenSizeType === ScreenSizeType.Desktop ? 2_000 : 500.4;
        return executionAt(options.screenSizeType);
      },
    );
    closePageSpy.mockImplementation(async (): Promise<void> => {
      now += 30;
    });

    const result: SyntheticMonitorWorkerResult =
      await SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop, ScreenSizeType.Mobile]),
      });

    expect(
      result.screenSizes.map(
        (
          screenSize: SyntheticMonitorWorkerResult["screenSizes"][number],
        ): number => {
          return screenSize.elapsedInMs;
        },
      ),
    ).toEqual([
      // Opened, ran, closed.
      100 + 2_000 + 30,
      // Opened and ran; closed with the browser. Whole milliseconds, up.
      Math.ceil(100 + 500.4),
    ]);
  });

  /*
   * The sandbox holds each screen size's screenshots to what one run kept;
   * the run holds all its sizes together to the same (#12309), so a worker
   * never holds more of them, encoded, than a worker did before.
   */
  describe("screenshots", () => {
    // One buffer, shared by every screenshot that is this large.
    const largest: Buffer = Buffer.alloc(MAX_SCREENSHOT_BYTES, 7);

    function screenshotsAt(
      screenshots: Partial<Record<ScreenSizeType, Record<string, Buffer>>>,
      logMessages: Partial<Record<ScreenSizeType, Array<string>>> = {},
    ): void {
      executeSpy.mockImplementation(
        async (
          options: WorkerControllerOptions,
        ): Promise<SandboxExecutionResult> => {
          const screenSizeType: ScreenSizeType =
            options.screenSizeType as ScreenSizeType;
          return {
            ...executionAt(screenSizeType),
            logMessages: logMessages[screenSizeType] || [
              `ran at ${screenSizeType}`,
            ],
            screenshots: screenshots[screenSizeType] || {},
          };
        },
      );
    }

    function namesKept(result: SyntheticMonitorWorkerResult): unknown {
      return result.screenSizes.map(
        (
          screenSize: SyntheticMonitorWorkerResult["screenSizes"][number],
        ): Array<string> => {
          return Object.keys(screenSize.execution?.screenshots || {});
        },
      );
    }

    test("keeps every screenshot while the run's screen sizes together stay within what one run kept", async () => {
      expect(MAX_RUN_SCREENSHOT_BYTES).toBe(5 * MAX_SCREENSHOT_BYTES);
      screenshotsAt({
        [ScreenSizeType.Desktop]: { d1: largest, d2: largest },
        [ScreenSizeType.Mobile]: { m1: largest, m2: largest },
        [ScreenSizeType.Tablet]: { t1: largest },
      });

      const result: SyntheticMonitorWorkerResult =
        await SyntheticMonitorWorkerRun.execute({
          config: configFor([
            ScreenSizeType.Desktop,
            ScreenSizeType.Mobile,
            ScreenSizeType.Tablet,
          ]),
        });

      expect(namesKept(result)).toEqual([["d1", "d2"], ["m1", "m2"], ["t1"]]);
      expect(result.screenSizes[2]?.execution?.screenshots["t1"]).toBe(
        largest.toString("base64"),
      );
      expect(
        result.screenSizes.map(
          (
            screenSize: SyntheticMonitorWorkerResult["screenSizes"][number],
          ): Array<string> | undefined => {
            return screenSize.execution?.logMessages;
          },
        ),
      ).toEqual([["ran at Desktop"], ["ran at Mobile"], ["ran at Tablet"]]);
      expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
    });

    test("leaves out a screenshot past that, says so in its screen size's log, and still keeps a later one that fits", async () => {
      const half: Buffer = largest.subarray(0, MAX_SCREENSHOT_BYTES / 2);
      screenshotsAt({
        [ScreenSizeType.Desktop]: {
          d1: largest,
          d2: largest,
          d3: largest,
          d4: largest,
          d5: half,
        },
        [ScreenSizeType.Mobile]: {
          "full page": largest,
          header: Buffer.from("a small screenshot"),
        },
        [ScreenSizeType.Tablet]: { footer: half },
      });

      const result: SyntheticMonitorWorkerResult =
        await SyntheticMonitorWorkerRun.execute({
          config: configFor([
            ScreenSizeType.Desktop,
            ScreenSizeType.Mobile,
            ScreenSizeType.Tablet,
          ]),
        });

      expect(namesKept(result)).toEqual([
        ["d1", "d2", "d3", "d4", "d5"],
        ["header"],
        [],
      ]);
      expect(result.screenSizes[0]?.execution?.logMessages).toEqual([
        "ran at Desktop",
      ]);
      expect(result.screenSizes[1]?.execution?.logMessages).toEqual([
        "ran at Mobile",
        'Screenshot(s) not kept: "full page". This check\'s screenshots in this browser already reached the 50 MB the probe keeps.',
      ]);
      expect(result.screenSizes[2]?.execution?.logMessages).toEqual([
        "ran at Tablet",
        'Screenshot(s) not kept: "footer". This check\'s screenshots in this browser already reached the 50 MB the probe keeps.',
      ]);
      // The rest of each screen size's answer is untouched.
      expect(result.screenSizes[1]?.execution?.returnValue).toEqual({
        data: "Mobile",
      });
      expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
    });

    test("adds no note to a log that has no room for one, so the answer stays one the supervisor accepts", async () => {
      const fullByCount: Array<string> = Array.from(
        { length: MAX_SANDBOX_LOG_MESSAGES },
        (): string => {
          return "x";
        },
      );
      const fullByBytes: Array<string> = [
        "y".repeat(MAX_SANDBOX_LOG_BYTES - 50),
      ];
      screenshotsAt(
        {
          [ScreenSizeType.Desktop]: {
            d1: largest,
            d2: largest,
            d3: largest,
            d4: largest,
            d5: largest,
          },
          [ScreenSizeType.Mobile]: { late: Buffer.from("one byte too many") },
          [ScreenSizeType.Tablet]: { later: Buffer.from("and another") },
        },
        {
          [ScreenSizeType.Mobile]: fullByCount,
          [ScreenSizeType.Tablet]: fullByBytes,
        },
      );

      const result: SyntheticMonitorWorkerResult =
        await SyntheticMonitorWorkerRun.execute({
          config: configFor([
            ScreenSizeType.Desktop,
            ScreenSizeType.Mobile,
            ScreenSizeType.Tablet,
          ]),
        });

      expect(namesKept(result)).toEqual([
        ["d1", "d2", "d3", "d4", "d5"],
        [],
        [],
      ]);
      expect(result.screenSizes[1]?.execution?.logMessages).toEqual(
        fullByCount,
      );
      expect(result.screenSizes[2]?.execution?.logMessages).toEqual(
        fullByBytes,
      );
      expect(isSyntheticMonitorWorkerResult(result)).toBe(true);
    });

    test("counts only what a run keeps: a screen size that failed keeps nothing", async () => {
      executeSpy.mockImplementation(
        async (
          options: WorkerControllerOptions,
        ): Promise<SandboxExecutionResult> => {
          if (options.screenSizeType === ScreenSizeType.Desktop) {
            throw new Error("Target page, context or browser has been closed");
          }
          return {
            ...executionAt(options.screenSizeType),
            screenshots: {
              s1: largest,
              s2: largest,
              s3: largest,
              s4: largest,
              s5: largest,
            },
          };
        },
      );

      const result: SyntheticMonitorWorkerResult =
        await SyntheticMonitorWorkerRun.execute({
          config: configFor([ScreenSizeType.Desktop, ScreenSizeType.Mobile]),
        });

      expect(result.screenSizes[0]?.failure?.message).toBe(
        "Target page, context or browser has been closed",
      );
      expect(namesKept(result)).toEqual([[], ["s1", "s2", "s3", "s4", "s5"]]);
    });
  });

  test("fails the whole run when the browser does not start", async () => {
    startSpy.mockRejectedValueOnce(
      new SyntheticRuntimeFault({
        message:
          "Synthetic monitor could not start on this probe: the Chromium browser did not start. The monitored page was never opened, so this does not reflect the health of the monitored site.",
      }),
    );

    await expect(
      SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop, ScreenSizeType.Mobile]),
      }),
    ).rejects.toThrow("could not start on this probe");
    expect(openPageSpy).not.toHaveBeenCalled();
    expect(executeSpy).not.toHaveBeenCalled();
  });

  test("checks its run directory before it launches anything", async () => {
    delete process.env["HOME"];

    await expect(
      SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop]),
      }),
    ).rejects.toThrow("Synthetic worker run directory is unavailable.");

    process.env["HOME"] = runDirectory;
    jest.spyOn(os, "tmpdir").mockReturnValue(path.join(runDirectory, "other"));

    await expect(
      SyntheticMonitorWorkerRun.execute({
        config: configFor([ScreenSizeType.Desktop]),
      }),
    ).rejects.toThrow(
      "Synthetic worker temporary directory is not its run directory.",
    );
    expect(startSpy).not.toHaveBeenCalled();
  });
});
