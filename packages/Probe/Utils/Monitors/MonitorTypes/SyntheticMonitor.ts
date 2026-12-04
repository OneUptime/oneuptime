import {
  PROBE_ALLOW_PRIVATE_NETWORK_MONITORS,
  PROBE_PRIVATE_NETWORK_HINT,
  PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
  PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES,
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
  PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
  PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK,
  PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
  NO_PROXY,
} from "../../../Config";
import ProxyConfig from "../../ProxyConfig";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  CustomCodeMonitorResult,
  RetryAttempt,
} from "Common/Types/Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import ScreenSizeType from "Common/Types/Monitor/SyntheticMonitors/ScreenSizeType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import { TotpSecrets, readTotpSecrets } from "Common/Utils/Totp/TotpParameters";
import logger, { EXTERNAL_FAULT } from "Common/Server/Utils/Logger";
import LocalFile from "Common/Server/Utils/LocalFile";
import os from "os";
import path from "path";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
} from "../SyntheticRuntime/Limits";
import ProcessRunner, {
  SyntheticProcessRunnerError,
  createWorkerFailureError,
} from "../SyntheticRuntime/ProcessRunner";
import { isSyntheticRuntimeFault } from "../SyntheticRuntime/SyntheticRuntimeFault";
import { SYNTHETIC_RUNTIME_CONTROLLER_HOST } from "../SyntheticRuntime/ControllerOrigin";
import CheckScreenshotBudget from "../SyntheticRuntime/CheckScreenshotBudget";
import {
  MAX_SCREEN_SIZES_PER_WORKER,
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerProxy,
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSizeResult,
  getRunScreenshotBytes,
  getScreenshotBytes,
  isSyntheticMonitorWorkerResult,
} from "../SyntheticRuntime/SyntheticMonitorWorkerTypes";

/*
 * A failure of the probe's own runtime is not the tenant's failure, so it is
 * retried whatever the tenant set Retry Count On Error to -- that setting is
 * about their script, and they should not have to raise it to absorb our
 * browser failing to start. One extra attempt is enough: the stall this
 * covers is transient by nature (a saturated probe, a wedged page), and the
 * retry runs a whole fresh worker process and browser, so it is not free.
 */
const SYNTHETIC_RUNTIME_FAULT_RETRY_ATTEMPTS: number = 1;
const SYNTHETIC_RUNTIME_FAULT_RETRY_DELAY_IN_MS: number = 2000;
const RETRY_DELAY_IN_MS: number = 1000;

interface SyntheticMonitorAttempt {
  response: SyntheticMonitorResponse;
  /*
   * True when the check never got as far as the tenant's script: the browser,
   * the controller page, or the sandbox failed to start.
   */
  isRuntimeFault: boolean;
  // The bytes of the attempt's screenshots (#12310).
  screenshotBytes: number;
}

// One screen size's attempts in one browser, until it passes or stops retrying.
interface ScreenSizeAttempts {
  screenSizeType: ScreenSizeType;
  attemptHistory: Array<RetryAttempt>;
  response?: SyntheticMonitorResponse | undefined;
}

export interface SyntheticMonitorOptions {
  monitorId?: ObjectID | undefined;
  screenSizeTypes?: Array<ScreenSizeType> | undefined;
  browserTypes?: Array<BrowserType> | undefined;
  script: string;
  retryCountOnError?: number | undefined;
  /*
   * The one-time code (TOTP) secrets the script references (issue #9703).
   * Each run - every browser, screen size and retry - makes its own codes
   * when it starts, and when its script asks with oneuptime.getTotpCode.
   */
  totpSecrets?: TotpSecrets | undefined;
}

export default class SyntheticMonitor {
  private static readonly processRunner: ProcessRunner = new ProcessRunner({
    workerEntryPath: path.join(
      __dirname,
      "../SyntheticRuntime",
      `SyntheticMonitorWorker${path.extname(__filename)}`,
    ),
    concurrencyLimit: PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY,
    maxDiskBytes: PROBE_SYNTHETIC_MONITOR_MAX_DISK_BYTES,
    maxProcessTreeRssBytes: PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES,
    workingDirectory: path.resolve(__dirname, "../../.."),
  });

