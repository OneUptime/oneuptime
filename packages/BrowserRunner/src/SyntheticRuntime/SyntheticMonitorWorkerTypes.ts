import net from "net";
import BrowserType from "../Types/BrowserType";
import ScreenSizeType from "../Types/ScreenSizeType";
import {
  MAX_RPC_RESULT_BYTES,
  MAX_SANDBOX_LOG_BYTES,
  MAX_SANDBOX_LOG_MESSAGES,
  MAX_SANDBOX_METRICS,
  MAX_SCREENSHOT_BYTES,
  MAX_SCREENSHOTS,
  MAX_TOTAL_SCREENSHOT_BYTES,
  SandboxMetric,
  byteLengthOfJson,
  isRecord,
} from "./RpcProtocol";
import { getReturnedValueProblem } from "./ReturnedValueLimits";
import {
  MAX_NODE_TIMER_DELAY_IN_MS,
  MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS,
} from "./Limits";
import { MonitorEgressPolicy } from "../Utils/MonitorEgressGuardOptions";
import { SyntheticWorkerFailure, isWorkerFailure } from "./WorkerProtocol";
import {
  MAX_TOTP_SECRETS_PER_STEP,
  MAX_TOTP_SECRET_NAME_LENGTH,
  TotpSecrets,
  isTotpParameters,
} from "../Utils/TotpParameters";

const MAX_WORKER_SCRIPT_BYTES: number = 1_000_000;
const MAX_SCRIPT_ERROR_BYTES: number = 4_000;
const MAX_SCREENSHOT_NAME_LENGTH: number = 200;
/*
 * Base64's characters, then at most two of its padding, read in one pass.
 * Where the padding stands and the unused bits are left to the round trip in
 * hasValidScreenshots. A pattern that repeats a group of four characters had
 * V8 keep a backtracking entry for each group: on a screenshot over about
 * 3.3 MB it threw "Maximum call stack size exceeded" in the supervisor's
 * check of the worker's answer, and the check lost its result.
 */
const BASE64_PATTERN: RegExp = /^[A-Za-z0-9+/]*={0,2}$/;
const HTTP_PROXY_URL_PATTERN: RegExp = /^https?:\/\//i;
const TOTP_CODE_PATTERN: RegExp = /^[0-9]{6,8}$/;
const MAX_ISSUED_TOTP_CODES_PER_EXECUTION: number = 1_000;
const MAX_PRIVATE_NETWORK_HINT_LENGTH: number = 2_000;

/*
 * The most screen sizes one worker runs (#12309): the three a monitor can
 * choose from. A check that names more - one size twice - takes more runs.
 */
export const MAX_SCREEN_SIZES_PER_WORKER: number = 3;

/*
 * The most a run keeps of its screenshots, at all its screen sizes together:
 * what a run kept when it ran at one screen size. The worker holds them,
 * encoded, until it replies, so a run of three screen sizes never holds more
 * of them than a run did before. The supervisor gives each run a smaller
 * allowance (maxScreenshotBytes): its share of the check's screenshot budget
 * (#12310). This bounds a worker that does not keep to it.
 */
export const MAX_RUN_SCREENSHOT_BYTES: number = MAX_TOTAL_SCREENSHOT_BYTES;

const SCREEN_SIZE_TYPES: ReadonlyArray<ScreenSizeType> = [
  ScreenSizeType.Desktop,
  ScreenSizeType.Mobile,
  ScreenSizeType.Tablet,
];

export interface SyntheticMonitorWorkerProxy {
  server: string;
  username?: string | undefined;
  password?: string | undefined;
  bypass?: string | undefined;
}

// One screen size the script runs at: a browser context of its own.
export interface SyntheticMonitorWorkerScreenSize {
  screenSizeType: ScreenSizeType;
  viewport: {
    width: number;
    height: number;
  };
}

