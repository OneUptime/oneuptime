import { BrowserRunnerSettings } from "./BrowserRunnerSettings";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
  SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
} from "./SyntheticRuntime/Limits";
import ProcessRunner, {
  SyntheticProcessRunnerError,
  createWorkerFailureError,
} from "./SyntheticRuntime/ProcessRunner";
import { SYNTHETIC_RUNTIME_CONTROLLER_HOST } from "./SyntheticRuntime/ControllerOrigin";
import { isSyntheticRuntimeFault } from "./SyntheticRuntime/SyntheticRuntimeFault";
import {
  SyntheticMonitorWorkerConfig,
  SyntheticMonitorWorkerProxy,
  SyntheticMonitorWorkerResult,
  getRunScreenshotBytes,
  isSyntheticMonitorWorkerResult,
  isWorkerTotpSecrets,
} from "./SyntheticRuntime/SyntheticMonitorWorkerTypes";
import BrowserType from "./Types/BrowserType";
import ScreenSizeType from "./Types/ScreenSizeType";
import logger from "./Utils/Logger";
import { TotpSecrets } from "./Utils/TotpParameters";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * ONE SYNTHETIC CHECK, AS THE NODE PROBE RAN IT (#14006).
 *
 * The Rust probe asks for one browser at one screen size at a time, and this
 * runs it exactly where the Node probe ran it: a worker process of its own
 * (ProcessRunner, which gives it a user of its own when this process runs as
 * root), whose browser reaches the network only through the check's egress
 * proxy, and whose script runs in the browser, handed nothing of this process
 * (SyntheticMonitorWorker). The run's limits are the ones the Node probe
 * read: memory, disk, screenshots, and the Chromium sandbox.
 */

const SYNTHETIC_RUNTIME_FAULT_RETRY_DELAY_IN_MS: number = 2000;
const MAX_VIEWPORT_PIXELS: number = 10_000;

// What the Rust probe sends (BrowserRunnerJobRequest in rust/crates/ou-probe/src/monitors/synthetic.rs).
export interface BrowserRunRequest {
  script: string;
  browserType: BrowserType;
  screenSizeType: ScreenSizeType;
  viewportWidth: number;
  viewportHeight: number;
  timeoutMs: number;
  allowPrivateNetworks: boolean;
  privateNetworkHint?: string | undefined;
  /*
   * The screenshot bytes this run may keep: its share of what its check has
   * left (PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK on the
   * probe, which splits it among the check's runs as the Node probe did).
   * The runner's own setting when the probe names none.
   */
  maxScreenshotBytes?: number | undefined;
  /*
   * One-time code (TOTP) secrets the script may request via
   * `oneuptime.getTotpCode(name)`.
   */
  totpSecrets?: TotpSecrets | undefined;
}

// What it reads back (BrowserRunnerJobResponse).
export interface BrowserRunResponse {
  result?: unknown;
  scriptError?: string | undefined;
  logMessages: Array<string>;
  capturedMetrics: Array<unknown>;
  screenshots: Record<string, string>;
  executionTimeInMS: number;
  issuedTotpCodes?: Array<string> | undefined;
}

// The part of ProcessRunner a run uses, so a test can stand in for it.
export interface WorkerRunner {
  run(options: {
    payload: SyntheticMonitorWorkerConfig;
    timeoutInMs: number;
    queueTimeoutInMs?: number | undefined;
    validateResult?:
      | ((value: unknown) => value is SyntheticMonitorWorkerResult)
      | undefined;
  }): Promise<{ result: SyntheticMonitorWorkerResult }>;
}

const DEFAULT_PRIVATE_NETWORK_HINT: string =
  " Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it.";

// The probe allows it, and this runner is set not to.
const RUNNER_REFUSES_PRIVATE_NETWORKS_HINT: string =
  " The probe allows it, but its browser runner does not. On the browser runner, set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true, or remove it, and leave BILLING_ENABLED unset.";

function isWholeNumberIn(value: unknown, min: number, max: number): boolean {
  return (
    typeof value === "number" &&
    Number.isSafeInteger(value) &&
    value >= min &&
    value <= max
  );
}

/*
 * The request, when it is one: anything else is refused before a worker
 * starts, with what was wrong.
 */
export function parseBrowserRunRequest(
  body: unknown,
  maxScriptTimeoutInMs: number,
): BrowserRunRequest | string {
  if (!body || typeof body !== "object" || Array.isArray(body)) {
    return "The request must be a JSON object.";
  }

  const request: Record<string, unknown> = body as Record<string, unknown>;

  if (typeof request["script"] !== "string") {
    return "script must be a string.";
  }

  if (
    !Object.values(BrowserType).includes(request["browserType"] as BrowserType)
  ) {
    return `browserType must be one of ${Object.values(BrowserType).join(", ")}.`;
  }

  if (
    !Object.values(ScreenSizeType).includes(
      request["screenSizeType"] as ScreenSizeType,
    )
  ) {
    return `screenSizeType must be one of ${Object.values(ScreenSizeType).join(", ")}.`;
  }

  for (const name of ["viewportWidth", "viewportHeight"]) {
    if (!isWholeNumberIn(request[name], 1, MAX_VIEWPORT_PIXELS)) {
      return `${name} must be a whole number from 1 to ${MAX_VIEWPORT_PIXELS}.`;
    }
  }

  if (!isWholeNumberIn(request["timeoutMs"], 1, maxScriptTimeoutInMs)) {
    return `timeoutMs must be a whole number from 1 to ${maxScriptTimeoutInMs}.`;
  }

  if (typeof request["allowPrivateNetworks"] !== "boolean") {
    return "allowPrivateNetworks must be true or false.";
  }

  const hint: unknown = request["privateNetworkHint"];

  if (hint !== undefined && hint !== null && typeof hint !== "string") {
    return "privateNetworkHint must be a string.";
  }

  const maxScreenshotBytes: unknown = request["maxScreenshotBytes"];

  if (
    maxScreenshotBytes !== undefined &&
    maxScreenshotBytes !== null &&
    !isWholeNumberIn(
      maxScreenshotBytes,
      0,
      MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK,
    )
  ) {
    return `maxScreenshotBytes must be a whole number from 0 to ${MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK}.`;
  }

  const totpSecrets: unknown = request["totpSecrets"];
  let parsedTotpSecrets: TotpSecrets | undefined = undefined;

  if (totpSecrets !== undefined && totpSecrets !== null) {
    if (!isWorkerTotpSecrets(totpSecrets)) {
      return "totpSecrets must be a map of valid TOTP secret parameters.";
    }

    if (Object.keys(totpSecrets).length > 0) {
      parsedTotpSecrets = totpSecrets;
    }
  }

  return {
    script: request["script"] as string,
    browserType: request["browserType"] as BrowserType,
    screenSizeType: request["screenSizeType"] as ScreenSizeType,
    viewportWidth: request["viewportWidth"] as number,
    viewportHeight: request["viewportHeight"] as number,
    timeoutMs: request["timeoutMs"] as number,
    allowPrivateNetworks: request["allowPrivateNetworks"] as boolean,
    privateNetworkHint: typeof hint === "string" ? hint : undefined,
    maxScreenshotBytes:
      typeof maxScreenshotBytes === "number" ? maxScreenshotBytes : undefined,
    ...(parsedTotpSecrets ? { totpSecrets: parsedTotpSecrets } : {}),
  };
}

/*
 * Where Playwright installed the browser, as the Node probe looked for it
 * (SyntheticMonitor.getChromeExecutablePath and getFirefoxExecutablePath):
 * in an installation whose name has the browser's in it, at one of the
 * places Playwright has put its executable. Every such installation is tried,
 * in name order, so Chromium's headless shell, which the image does not have
 * and a developer's machine does, is passed over.
 */
export function findBrowserExecutable(
  browserType: BrowserType,
  browsersPath: string = process.env["PLAYWRIGHT_BROWSERS_PATH"] ||
    `${os.homedir()}/.cache/ms-playwright`,
): string {
  const isChromium: boolean = browserType === BrowserType.Chromium;
  const folders: Array<string> = isChromium
    ? ["chrome-linux", "chrome-linux64", "chrome64", "chrome"]
    : ["firefox", "firefox-linux64", "firefox64", "firefox-64"];
  const executable: string = isChromium ? "chrome" : "firefox";
  let installations: Array<string> = [];

  try {
    installations = fs
      .readdirSync(browsersPath, { withFileTypes: true })
      .filter((entry: fs.Dirent) => {
        return (
          entry.isDirectory() &&
          entry.name.includes(isChromium ? "chromium" : "firefox")
        );
      })
      .map((entry: fs.Dirent) => {
        return entry.name;
      })
      .sort();
  } catch {
    installations = [];
  }

  for (const installation of installations) {
    for (const folder of folders) {
      const candidate: string = path.join(
        browsersPath,
        installation,
        folder,
        executable,
      );

      if (fs.existsSync(candidate)) {
        return candidate;
      }
    }
  }

  throw new Error(
    `${isChromium ? "Chrome" : "Firefox"} executable path not found.`,
  );
}

/*
 * The proxy the check's egress proxy goes through, as the Node probe's
 * SyntheticMonitor.getBrowserProxy gave it: HTTPS_PROXY_URL, else
 * HTTP_PROXY_URL, bypassed for NO_PROXY's hosts and the runtime's own
 * controller origin.
 */
export function browserProxyFor(
  settings: Pick<
    BrowserRunnerSettings,
    "httpProxyUrl" | "httpsProxyUrl" | "noProxy"
  >,
): SyntheticMonitorWorkerProxy | undefined {
  const proxyUrl: string | null =
    settings.httpsProxyUrl || settings.httpProxyUrl;

  if (!proxyUrl) {
    return undefined;
  }

  const proxy: SyntheticMonitorWorkerProxy = {
    server: proxyUrl,
    bypass: [SYNTHETIC_RUNTIME_CONTROLLER_HOST, ...settings.noProxy].join(","),
  };

  try {
    const parsed: URL = new URL(proxyUrl);

    if (parsed.username && parsed.password) {
      proxy.username = decodeURIComponent(parsed.username);
      proxy.password = decodeURIComponent(parsed.password);
    }
  } catch {
    logger.warn(
      "The proxy URL could not be read for its user name and password.",
    );
  }

  return proxy;
}

function isRuntimeFault(error: unknown): boolean {
  if (isSyntheticRuntimeFault(error)) {
    return true;
  }

  return error instanceof SyntheticProcessRunnerError && Boolean(error.kind);
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/*
 * What the check reports as its result, as the Node probe reported it
 * (SyntheticMonitor.getReturnedData and toJsonSafeResult): the data the
 * script returned, `return { data }`, as plain JSON. Nothing when it returned
 * no data, or data JSON cannot hold.
 */
export function toReportedResult(returnValue: unknown): unknown {
  if (
    returnValue === null ||
    typeof returnValue !== "object" ||
    Array.isArray(returnValue) ||
    !Object.prototype.hasOwnProperty.call(returnValue, "data")
  ) {
    return undefined;
  }

  const data: unknown = (returnValue as Record<string, unknown>)["data"];

  try {
    const json: string | undefined = JSON.stringify(data);
    return json === undefined ? undefined : JSON.parse(json);
  } catch (error: unknown) {
    logger.warn(
      `Synthetic Monitor - script return value is not JSON-serializable and was dropped: ${messageOf(error)}`,
    );
    return undefined;
  }
}

export default class BrowserRun {
  private readonly settings: BrowserRunnerSettings;
  private readonly workerRunner: WorkerRunner;
  private readonly executableFor: (browserType: BrowserType) => string;
  private readonly sleep: (ms: number) => Promise<void>;

  public constructor(data: {
    settings: BrowserRunnerSettings;
    workerRunner?: WorkerRunner | undefined;
    executableFor?: ((browserType: BrowserType) => string) | undefined;
    sleep?: ((ms: number) => Promise<void>) | undefined;
  }) {
    this.settings = data.settings;
    this.workerRunner =
      data.workerRunner ||
      new ProcessRunner({
        workerEntryPath: path.join(
          __dirname,
          "SyntheticRuntime",
          `SyntheticMonitorWorker${path.extname(__filename)}`,
        ),
        concurrencyLimit: data.settings.memoryBudget.concurrency,
        maxDiskBytes: data.settings.maxDiskBytes,
        maxProcessTreeRssBytes: data.settings.memoryBudget.perCheckBytes,
        workingDirectory:
          path.extname(__filename) === ".js"
            ? path.resolve(__dirname, "..", "..", "..")
            : path.resolve(__dirname, ".."),
      });
    this.executableFor = data.executableFor || findBrowserExecutable;
    this.sleep =
      data.sleep ||
      ((ms: number): Promise<void> => {
        return new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, ms);
        });
      });
  }

  /*
   * Runs the check, once more when the runtime itself failed before the
   * script ran (a browser that did not start), as the Node probe did: that
   * is not the monitor's failure.
   */
  public async run(request: BrowserRunRequest): Promise<BrowserRunResponse> {
    const first: { response: BrowserRunResponse; isRuntimeFault: boolean } =
      await this.runOnce(request);

    if (!first.isRuntimeFault) {
      return first.response;
    }

    await this.sleep(SYNTHETIC_RUNTIME_FAULT_RETRY_DELAY_IN_MS);
    return (await this.runOnce(request)).response;
  }

  private async runOnce(
    request: BrowserRunRequest,
  ): Promise<{ response: BrowserRunResponse; isRuntimeFault: boolean }> {
    const startedAt: number = Date.now();
    const maxScreenshotBytes: number =
      request.maxScreenshotBytes ?? this.settings.maxScreenshotBytesPerCheck;

    try {
      const config: SyntheticMonitorWorkerConfig = {
        code: request.script,
        browserType: request.browserType,
        screenSizes: [
          {
            screenSizeType: request.screenSizeType,
            viewport: {
              width: request.viewportWidth,
              height: request.viewportHeight,
            },
          },
        ],
        executablePath: this.executableFor(request.browserType),
        timeoutInMs: request.timeoutMs,
        chromiumSandboxEnabled: this.settings.chromiumSandboxEnabled,
        proxy: browserProxyFor(this.settings),
        egressPolicy: {
          allowPrivateNetworkAddresses:
            request.allowPrivateNetworks &&
            this.settings.allowPrivateNetworkMonitors,
          privateNetworkHint:
            request.allowPrivateNetworks &&
            !this.settings.allowPrivateNetworkMonitors
              ? RUNNER_REFUSES_PRIVATE_NETWORKS_HINT
              : request.privateNetworkHint ?? DEFAULT_PRIVATE_NETWORK_HINT,
          ...(this.settings.kubernetesServiceHost
            ? { kubernetesServiceHost: this.settings.kubernetesServiceHost }
            : {}),
        },
        args: {},
        ...(request.totpSecrets ? { totpSecrets: request.totpSecrets } : {}),
        maxScreenshotBytes,
      };

      const { result } = await this.workerRunner.run({
        payload: config,
        timeoutInMs: Math.min(
          MAX_NODE_TIMER_DELAY_IN_MS,
          request.timeoutMs + SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
        ),
        queueTimeoutInMs: SYNTHETIC_MONITOR_WORKER_STARTUP_ALLOWANCE_IN_MS,
        validateResult: isSyntheticMonitorWorkerResult,
      });

      const screenSize:
        | SyntheticMonitorWorkerResult["screenSizes"][number]
        | undefined =
        result.screenSizes.length === 1 ? result.screenSizes[0] : undefined;

      if (!screenSize || screenSize.screenSizeType !== request.screenSizeType) {
        throw new Error(
          "Synthetic worker answered for other screen sizes than the ones it was asked to run.",
        );
      }

      if (getRunScreenshotBytes(result.screenSizes) > maxScreenshotBytes) {
        throw new Error(
          "Synthetic worker kept more screenshot bytes than its share of the check's screenshot budget.",
        );
      }

      if (screenSize.failure) {
        throw createWorkerFailureError({ failure: screenSize.failure });
      }

      const execution: NonNullable<typeof screenSize.execution> =
        screenSize.execution!;

      return {
        isRuntimeFault: false,
        response: {
          result: toReportedResult(execution.returnValue),
          scriptError: execution.scriptError,
          logMessages: execution.logMessages,
          capturedMetrics: execution.capturedMetrics || [],
          screenshots: { ...execution.screenshots },
          // A wait for a one-time code about to expire is OneUptime's, not the site's.
          executionTimeInMS: Math.max(
            0,
            Date.now() - startedAt - (execution.totpWaitInMs || 0),
          ),
          ...(execution.issuedTotpCodes && execution.issuedTotpCodes.length > 0
            ? { issuedTotpCodes: execution.issuedTotpCodes }
            : {}),
        },
      };
    } catch (error: unknown) {
      const runtimeFault: boolean = isRuntimeFault(error);

      if (runtimeFault) {
        logger.error(
          `Synthetic check runtime fault (browser: ${request.browserType}, screen size: ${request.screenSizeType}): ${messageOf(error)}`,
        );
      }

      return {
        isRuntimeFault: runtimeFault,
        response: {
          scriptError: messageOf(error),
          logMessages: [],
          capturedMetrics: [],
          screenshots: {},
          executionTimeInMS: Date.now() - startedAt,
        },
      };
    }
  }
}