  /*
   * Every browser the monitor names runs the script at every screen size it
   * names, browser by browser. A browser runs all of them in one worker, one
   * launch of the browser and one egress proxy (#12309), each screen size in
   * a browser context of its own; the responses still come one per browser
   * and screen size, in the order they always came.
   */
  public static async execute(
    options: SyntheticMonitorOptions,
  ): Promise<Array<SyntheticMonitorResponse> | null> {
    const results: Array<SyntheticMonitorResponse> = [];
    const screenSizeTypes: Array<ScreenSizeType> =
      options.screenSizeTypes || [];
    const browserTypes: Array<BrowserType> = options.browserTypes || [];
    // Every browser and screen size of the check shares one budget (#12310).
    const screenshotBudget: CheckScreenshotBudget = new CheckScreenshotBudget({
      bytes: PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK,
      combinations: browserTypes.length * screenSizeTypes.length,
    });

    for (const browserType of browserTypes) {
      if (screenSizeTypes.length === 0) {
        continue;
      }

      logger.debug(
        `Running Synthetic Monitor: ${options?.monitorId?.toString()}, Screen Sizes: ${screenSizeTypes.join(", ")}, Browser: ${browserType}`,
      );

      const responses: Array<SyntheticMonitorResponse> =
        await this.executeWithRetry({
          script: options.script,
          browserType: browserType,
          screenSizeTypes: screenSizeTypes,
          retryCountOnError: options.retryCountOnError || 0,
          totpSecrets: options.totpSecrets,
          screenshotBudget,
        });

      for (const [index, response] of responses.entries()) {
        response.browserType = browserType;
        response.screenSizeType = screenSizeTypes[index]!;
        results.push(response);
      }
    }

    return results;
  }

  /*
   * Runs the script at every screen size, then again at each one whose
   * script failed, for as long as that screen size's retries last. Each
   * screen size keeps its own count and history, as it did with a worker of
   * its own: a retry runs the screen sizes that failed and no other.
   */
  private static async executeWithRetry(options: {
    script: string;
    browserType: BrowserType;
    screenSizeTypes: Array<ScreenSizeType>;
    retryCountOnError: number;
    totpSecrets?: TotpSecrets | undefined;
    screenshotBudget: CheckScreenshotBudget;
  }): Promise<Array<SyntheticMonitorResponse>> {
    const screenSizes: Array<ScreenSizeAttempts> = options.screenSizeTypes.map(
      (screenSizeType: ScreenSizeType): ScreenSizeAttempts => {
        return { screenSizeType, attemptHistory: [] };
      },
    );
    let pending: Array<ScreenSizeAttempts> = screenSizes;

    while (pending.length > 0) {
      const attempts: Array<SyntheticMonitorAttempt> =
        await this.executeByBrowserAndScreenSizes({
          script: options.script,
          browserType: options.browserType,
          screenSizeTypes: pending.map(
            (screenSize: ScreenSizeAttempts): ScreenSizeType => {
              return screenSize.screenSizeType;
            },
          ),
          totpSecrets: options.totpSecrets,
          screenshotBudget: options.screenshotBudget,
        });
      const retrying: Array<ScreenSizeAttempts> = [];
      let retryDelayInMs: number = 0;

      for (const [index, screenSize] of pending.entries()) {
        const attempt: SyntheticMonitorAttempt = attempts[index]!;
        const result: SyntheticMonitorResponse = attempt.response;
        const currentRetry: number = screenSize.attemptHistory.length;

        /*
         * Two different budgets, and the larger wins: what the tenant asked
         * for when THEIR script fails, and our own floor when the probe's
         * runtime is what failed. Without the second one, the
         * customer-visible failure this whole path exists to prevent -- a
         * transient bootstrap stall reported as their script erroring --
         * reaches them on the very first attempt, because Retry Count On
         * Error defaults to zero.
         */
        const maxRetries: number = attempt.isRuntimeFault
          ? Math.max(
              options.retryCountOnError,
              SYNTHETIC_RUNTIME_FAULT_RETRY_ATTEMPTS,
            )
          : options.retryCountOnError;

        screenSize.attemptHistory.push({
          attemptNumber: currentRetry + 1,
          scriptError: result.scriptError,
          executionTimeInMS: result.executionTimeInMS,
        });

        // If there's an error and we haven't exceeded retry count, retry
        if (result.scriptError && currentRetry < maxRetries) {
          /*
           * A runtime fault's message is OneUptime's own. A script's error is
           * the script's - Playwright quotes the URL a page failed to load, a
           * monitor secret in it - and is reported with the check, where the
           * server hides the monitor's secrets (#10825): never logged here.
           */
          logger.debug(
            attempt.isRuntimeFault
              ? `Synthetic Monitor runtime fault, retrying (${currentRetry + 1}/${maxRetries}): ${result.scriptError}`
              : `Synthetic Monitor script error, retrying (${currentRetry + 1}/${maxRetries}).`,
          );

          retrying.push(screenSize);
          // Only the attempt the check reports keeps its screenshots.
          options.screenshotBudget.giveBack(attempt.screenshotBytes);
          retryDelayInMs = Math.max(
            retryDelayInMs,
            attempt.isRuntimeFault
              ? SYNTHETIC_RUNTIME_FAULT_RETRY_DELAY_IN_MS
              : RETRY_DELAY_IN_MS,
          );
          continue;
        }

        screenSize.response = result;
      }

      if (retrying.length > 0) {
        // Wait a bit before retrying
        await new Promise((resolve: (value: void) => void) => {
          setTimeout(resolve, retryDelayInMs);
        });
      }

      pending = retrying;
    }

    return screenSizes.map(
      (screenSize: ScreenSizeAttempts): SyntheticMonitorResponse => {
        const response: SyntheticMonitorResponse = screenSize.response!;
        response.totalAttempts = screenSize.attemptHistory.length;
        /*
         * Per-attempt history is only useful when more than one attempt
         * occurred. Skip populating it for clean single-attempt runs to keep
         * the log payload small.
         */
        if (screenSize.attemptHistory.length > 1) {
          response.retryAttempts = screenSize.attemptHistory;
        }
        return response;
      },
    );
  }