export interface SyntheticMonitorWorkerConfig {
  code: string;
  browserType: BrowserType;
  /*
   * Every screen size the check runs the script at in this browser, in
   * order (#12309). The worker launches the browser once and runs the script
   * at each size in a browser context of its own: cookies, storage and the
   * viewport are the size's alone, as they were when each size had a worker
   * and a browser of its own.
   */
  screenSizes: Array<SyntheticMonitorWorkerScreenSize>;
  executablePath: string;
  // The script's deadline at each screen size, on its own.
  timeoutInMs: number;
  chromiumSandboxEnabled: boolean;
  /*
   * The operator's outbound proxy. The browser is never pointed at it
   * directly: the check's egress proxy (SyntheticEgressProxy) goes through
   * it, apart from the hosts `bypass` (NO_PROXY) names.
   */
  proxy?: SyntheticMonitorWorkerProxy | undefined;
  /*
   * Where the check's requests may go - the browser's and its script's
   * axios - as this probe resolved PROBE_ALLOW_PRIVATE_NETWORK_MONITORS,
   * the policy API and Website monitors on it are held to. The worker
   * cannot read the probe's environment, so the supervisor hands it over.
   * Absent: public addresses only.
   */
  egressPolicy?: MonitorEgressPolicy | undefined;
  args?: Record<string, unknown> | undefined;
  /*
   * The one-time code (TOTP) secrets the script references, by name
   * (issue #9703). They stay in the worker process: the sandbox gets only
   * the codes made from them.
   */
  totpSecrets?: TotpSecrets | undefined;
  /*
   * The most screenshot bytes the run keeps, at all its screen sizes
   * together: its share of the check's screenshot budget (#12310,
   * CheckScreenshotBudget). Each screen size gets an equal share of what the
   * sizes before it left, and keeps its latest screenshots that fit.
   * Absent: MAX_RUN_SCREENSHOT_BYTES.
   */
  maxScreenshotBytes?: number | undefined;
}

// What the script reported at one screen size.
export interface SyntheticMonitorWorkerExecution {
  returnValue?: unknown;
  logMessages: string[];
  capturedMetrics: SandboxMetric[];
  screenshots: Record<string, string>;
  scriptError?: string | undefined;
  // See SandboxExecutionResult.totpWaitInMs.
  totpWaitInMs?: number | undefined;
  /*
   * One-time codes issued during this run so the probe can redact them across
   * retry-attempt history in addition to the runner's own masking.
   */
  issuedTotpCodes?: Array<string> | undefined;
}

export interface SyntheticMonitorWorkerScreenSizeResult {
  screenSizeType: ScreenSizeType;
  /*
   * How long this screen size took in the worker: from opening its browser
   * context until its script was done and the context closed. The rest of
   * the run - the worker and the browser starting - served every screen
   * size, and the supervisor counts it in each one's time, as it did when
   * each had a run of its own.
   */
  elapsedInMs: number;
  // Exactly one of execution and failure.
  execution?: SyntheticMonitorWorkerExecution | undefined;
  /*
   * Why the script did not run at this screen size: its browser context did
   * not open, or the runtime did not start in it. Flattened as a failed
   * run's envelope flattens it (WorkerProtocol), so the supervisor treats it
   * as it treats a run that failed. The run's other screen sizes report
   * their own.
   */
  failure?: SyntheticWorkerFailure | undefined;
}

export interface SyntheticMonitorWorkerResult {
  // One for each of the config's screen sizes, in the config's order.
  screenSizes: Array<SyntheticMonitorWorkerScreenSizeResult>;
}

const TOTP_PARAMETER_KEYS: ReadonlyArray<string> = [
  "secret",
  "algorithm",
  "digits",
  "periodInSeconds",
];

// Whether a worker config's TOTP secrets are exactly what a step may carry.
export function isWorkerTotpSecrets(value: unknown): value is TotpSecrets {
  if (!isRecord(value)) {
    return false;
  }

  const entries: Array<[string, unknown]> = Object.entries(value);

  return (
    entries.length <= MAX_TOTP_SECRETS_PER_STEP &&
    entries.every(([name, parameters]: [string, unknown]): boolean => {
      return (
        name.length > 0 &&
        name.length <= MAX_TOTP_SECRET_NAME_LENGTH &&
        isTotpParameters(parameters) &&
        Object.keys(parameters).every((key: string): boolean => {
          return TOTP_PARAMETER_KEYS.includes(key);
        })
      );
    })
  );
}

