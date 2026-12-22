import os from "os";
import path from "path";
import { performance } from "perf_hooks";
import { Browser } from "playwright";
import WorkerController from "./WorkerController";
import SyntheticBrowser, {
  SyntheticBrowserPage,
  SyntheticBrowserSession,
} from "./SyntheticBrowser";
import {
  MAX_RUN_SCREENSHOT_BYTES,
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerExecution,
  SyntheticMonitorWorkerResult,
  SyntheticMonitorWorkerScreenSize,
  SyntheticMonitorWorkerScreenSizeResult,
} from "./SyntheticMonitorWorkerTypes";
import {
  MAX_SANDBOX_LOG_BYTES,
  MAX_SANDBOX_LOG_MESSAGES,
  SandboxExecutionResult,
} from "./RpcProtocol";
import { describeWorkerFailure } from "./WorkerProtocol";

/*
 * ONE CHECK'S RUN IN ONE BROWSER, AT EVERY SCREEN SIZE IT NAMES (#12309).
 *
 * A check used to fork a worker, start an egress proxy and launch a browser
 * for each browser and screen size it named, one after another: a monitor
 * set to three screen sizes launched three browsers a check, and held its
 * synthetic slot for every one of those launches. The worker now launches
 * the browser once and runs the script at each screen size in turn, each in
 * an ephemeral browser context of its own - its own viewport, cookies,
 * storage and cache - so what one size's run leaves behind never reaches
 * the next. What isolates a check from others is unchanged: the check's
 * worker process, its run directory and memory limits, and its egress
 * proxy, whose policy is the probe's, not the screen size's.
 *
 * Each screen size reports on its own, as it did with a run of its own: its
 * script's result, or why the script did not run there. A screen size that
 * fails does not stop the others; the supervisor retries the ones that
 * failed. Only a failure of the whole run - the browser not launching, the
 * worker dying - fails them all.
 */

/*
 * What the run may still keep of its screenshots, and how many of its screen
 * sizes are still to run (#12310).
 */
interface ScreenshotBudget {
  bytesLeft: number;
  screenSizesLeft: number;
}

/*
 * The screenshots a screen size keeps, out of `share` bytes: the latest that
 * fit, so a run that fails keeps the screenshots nearest its failure. A
 * screenshot too large for what is left is passed over, and an earlier one
 * that fits may still be kept. In the order the script took them.
 */
export function selectScreenshotsToKeep(data: {
  screenshots: Record<string, Buffer>;
  share: number;
}): { kept: Array<string>; notKept: Array<string>; keptBytes: number } {
  const names: Array<string> = Object.keys(data.screenshots);
  const keep: Set<string> = new Set<string>();
  let keptBytes: number = 0;

  for (let index: number = names.length - 1; index >= 0; index--) {
    const name: string = names[index]!;
    const bytes: number = data.screenshots[name]!.byteLength;

    if (keptBytes + bytes <= data.share) {
      keep.add(name);
      keptBytes += bytes;
    }
  }

  return {
    kept: names.filter((name: string): boolean => {
      return keep.has(name);
    }),
    notKept: names.filter((name: string): boolean => {
      return !keep.has(name);
    }),
    keptBytes,
  };
}

/*
 * The note a screen size's log gets when it kept fewer screenshots than its
 * script took.
 */
export function describeScreenshotsNotKept(data: {
  notKept: Array<string>;
  share: number;
}): string {
  const names: string = data.notKept
    .map((name: string): string => {
      return JSON.stringify(name);
    })
    .join(", ");

  if (data.share < 1) {
    return `Screenshot(s) not kept: ${names}. The check had no screenshot budget left for this browser and screen size (PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK).`;
  }

  return `Screenshot(s) not kept: ${names}. This browser and screen size's share of the check's screenshot budget (PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK) was ${formatMiB(data.share)}, and the latest screenshots that fit in it were kept.`;
}