  /*
   * One attempt at each screen size, in as few workers as hold them all.
   * Each run is given its share of the check's screenshot budget, and what
   * it kept is the check's from then on.
   */
  private static async executeByBrowserAndScreenSizes(options: {
    script: string;
    browserType: BrowserType;
    screenSizeTypes: Array<ScreenSizeType>;
    totpSecrets?: TotpSecrets | undefined;
    screenshotBudget: CheckScreenshotBudget;
  }): Promise<Array<SyntheticMonitorAttempt>> {
    const attempts: Array<SyntheticMonitorAttempt> = [];

    for (
      let start: number = 0;
      start < options.screenSizeTypes.length;
      start += MAX_SCREEN_SIZES_PER_WORKER
    ) {
      const screenSizeTypes: Array<ScreenSizeType> =
        options.screenSizeTypes.slice(
          start,
          start + MAX_SCREEN_SIZES_PER_WORKER,
        );
      const runAttempts: Array<SyntheticMonitorAttempt> =
        await this.executeInWorker({
          script: options.script,
          browserType: options.browserType,
          screenSizeTypes,
          totpSecrets: options.totpSecrets,
          maxScreenshotBytes: options.screenshotBudget.getAllowance(
            screenSizeTypes.length,
          ),
        });

      options.screenshotBudget.take({
        bytes: runAttempts.reduce(
          (total: number, attempt: SyntheticMonitorAttempt): number => {
            return total + attempt.screenshotBytes;
          },
          0,
        ),
        combinations: screenSizeTypes.length,
      });
      attempts.push(...runAttempts);
    }

    return attempts;
  }