function hasOnlyKeys(
  value: Record<string, unknown>,
  allowedKeys: ReadonlyArray<string>,
): boolean {
  return Object.keys(value).every((key: string): boolean => {
    return allowedKeys.includes(key);
  });
}

function isScreenSizeType(value: unknown): value is ScreenSizeType {
  return SCREEN_SIZE_TYPES.includes(value as ScreenSizeType);
}

function isViewport(value: unknown): boolean {
  return (
    isRecord(value) &&
    Object.keys(value).every((key: string) => {
      return key === "width" || key === "height";
    }) &&
    Number.isSafeInteger(value["width"]) &&
    Number(value["width"]) > 0 &&
    Number(value["width"]) <= 10_000 &&
    Number.isSafeInteger(value["height"]) &&
    Number(value["height"]) > 0 &&
    Number(value["height"]) <= 10_000
  );
}

function isWorkerScreenSizes(value: unknown): boolean {
  return (
    Array.isArray(value) &&
    value.length >= 1 &&
    value.length <= MAX_SCREEN_SIZES_PER_WORKER &&
    value.every((screenSize: unknown): boolean => {
      return (
        isRecord(screenSize) &&
        hasOnlyKeys(screenSize, ["screenSizeType", "viewport"]) &&
        isScreenSizeType(screenSize["screenSizeType"]) &&
        isViewport(screenSize["viewport"])
      );
    })
  );
}

export function isSyntheticMonitorWorkerConfig(
  value: unknown,
): value is SyntheticMonitorWorkerConfig {
  if (!isRecord(value)) {
    return false;
  }

  if (
    !hasOnlyKeys(value, [
      "code",
      "browserType",
      "screenSizes",
      "executablePath",
      "timeoutInMs",
      "chromiumSandboxEnabled",
      "proxy",
      "egressPolicy",
      "args",
      "totpSecrets",
      "maxScreenshotBytes",
    ])
  ) {
    return false;
  }

  const proxy: unknown = value["proxy"];
  const egressPolicy: unknown = value["egressPolicy"];
  const args: unknown = value["args"];
  const totpSecrets: unknown = value["totpSecrets"];
  const maxScreenshotBytes: unknown = value["maxScreenshotBytes"];
  return (
    typeof value["code"] === "string" &&
    Buffer.byteLength(value["code"], "utf8") <= MAX_WORKER_SCRIPT_BYTES &&
    (value["browserType"] === BrowserType.Chromium ||
      value["browserType"] === BrowserType.Firefox) &&
    isWorkerScreenSizes(value["screenSizes"]) &&
    typeof value["executablePath"] === "string" &&
    value["executablePath"].length <= 4_096 &&
    value["executablePath"].startsWith("/") &&
    Number.isSafeInteger(value["timeoutInMs"]) &&
    Number(value["timeoutInMs"]) > 0 &&
    Number(value["timeoutInMs"]) <=
      MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS &&
    typeof value["chromiumSandboxEnabled"] === "boolean" &&
    (proxy === undefined || isSyntheticMonitorWorkerProxy(proxy)) &&
    (egressPolicy === undefined || isMonitorEgressPolicy(egressPolicy)) &&
    (args === undefined ||
      (isRecord(args) && byteLengthOfJson(args) <= MAX_RPC_RESULT_BYTES)) &&
    (totpSecrets === undefined || isWorkerTotpSecrets(totpSecrets)) &&
    (maxScreenshotBytes === undefined ||
      (Number.isSafeInteger(maxScreenshotBytes) &&
        Number(maxScreenshotBytes) >= 0 &&
        Number(maxScreenshotBytes) <= MAX_RUN_SCREENSHOT_BYTES))
  );
}