// 1398101 -> "1.33 MiB".
function formatMiB(bytes: number): string {
  return `${Number((bytes / (1024 * 1024)).toFixed(2))} MiB`;
}

export interface SyntheticMonitorWorkerRunOptions {
  config: SyntheticMonitorWorkerConfig;
  /*
   * As soon as the browser exists, and once its egress proxy and the browser
   * are both up: the worker closes them on every path.
   */
  onLaunched?: ((browser: Browser) => void) | undefined;
  onStarted?: ((session: SyntheticBrowserSession) => void) | undefined;
}

export default class SyntheticMonitorWorkerRun {
  public static async execute(
    options: SyntheticMonitorWorkerRunOptions,
  ): Promise<SyntheticMonitorWorkerResult> {
    const config: SyntheticMonitorWorkerConfig = options.config;
    this.assertRunDirectory();

    const session: SyntheticBrowserSession = await SyntheticBrowser.start({
      config,
      onLaunched: options.onLaunched,
    });
    options.onStarted?.(session);

    const screenSizes: Array<SyntheticMonitorWorkerScreenSizeResult> = [];
    const screenshotBudget: ScreenshotBudget = {
      bytesLeft: config.maxScreenshotBytes ?? MAX_RUN_SCREENSHOT_BYTES,
      screenSizesLeft: config.screenSizes.length,
    };

    for (const [index, screenSize] of config.screenSizes.entries()) {
      screenSizes.push(
        await this.executeScreenSize({
          config,
          session,
          screenSize,
          screenshotBudget,
          /*
           * The last screen size's context is closed with the browser,
           * after the worker has replied, as the one context of a run used
           * to be: the reply never waits on it.
           */
          closeContext: index < config.screenSizes.length - 1,
        }),
      );
    }

    return { screenSizes };
  }

  private static assertRunDirectory(): void {
    const runDirectory: string | undefined = process.env["HOME"];
    if (!runDirectory || !path.isAbsolute(runDirectory)) {
      throw new Error("Synthetic worker run directory is unavailable.");
    }
    /*
     * Playwright creates the browser's temporary profile and artifacts under
     * os.tmpdir(). The disk watchdog and the cleanup only see the run
     * directory, so everything the browser writes is accounted for only while
     * the two are the same directory -- which ProcessRunner arranges, and which
     * is checked here rather than assumed.
     */
    if (path.resolve(os.tmpdir()) !== path.resolve(runDirectory)) {
      throw new Error(
        "Synthetic worker temporary directory is not its run directory.",
      );
    }
  }

  private static async executeScreenSize(data: {
    config: SyntheticMonitorWorkerConfig;
    session: SyntheticBrowserSession;
    screenSize: SyntheticMonitorWorkerScreenSize;
    screenshotBudget: ScreenshotBudget;
    closeContext: boolean;
  }): Promise<SyntheticMonitorWorkerScreenSizeResult> {
    const startedAt: number = performance.now();
    let opened: SyntheticBrowserPage | null = null;
    let outcome: Pick<
      SyntheticMonitorWorkerScreenSizeResult,
      "execution" | "failure"
    >;

    /*
     * The browser's requests the egress proxy refused are reported with the
     * screen size whose page sent them, as each size's own egress proxy used
     * to report them: the sizes run one after another, and a closed context
     * sends nothing.
     */
    data.session.egress.resetBrowserRefusals();

    try {
      opened = await SyntheticBrowser.openPage({
        browser: data.session.browser,
        browserType: data.config.browserType,
        viewport: data.screenSize.viewport,
      });

      /*
       * The script's axios goes out through the same egress proxy as the
       * browser, so one policy - the probe's, from config.egressPolicy -
       * holds every request the check can make.
       */
      let issuedTotpCodes: Array<string> = [];
      const execution: SandboxExecutionResult = await WorkerController.execute({
        browserContext: opened.browserContext,
        page: opened.page,
        code: data.config.code,
        browserType: data.config.browserType,
        screenSizeType: data.screenSize.screenSizeType,
        args: data.config.args,
        timeoutInMs: data.config.timeoutInMs,
        totpSecrets: data.config.totpSecrets,
        onTotpCodesIssued: (codes: Array<string>): void => {
          issuedTotpCodes = codes;
        },
        egress: data.session.egress,
      });

      outcome = {
        execution: this.toWorkerExecution({
          execution,
          issuedTotpCodes,
          screenshotBudget: data.screenshotBudget,
        }),
      };
    } catch (error: unknown) {
      outcome = { failure: describeWorkerFailure(error) };
    }

    /*
     * A screen size that kept less than its share, or that did not run,
     * leaves the rest to the sizes after it.
     */
    data.screenshotBudget.screenSizesLeft -= 1;

    if (opened && data.closeContext) {
      await SyntheticBrowser.closePage({
        browserContext: opened.browserContext,
      });
    }

    return {
      screenSizeType: data.screenSize.screenSizeType,
      elapsedInMs: Math.ceil(performance.now() - startedAt),
      ...outcome,
    };
  }