  private static async executeInWorker(options: {
    script: string;
    browserType: BrowserType;
    screenSizeTypes: Array<ScreenSizeType>;
    totpSecrets?: TotpSecrets | undefined;
    // What the run may keep of its screenshots, at all its screen sizes.
    maxScreenshotBytes: number;
  }): Promise<Array<SyntheticMonitorAttempt>> {
    /*
     * Started before the try so a failed run is timed too. A runtime fault
     * used to report 0 ms, which made a bootstrap that stalled for a minute and
     * a browser that failed instantly look identical in the monitor log.
     */
    const startTime: [number, number] = process.hrtime();
    let result: SyntheticMonitorWorkerResult;

    try {
      const workerConfig: SyntheticMonitorWorkerConfig = {
        code: options.script,
        browserType: options.browserType,
        screenSizes: options.screenSizeTypes.map(
          (screenSizeType: ScreenSizeType) => {
            return {
              screenSizeType,
              viewport: this.getViewportHeightAndWidth({ screenSizeType }),
            };
          },
        ),
        executablePath:
          options.browserType === BrowserType.Chromium
            ? await this.getChromeExecutablePath()
            : await this.getFirefoxExecutablePath(),
        timeoutInMs: PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
        chromiumSandboxEnabled:
          PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
        proxy: this.getBrowserProxy(),
        /*
         * Where the check's browser and its script's axios may send requests:
         * this probe's policy for every monitor whose target a project member
         * chooses (GHSA-9rx7-vwfj-whp7). Loopback, link-local and the cloud
         * metadata endpoint never; private addresses only where the operator
         * turned PROBE_ALLOW_PRIVATE_NETWORK_MONITORS on, and never on a
         * global probe of a BILLING_ENABLED instance. The worker cannot read
         * this process's environment, so it is handed the answer.
         */
        egressPolicy: {
          allowPrivateNetworkAddresses: PROBE_ALLOW_PRIVATE_NETWORK_MONITORS,
          privateNetworkHint: PROBE_PRIVATE_NETWORK_HINT,
        },
        args: {},
        maxScreenshotBytes: options.maxScreenshotBytes,
      };

      // Only a script that references one-time code secrets is handed any.
      const totpSecrets: TotpSecrets = readTotpSecrets(options.totpSecrets);

      if (Object.keys(totpSecrets).length > 0) {
        workerConfig.totpSecrets = totpSecrets;
      }

      const processResult: { result: SyntheticMonitorWorkerResult } =
        await this.processRunner.run<
          SyntheticMonitorWorkerConfig,
          SyntheticMonitorWorkerResult
        >({
          payload: workerConfig,
          timeoutInMs: this.getWorkerTimeoutInMs(
            options.screenSizeTypes.length,
          ),
          queueTimeoutInMs: SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
          validateResult: isSyntheticMonitorWorkerResult,
        });
      result = processResult.result;

      if (!this.answersFor(result, options.screenSizeTypes)) {
        throw new Error(
          "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
        );
      }

      if (
        getRunScreenshotBytes(result.screenSizes) > options.maxScreenshotBytes
      ) {
        throw new Error(
          "Synthetic worker kept more screenshot bytes than its share of the check's screenshot budget.",
        );
      }
    } catch (err: unknown) {
      return this.toFailedAttempts({
        error: err,
        executionTimeInMS: this.getElapsedTimeInMs(startTime),
        browserType: options.browserType,
        screenSizeTypes: options.screenSizeTypes,
      });
    }

    const runTimeInMs: number = this.getElapsedTimeInMs(startTime);
    const workerTimeInMs: number = result.screenSizes.reduce(
      (total: number, screenSize: SyntheticMonitorWorkerScreenSizeResult) => {
        return total + screenSize.elapsedInMs;
      },
      0,
    );

    return result.screenSizes.map(
      (
        screenSizeResult: SyntheticMonitorWorkerScreenSizeResult,
      ): SyntheticMonitorAttempt => {
        /*
         * The run's time less what the worker spent at its other screen
         * sizes: the time a run of this screen size's own would have taken,
         * the worker and the browser starting included, as before #12309.
         */
        const executionTimeInMS: number = Math.max(
          0,
          runTimeInMs - (workerTimeInMs - screenSizeResult.elapsedInMs),
        );

        if (screenSizeResult.failure) {
          return this.toFailedAttempts({
            error: createWorkerFailureError({
              failure: screenSizeResult.failure,
            }),
            executionTimeInMS,
            browserType: options.browserType,
            screenSizeTypes: [screenSizeResult.screenSizeType],
          })[0]!;
        }

        // A screen size that did not fail ran (isSyntheticMonitorWorkerResult).
        return this.toAttempt({
          execution: screenSizeResult.execution!,
          executionTimeInMS,
          browserType: options.browserType,
          screenSizeType: screenSizeResult.screenSizeType,
        });
      },
    );
  }