export function isSyntheticMonitorWorkerResult(
  value: unknown,
): value is SyntheticMonitorWorkerResult {
  if (!isRecord(value) || !hasOnlyKeys(value, ["screenSizes"])) {
    return false;
  }

  const screenSizes: unknown = value["screenSizes"];

  return (
    Array.isArray(screenSizes) &&
    screenSizes.length >= 1 &&
    screenSizes.length <= MAX_SCREEN_SIZES_PER_WORKER &&
    screenSizes.every(isScreenSizeResult) &&
    getRunScreenshotBytes(screenSizes) <= MAX_RUN_SCREENSHOT_BYTES
  );
}

// The screenshots' bytes at all of a run's screen sizes.
export function getRunScreenshotBytes(
  screenSizes: Array<SyntheticMonitorWorkerScreenSizeResult>,
): number {
  let bytes: number = 0;

  for (const screenSize of screenSizes) {
    bytes += getScreenshotBytes(screenSize.execution?.screenshots || {});
  }

  return bytes;
}

/*
 * The bytes of base64-encoded screenshots, from their length: a run's
 * result validator has already checked every one is canonical base64.
 */
export function getScreenshotBytes(
  screenshots: Record<string, string>,
): number {
  let bytes: number = 0;

  for (const encoded of Object.values(screenshots)) {
    const padding: number = encoded.endsWith("==")
      ? 2
      : encoded.endsWith("=")
        ? 1
        : 0;
    bytes += (encoded.length / 4) * 3 - padding;
  }

  return bytes;
}

function isScreenSizeResult(value: unknown): boolean {
  if (
    !isRecord(value) ||
    !hasOnlyKeys(value, [
      "screenSizeType",
      "elapsedInMs",
      "execution",
      "failure",
    ])
  ) {
    return false;
  }

  const hasExecution: boolean = value["execution"] !== undefined;
  const hasFailure: boolean = value["failure"] !== undefined;

  return (
    isScreenSizeType(value["screenSizeType"]) &&
    Number.isSafeInteger(value["elapsedInMs"]) &&
    Number(value["elapsedInMs"]) >= 0 &&
    Number(value["elapsedInMs"]) <= MAX_NODE_TIMER_DELAY_IN_MS &&
    hasExecution !== hasFailure &&
    (hasExecution
      ? isSyntheticMonitorWorkerExecution(value["execution"])
      : isWorkerFailure(value["failure"]))
  );
}

export function isSyntheticMonitorWorkerExecution(
  value: unknown,
): value is SyntheticMonitorWorkerExecution {
  if (
    !isRecord(value) ||
    Object.keys(value).some((key: string) => {
      return ![
        "returnValue",
        "logMessages",
        "capturedMetrics",
        "screenshots",
        "scriptError",
        "totpWaitInMs",
        "issuedTotpCodes",
      ].includes(key);
    }) ||
    (value["totpWaitInMs"] !== undefined &&
      (!Number.isSafeInteger(value["totpWaitInMs"]) ||
        Number(value["totpWaitInMs"]) < 0 ||
        Number(value["totpWaitInMs"]) >
          MAX_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS)) ||
    (value["issuedTotpCodes"] !== undefined &&
      (!Array.isArray(value["issuedTotpCodes"]) ||
        value["issuedTotpCodes"].length > MAX_ISSUED_TOTP_CODES_PER_EXECUTION ||
        !value["issuedTotpCodes"].every((code: unknown): boolean => {
          return typeof code === "string" && TOTP_CODE_PATTERN.test(code);
        }))) ||
    getReturnedValueProblem(value["returnValue"]) !== null ||
    byteLengthOfJson(value["returnValue"]) > MAX_RPC_RESULT_BYTES ||
    !Array.isArray(value["logMessages"]) ||
    value["logMessages"].length > MAX_SANDBOX_LOG_MESSAGES ||
    !value["logMessages"].every((entry: unknown) => {
      return typeof entry === "string";
    }) ||
    value["logMessages"].reduce((total: number, entry: string) => {
      return total + Buffer.byteLength(entry, "utf8");
    }, 0) > MAX_SANDBOX_LOG_BYTES ||
    !Array.isArray(value["capturedMetrics"]) ||
    value["capturedMetrics"].length > MAX_SANDBOX_METRICS ||
    !isRecord(value["screenshots"]) ||
    !hasValidScreenshots(value["screenshots"]) ||
    (value["scriptError"] !== undefined &&
      (typeof value["scriptError"] !== "string" ||
        Buffer.byteLength(value["scriptError"], "utf8") >
          MAX_SCRIPT_ERROR_BYTES))
  ) {
    return false;
  }

  return value["capturedMetrics"].every((metric: unknown) => {
    if (
      !isRecord(metric) ||
      Object.keys(metric).some((key: string) => {
        return !["name", "value", "attributes"].includes(key);
      }) ||
      typeof metric["name"] !== "string" ||
      metric["name"].length < 1 ||
      metric["name"].length > 200 ||
      typeof metric["value"] !== "number" ||
      !Number.isFinite(metric["value"])
    ) {
      return false;
    }

    const attributes: unknown = metric["attributes"];
    return attributes === undefined || hasValidMetricAttributes(attributes);
  });
}