  private static toWorkerExecution(data: {
    execution: SandboxExecutionResult;
    issuedTotpCodes?: Array<string> | undefined;
    screenshotBudget: ScreenshotBudget;
  }): SyntheticMonitorWorkerExecution {
    const execution: SandboxExecutionResult = data.execution;
    const screenshots: Record<string, string> = {};
    /*
     * This screen size's share: an equal part of what the run may still
     * keep, among the sizes still to run, itself included.
     */
    const share: number = Math.floor(
      data.screenshotBudget.bytesLeft /
        Math.max(1, data.screenshotBudget.screenSizesLeft),
    );
    const selection: {
      kept: Array<string>;
      notKept: Array<string>;
      keptBytes: number;
    } = selectScreenshotsToKeep({
      screenshots: execution.screenshots,
      share,
    });

    data.screenshotBudget.bytesLeft -= selection.keptBytes;

    /*
     * Encoded as soon as the screen size is done, so the run holds each
     * screenshot once, in the form it replies with.
     */
    for (const name of selection.kept) {
      screenshots[name] = execution.screenshots[name]!.toString("base64");
    }

    const result: SyntheticMonitorWorkerExecution = {
      returnValue: execution.returnValue,
      logMessages: this.withScreenshotsNotKeptNote({
        logMessages: execution.logMessages,
        notKept: selection.notKept,
        share,
      }),
      capturedMetrics: execution.capturedMetrics,
      screenshots,
      scriptError: execution.scriptError,
    };

    if (execution.totpWaitInMs !== undefined) {
      result.totpWaitInMs = execution.totpWaitInMs;
    }

    if (data.issuedTotpCodes && data.issuedTotpCodes.length > 0) {
      result.issuedTotpCodes = data.issuedTotpCodes;
    }

    return result;
  }

  /*
   * Says which screenshots were not kept, in the screen size's own log,
   * where the script's log still has room for one more message.
   */
  private static withScreenshotsNotKeptNote(data: {
    logMessages: Array<string>;
    notKept: Array<string>;
    share: number;
  }): Array<string> {
    if (data.notKept.length === 0) {
      return data.logMessages;
    }

    const note: string = describeScreenshotsNotKept({
      notKept: data.notKept,
      share: data.share,
    });
    const logBytes: number = data.logMessages.reduce(
      (total: number, message: string): number => {
        return total + Buffer.byteLength(message, "utf8");
      },
      0,
    );

    if (
      data.logMessages.length >= MAX_SANDBOX_LOG_MESSAGES ||
      logBytes + Buffer.byteLength(note, "utf8") > MAX_SANDBOX_LOG_BYTES
    ) {
      return data.logMessages;
    }

    return [...data.logMessages, note];
  }
}