  // Whether a worker answered for exactly the screen sizes it was given.
  private static answersFor(
    result: SyntheticMonitorWorkerResult,
    screenSizeTypes: Array<ScreenSizeType>,
  ): boolean {
    return (
      result.screenSizes.length === screenSizeTypes.length &&
      result.screenSizes.every(
        (
          screenSize: SyntheticMonitorWorkerScreenSizeResult,
          index: number,
        ): boolean => {
          return screenSize.screenSizeType === screenSizeTypes[index];
        },
      )
    );
  }

  /*
   * A worker gets, for each screen size it runs, what a worker running that
   * screen size alone got: the script's timeout and the allowance for
   * starting up. Never past what a Node.js timer can wait.
   */
  private static getWorkerTimeoutInMs(screenSizeCount: number): number {
    return Math.min(
      MAX_NODE_TIMER_DELAY_IN_MS,
      screenSizeCount *
        (PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS +
          SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS),
    );
  }

  private static toAttempt(data: {
    execution: SyntheticMonitorWorkerExecution;
    executionTimeInMS: number;
    browserType: BrowserType;
    screenSizeType: ScreenSizeType;
  }): SyntheticMonitorAttempt {
    const execution: SyntheticMonitorWorkerExecution = data.execution;
    const scriptResult: SyntheticMonitorResponse = {
      logMessages: execution.logMessages,
      capturedMetrics: execution.capturedMetrics || [],
      scriptError: undefined,
      result: undefined,
      screenshots: { ...execution.screenshots },
      /*
       * Time the run waited for a one-time code about to expire is
       * OneUptime's wait, not the monitored site's: it is left out.
       */
      executionTimeInMS: Math.max(
        0,
        data.executionTimeInMS - (execution.totpWaitInMs || 0),
      ),
      browserType: data.browserType,
      screenSizeType: data.screenSizeType,
    };

    if (scriptResult.capturedMetrics.length > 0) {
      logger.debug(
        `Synthetic Monitor - Captured ${scriptResult.capturedMetrics.length} custom metrics`,
      );
    }

    scriptResult.result = this.toJsonSafeResult(
      this.getReturnedData(execution.returnValue),
    );

    if (execution.scriptError) {
      /*
       * The worker sets scriptError in exactly one place: the tenant's
       * Playwright script threw, timed out, or returned more data than the
       * result cap allows. A worker or browser failure surfaces as a
       * failure instead (toFailedAttempts), which stays loud.
       *
       * The error itself is reported with the check, never logged here:
       * Playwright quotes the URL a page failed to load, and the server
       * filled the monitor's secrets into the script. The server hides
       * them in what the check reports (#10825); the probe cannot tell
       * which text was one.
       */
      logger.error(
        `Synthetic Monitor script failed (browser: ${data.browserType}, screen size: ${data.screenSizeType}). Its error is reported with the check.`,
        EXTERNAL_FAULT,
      );
      scriptResult.scriptError = execution.scriptError;
    }

    return {
      response: scriptResult,
      isRuntimeFault: false,
      screenshotBytes: getScreenshotBytes(execution.screenshots),
    };
  }