function hasValidMetricAttributes(value: unknown): boolean {
  if (!isRecord(value)) {
    return false;
  }

  const entries: [string, unknown][] = Object.entries(value);
  return (
    entries.length <= 50 &&
    entries.every(([key, attribute]: [string, unknown]) => {
      return (
        key.length > 0 &&
        key.length <= 200 &&
        typeof attribute === "string" &&
        attribute.length <= 1_000
      );
    })
  );
}

function hasValidScreenshots(value: Record<string, unknown>): boolean {
  const entries: [string, unknown][] = Object.entries(value);
  if (entries.length > MAX_SCREENSHOTS) {
    return false;
  }

  let totalBytes: number = 0;
  for (const [name, encoded] of entries) {
    if (
      name.length < 1 ||
      name.length > MAX_SCREENSHOT_NAME_LENGTH ||
      typeof encoded !== "string" ||
      encoded.length === 0 ||
      encoded.length % 4 !== 0 ||
      !BASE64_PATTERN.test(encoded)
    ) {
      return false;
    }

    const bytes: Buffer = Buffer.from(encoded, "base64");
    if (
      bytes.toString("base64") !== encoded ||
      bytes.byteLength > MAX_SCREENSHOT_BYTES
    ) {
      return false;
    }
    totalBytes += bytes.byteLength;
    if (totalBytes > MAX_TOTAL_SCREENSHOT_BYTES) {
      return false;
    }
  }

  return true;
}

function isMonitorEgressPolicy(value: unknown): value is MonitorEgressPolicy {
  return (
    isRecord(value) &&
    Object.keys(value).every((key: string): boolean => {
      return [
        "allowPrivateNetworkAddresses",
        "privateNetworkHint",
        "kubernetesServiceHost",
      ].includes(key);
    }) &&
    typeof value["allowPrivateNetworkAddresses"] === "boolean" &&
    typeof value["privateNetworkHint"] === "string" &&
    value["privateNetworkHint"].length <= MAX_PRIVATE_NETWORK_HINT_LENGTH &&
    (value["kubernetesServiceHost"] === undefined ||
      (typeof value["kubernetesServiceHost"] === "string" &&
        net.isIP(value["kubernetesServiceHost"]) !== 0))
  );
}

function isSyntheticMonitorWorkerProxy(
  value: unknown,
): value is SyntheticMonitorWorkerProxy {
  if (!isRecord(value)) {
    return false;
  }

  const keys: string[] = Object.keys(value);
  if (
    keys.some((key: string) => {
      return !["server", "username", "password", "bypass"].includes(key);
    })
  ) {
    return false;
  }

  return (
    typeof value["server"] === "string" &&
    value["server"].length <= 8_192 &&
    HTTP_PROXY_URL_PATTERN.test(value["server"]) &&
    (value["username"] === undefined ||
      (typeof value["username"] === "string" &&
        value["username"].length <= 1_000)) &&
    (value["password"] === undefined ||
      (typeof value["password"] === "string" &&
        value["password"].length <= 4_000)) &&
    (value["bypass"] === undefined ||
      (typeof value["bypass"] === "string" && value["bypass"].length <= 8_192))
  );
}