  /*
   * What each screen size reports when its run failed outside the tenant's
   * script: the whole worker, or this screen size's part of it. Logged once
   * for the screen sizes it failed together.
   */
  private static toFailedAttempts(data: {
    error: unknown;
    executionTimeInMS: number;
    browserType: BrowserType;
    screenSizeTypes: Array<ScreenSizeType>;
  }): Array<SyntheticMonitorAttempt> {
    const error: unknown = data.error;
    const isRuntimeFault: boolean = this.isRuntimeFault(error);
    let scriptError: string;

    if (isRuntimeFault) {
      /*
       * Ours, not theirs: no EXTERNAL_FAULT here, and the worker's diagnosis
       * is logged separately so the probe operator still gets the Playwright
       * detail that the tenant-facing message deliberately leaves out.
       */
      logger.error(
        `Synthetic Monitor runtime fault after ${data.executionTimeInMS} ms (browser: ${data.browserType}, ${this.describeScreenSizes(data.screenSizeTypes)}): ${(error as Error).message}`,
      );
      const detail: string | undefined = this.getRuntimeFaultDetail(error);
      if (detail) {
        logger.error(detail);
      }

      scriptError = (error as Error).message;
    } else {
      logger.error(error);
      scriptError = (error as Error)?.message || (error as Error).toString();
    }

    return data.screenSizeTypes.map(
      (screenSizeType: ScreenSizeType): SyntheticMonitorAttempt => {
        return {
          response: {
            logMessages: [],
            capturedMetrics: [],
            scriptError,
            result: undefined,
            screenshots: {},
            executionTimeInMS: data.executionTimeInMS,
            browserType: data.browserType,
            screenSizeType,
          },
          isRuntimeFault,
          screenshotBytes: 0,
        };
      },
    );
  }

  private static describeScreenSizes(
    screenSizeTypes: Array<ScreenSizeType>,
  ): string {
    return screenSizeTypes.length === 1
      ? `screen size: ${screenSizeTypes[0]}`
      : `screen sizes: ${screenSizeTypes.join(", ")}`;
  }

  /**
   * Did the check fail before the tenant's script ever ran?
   *
   * The fault is raised inside the worker process, so by the time it gets
   * here the Error object itself is gone -- the supervisor rebuilt it from
   * the IPC failure envelope, which carries the marker across (see
   * WorkerProtocol). Both shapes are accepted because a fault raised on this
   * side of the fork never crosses that boundary at all.
   */
  private static isRuntimeFault(error: unknown): boolean {
    if (isSyntheticRuntimeFault(error)) {
      return true;
    }

    return error instanceof SyntheticProcessRunnerError && Boolean(error.kind);
  }

  private static getElapsedTimeInMs(startTime: [number, number]): number {
    const elapsed: [number, number] = process.hrtime(startTime);
    return Math.ceil((elapsed[0] * 1000000000 + elapsed[1]) / 1000000);
  }

  private static getRuntimeFaultDetail(error: unknown): string | undefined {
    if (error instanceof SyntheticProcessRunnerError) {
      /*
       * The worker's diagnosis first -- the Playwright error and how far the
       * runtime got -- then the stack the fault was thrown from. The stack
       * alone names WorkerController and says nothing about the cause.
       */
      const parts: string[] = [error.internalDetail, error.remoteStack].filter(
        (part: string | undefined): part is string => {
          return Boolean(part);
        },
      );
      return parts.length > 0 ? parts.join("\n") : undefined;
    }
    if (isSyntheticRuntimeFault(error)) {
      return error.internalDetail;
    }
    return undefined;
  }

  private static getViewportHeightAndWidth(options: {
    screenSizeType: ScreenSizeType;
  }): {
    height: number;
    width: number;
  } {
    let viewPortHeight: number = 0;
    let viewPortWidth: number = 0;

    switch (options.screenSizeType) {
      case ScreenSizeType.Desktop:
        viewPortHeight = 1080;
        viewPortWidth = 1920;
        break;
      case ScreenSizeType.Mobile:
        viewPortHeight = 640;
        viewPortWidth = 360;
        break;
      case ScreenSizeType.Tablet:
        viewPortHeight = 768;
        viewPortWidth = 1024;
        break;
      default:
        viewPortHeight = 1080;
        viewPortWidth = 1920;
        break;
    }

    return { height: viewPortHeight, width: viewPortWidth };
  }

  private static getReturnedData(returnValue: unknown): unknown {
    if (
      returnValue === null ||
      typeof returnValue !== "object" ||
      Array.isArray(returnValue) ||
      !Object.prototype.hasOwnProperty.call(returnValue, "data")
    ) {
      return undefined;
    }

    return (returnValue as Record<string, unknown>)["data"];
  }

  /**
   * Coerce the script's returned data to plain JSON, matching what the legacy
   * runtime effectively delivered once the response was serialized to the
   * server: NaN/Infinity become null, undefined object properties and
   * functions are dropped, Dates become ISO strings, and prototypes are
   * discarded. Only genuinely unserializable values (e.g. circular references,
   * BigInt) drop the result — never a single bad leaf.
   */
  private static toJsonSafeResult(
    value: unknown,
  ): CustomCodeMonitorResult | undefined {
    if (value === undefined) {
      return undefined;
    }

    try {
      const json: string | undefined = JSON.stringify(value);
      if (json === undefined) {
        return undefined;
      }
      return JSON.parse(json) as CustomCodeMonitorResult;
    } catch (error: unknown) {
      logger.warn(
        `Synthetic Monitor - script return value is not JSON-serializable and was dropped: ${
          (error as Error)?.message || error
        }`,
      );
      return undefined;
    }
  }

  private static readonly BROWSER_PATH_CACHE_TTL_IN_MS: number = 60_000;
  private static cachedChromeExecutable: {
    browsersPath: string;
    executablePath: string;
    cachedAt: number;
  } | null = null;
  private static cachedFirefoxExecutable: {
    browsersPath: string;
    executablePath: string;
    cachedAt: number;
  } | null = null;

  public static clearBrowserExecutablePathCacheForTests(): void {
    this.cachedChromeExecutable = null;
    this.cachedFirefoxExecutable = null;
  }

  private static getPlaywrightBrowsersPath(): string {
    return (
      process.env["PLAYWRIGHT_BROWSERS_PATH"] ||
      `${os.homedir()}/.cache/ms-playwright`
    );
  }

  public static async getChromeExecutablePath(): Promise<string> {
    const browsersPath: string = this.getPlaywrightBrowsersPath();
    const now: number = Date.now();
    if (
      this.cachedChromeExecutable &&
      this.cachedChromeExecutable.browsersPath === browsersPath
    ) {
      if (
        now - this.cachedChromeExecutable.cachedAt <
        this.BROWSER_PATH_CACHE_TTL_IN_MS
      ) {
        return this.cachedChromeExecutable.executablePath;
      }
      if (
        await LocalFile.doesFileExist(
          this.cachedChromeExecutable.executablePath,
        )
      ) {
        this.cachedChromeExecutable.cachedAt = now;
        return this.cachedChromeExecutable.executablePath;
      }
      this.cachedChromeExecutable = null;
    }

    const doesDirectoryExist: boolean =
      await LocalFile.doesDirectoryExist(browsersPath);
    if (!doesDirectoryExist) {
      throw new BadDataException("Chrome executable path not found.");
    }

    // get list of files in the directory
    const directories: string[] =
      await LocalFile.getListOfDirectories(browsersPath);

    if (directories.length === 0) {
      throw new BadDataException("Chrome executable path not found.");
    }

    const chromeInstallationName: string | undefined = directories.find(
      (directory: string) => {
        return directory.includes("chromium");
      },
    );

    if (!chromeInstallationName) {
      throw new BadDataException("Chrome executable path not found.");
    }

    const chromeExecutableCandidates: Array<string> = [
      `${browsersPath}/${chromeInstallationName}/chrome-linux/chrome`,
      `${browsersPath}/${chromeInstallationName}/chrome-linux64/chrome`,
      `${browsersPath}/${chromeInstallationName}/chrome64/chrome`,
      `${browsersPath}/${chromeInstallationName}/chrome/chrome`,
    ];

    for (const executablePath of chromeExecutableCandidates) {
      if (await LocalFile.doesFileExist(executablePath)) {
        this.cachedChromeExecutable = {
          browsersPath,
          executablePath,
          cachedAt: now,
        };
        return executablePath;
      }
    }

    throw new BadDataException("Chrome executable path not found.");
  }

  public static async getFirefoxExecutablePath(): Promise<string> {
    const browsersPath: string = this.getPlaywrightBrowsersPath();
    const now: number = Date.now();
    if (
      this.cachedFirefoxExecutable &&
      this.cachedFirefoxExecutable.browsersPath === browsersPath
    ) {
      if (
        now - this.cachedFirefoxExecutable.cachedAt <
        this.BROWSER_PATH_CACHE_TTL_IN_MS
      ) {
        return this.cachedFirefoxExecutable.executablePath;
      }
      if (
        await LocalFile.doesFileExist(
          this.cachedFirefoxExecutable.executablePath,
        )
      ) {
        this.cachedFirefoxExecutable.cachedAt = now;
        return this.cachedFirefoxExecutable.executablePath;
      }
      this.cachedFirefoxExecutable = null;
    }

    const doesDirectoryExist: boolean =
      await LocalFile.doesDirectoryExist(browsersPath);
    if (!doesDirectoryExist) {
      throw new BadDataException("Firefox executable path not found.");
    }

    // get list of files in the directory
    const directories: string[] =
      await LocalFile.getListOfDirectories(browsersPath);

    if (directories.length === 0) {
      throw new BadDataException("Firefox executable path not found.");
    }

    const firefoxInstallationName: string | undefined = directories.find(
      (directory: string) => {
        return directory.includes("firefox");
      },
    );

    if (!firefoxInstallationName) {
      throw new BadDataException("Firefox executable path not found.");
    }

    const firefoxExecutableCandidates: Array<string> = [
      `${browsersPath}/${firefoxInstallationName}/firefox/firefox`,
      `${browsersPath}/${firefoxInstallationName}/firefox-linux64/firefox`,
      `${browsersPath}/${firefoxInstallationName}/firefox64/firefox`,
      `${browsersPath}/${firefoxInstallationName}/firefox-64/firefox`,
    ];

    for (const executablePath of firefoxExecutableCandidates) {
      if (await LocalFile.doesFileExist(executablePath)) {
        this.cachedFirefoxExecutable = {
          browsersPath,
          executablePath,
          cachedAt: now,
        };
        return executablePath;
      }
    }

    throw new BadDataException("Firefox executable path not found.");
  }

  private static getBrowserProxy(): SyntheticMonitorWorkerProxy | undefined {
    if (ProxyConfig.isProxyConfigured()) {
      const httpsProxyUrl: string | null = ProxyConfig.getHttpsProxyUrl();
      const httpProxyUrl: string | null = ProxyConfig.getHttpProxyUrl();

      // Prefer HTTPS proxy, fall back to HTTP proxy
      const proxyUrl: string | null = httpsProxyUrl || httpProxyUrl;

      if (proxyUrl) {
        const proxy: SyntheticMonitorWorkerProxy = {
          server: proxyUrl,
        };

        /*
         * The browser itself only ever talks to the check's egress proxy
         * (SyntheticEgressProxy), which goes through this proxy apart from the
         * hosts this list names, as NO_PROXY does for every other request.
         *
         * The sentinel controller origin is always on it, ahead of whatever
         * the operator configured. Interception fulfils that navigation before
         * the network stack is reached, so in practice no proxy sees it -- but
         * "in practice" is an ordering assumption inside the browser, and the
         * cost of not relying on it is one entry in a list. A corporate proxy
         * asked to reach a host that cannot resolve does not fail fast; it
         * hangs, and the runtime bootstrap is exactly where that is least
         * affordable.
         */
        proxy.bypass = [SYNTHETIC_RUNTIME_CONTROLLER_HOST, ...NO_PROXY].join(
          ",",
        );

        // Extract username and password if present in proxy URL
        try {
          const parsedUrl: globalThis.URL = new URL(proxyUrl);
          if (parsedUrl.username && parsedUrl.password) {
            proxy.username = parsedUrl.username;
            proxy.password = parsedUrl.password;
          }
        } catch (error) {
          logger.warn(`Failed to parse proxy URL for authentication: ${error}`);
        }

        logger.debug(
          `Synthetic Monitor using proxy: ${proxyUrl} (HTTPS: ${Boolean(httpsProxyUrl)}, HTTP: ${Boolean(httpProxyUrl)})`,
        );

        return proxy;
      }
    }
    return undefined;
  }
}
