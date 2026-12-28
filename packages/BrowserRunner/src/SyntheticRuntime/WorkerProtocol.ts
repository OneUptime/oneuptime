import crypto from "crypto";
import {
  SYNTHETIC_RUNTIME_FAULT_KIND,
  SyntheticRuntimeFaultKind,
  isSyntheticRuntimeFault,
} from "./SyntheticRuntimeFault";

export const SYNTHETIC_WORKER_PROTOCOL_VERSION: 1 = 1 as const;
export const SYNTHETIC_WORKER_START_MESSAGE_TYPE: "oneuptime.synthetic.start" =
  "oneuptime.synthetic.start" as const;
export const SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE: "oneuptime.synthetic.result" =
  "oneuptime.synthetic.result" as const;

const MIN_NONCE_LENGTH: number = 16;
const MAX_NONCE_LENGTH: number = 200;
const MAX_ERROR_MESSAGE_LENGTH: number = 10_000;
const MAX_ERROR_STACK_LENGTH: number = 50_000;
export const MAX_ERROR_INTERNAL_DETAIL_LENGTH: number = 50_000;
const WORKER_NONCE_PATTERN: RegExp = /^[A-Za-z0-9_-]+$/;

export interface SyntheticWorkerStartEnvelope<Config> {
  readonly type: typeof SYNTHETIC_WORKER_START_MESSAGE_TYPE;
  readonly version: typeof SYNTHETIC_WORKER_PROTOCOL_VERSION;
  readonly nonce: string;
  readonly config: Config;
}

export interface SyntheticWorkerSuccessEnvelope<Result> {
  readonly type: typeof SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE;
  readonly version: typeof SYNTHETIC_WORKER_PROTOCOL_VERSION;
  readonly nonce: string;
  readonly ok: true;
  readonly result: Result;
}

/*
 * Why a worker failed, flattened for IPC: in a failure envelope for the whole
 * run, or in a run's result for one screen size of it that failed while the
 * others ran (SyntheticMonitorWorkerTypes, #12309).
 */
export interface SyntheticWorkerFailure {
  readonly message: string;
  readonly stack?: string | undefined;
  /*
   * Present only when the worker failed to start itself, as opposed to the
   * tenant's script failing. The supervisor needs to tell the two apart
   * after the Error object itself has been flattened for IPC.
   */
  readonly kind?: SyntheticRuntimeFaultKind | undefined;
  /*
   * The worker's diagnosis of a `kind` failure: the Playwright error, and
   * how far the runtime got before it stopped. It is for the probe's logs,
   * never for the tenant, so it travels beside the message rather than in
   * it -- and only with `kind`, because an ordinary worker failure already
   * folds its whole stack into the message.
   *
   * Without it, the supervisor's view of a stalled bootstrap is the fault's
   * own stack, which names where the fault was thrown and nothing about why.
   */
  readonly internalDetail?: string | undefined;
}

export interface SyntheticWorkerFailureEnvelope {
  readonly type: typeof SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE;
  readonly version: typeof SYNTHETIC_WORKER_PROTOCOL_VERSION;
  readonly nonce: string;
  readonly ok: false;
  readonly error: SyntheticWorkerFailure;
}

export type SyntheticWorkerResultEnvelope<Result> =
  | SyntheticWorkerSuccessEnvelope<Result>
  | SyntheticWorkerFailureEnvelope;

type ValueValidator<Value> = (value: unknown) => value is Value;

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function hasExactKeys(
  value: Record<string, unknown>,
  expectedKeys: ReadonlyArray<string>,
): boolean {
  const actualKeys: string[] = Object.keys(value).sort();
  const sortedExpectedKeys: string[] = [...expectedKeys].sort();

  return (
    actualKeys.length === sortedExpectedKeys.length &&
    actualKeys.every((key: string, index: number) => {
      return key === sortedExpectedKeys[index];
    })
  );
}

export function isValidWorkerNonce(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= MIN_NONCE_LENGTH &&
    value.length <= MAX_NONCE_LENGTH &&
    WORKER_NONCE_PATTERN.test(value)
  );
}

export function createWorkerNonce(): string {
  return crypto.randomBytes(32).toString("base64url");
}

export function createWorkerStartEnvelope<Config>(data: {
  nonce: string;
  config: Config;
}): SyntheticWorkerStartEnvelope<Config> {
  if (!isValidWorkerNonce(data.nonce)) {
    throw new Error("Synthetic worker nonce is invalid.");
  }

  return {
    type: SYNTHETIC_WORKER_START_MESSAGE_TYPE,
    version: SYNTHETIC_WORKER_PROTOCOL_VERSION,
    nonce: data.nonce,
    config: data.config,
  };
}

export function isWorkerStartEnvelope<Config>(data: {
  value: unknown;
  validateConfig?: ValueValidator<Config> | undefined;
}): data is {
  value: SyntheticWorkerStartEnvelope<Config>;
  validateConfig?: ValueValidator<Config> | undefined;
} {
  if (!isRecord(data.value)) {
    return false;
  }

  if (!hasExactKeys(data.value, ["type", "version", "nonce", "config"])) {
    return false;
  }

  if (
    data.value["type"] !== SYNTHETIC_WORKER_START_MESSAGE_TYPE ||
    data.value["version"] !== SYNTHETIC_WORKER_PROTOCOL_VERSION ||
    !isValidWorkerNonce(data.value["nonce"])
  ) {
    return false;
  }

  return data.validateConfig ? data.validateConfig(data.value["config"]) : true;
}

export function createWorkerSuccessEnvelope<Result>(data: {
  nonce: string;
  result: Result;
}): SyntheticWorkerSuccessEnvelope<Result> {
  if (!isValidWorkerNonce(data.nonce)) {
    throw new Error("Synthetic worker nonce is invalid.");
  }

  return {
    type: SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE,
    version: SYNTHETIC_WORKER_PROTOCOL_VERSION,
    nonce: data.nonce,
    ok: true,
    result: data.result,
  };
}

// An error thrown in the worker, flattened for IPC.
export function describeWorkerFailure(value: unknown): SyntheticWorkerFailure {
  const error: Error =
    value instanceof Error ? value : new Error(String(value));
  const stack: string | undefined = error.stack
    ? error.stack.substring(0, MAX_ERROR_STACK_LENGTH)
    : undefined;
  const isRuntimeFault: boolean = isSyntheticRuntimeFault(value);
  const rawInternalDetail: unknown = isRuntimeFault
    ? (value as { internalDetail?: unknown }).internalDetail
    : undefined;
  const internalDetail: string | undefined =
    typeof rawInternalDetail === "string" && rawInternalDetail.length > 0
      ? rawInternalDetail.substring(0, MAX_ERROR_INTERNAL_DETAIL_LENGTH)
      : undefined;

  return {
    message: (error.message || "Synthetic worker failed.").substring(
      0,
      MAX_ERROR_MESSAGE_LENGTH,
    ),
    ...(stack ? { stack } : {}),
    ...(isRuntimeFault ? { kind: SYNTHETIC_RUNTIME_FAULT_KIND } : {}),
    ...(internalDetail ? { internalDetail } : {}),
  };
}

export function createWorkerFailureEnvelope(data: {
  nonce: string;
  error: unknown;
}): SyntheticWorkerFailureEnvelope {
  if (!isValidWorkerNonce(data.nonce)) {
    throw new Error("Synthetic worker nonce is invalid.");
  }

  return {
    type: SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE,
    version: SYNTHETIC_WORKER_PROTOCOL_VERSION,
    nonce: data.nonce,
    ok: false,
    error: describeWorkerFailure(data.error),
  };
}

// Whether a value is exactly what describeWorkerFailure makes.
export function isWorkerFailure(
  value: unknown,
): value is SyntheticWorkerFailure {
  if (!isRecord(value)) {
    return false;
  }

  const expectedKeys: string[] = ["message"];
  if (value["stack"] !== undefined) {
    expectedKeys.push("stack");
  }
  if (value["kind"] !== undefined) {
    expectedKeys.push("kind");
  }
  if (value["internalDetail"] !== undefined) {
    expectedKeys.push("internalDetail");
  }

  return (
    hasExactKeys(value, expectedKeys) &&
    typeof value["message"] === "string" &&
    value["message"].length > 0 &&
    value["message"].length <= MAX_ERROR_MESSAGE_LENGTH &&
    (value["stack"] === undefined ||
      (typeof value["stack"] === "string" &&
        value["stack"].length <= MAX_ERROR_STACK_LENGTH)) &&
    (value["kind"] === undefined ||
      value["kind"] === SYNTHETIC_RUNTIME_FAULT_KIND) &&
    /*
     * A diagnosis with no fault to describe is malformed, not merely
     * redundant: an ordinary failure carries its detail in the message.
     */
    (value["internalDetail"] === undefined ||
      (value["kind"] === SYNTHETIC_RUNTIME_FAULT_KIND &&
        typeof value["internalDetail"] === "string" &&
        value["internalDetail"].length > 0 &&
        value["internalDetail"].length <= MAX_ERROR_INTERNAL_DETAIL_LENGTH))
  );
}

export function isWorkerResultEnvelope<Result>(data: {
  value: unknown;
  expectedNonce: string;
  validateResult?: ValueValidator<Result> | undefined;
}): data is {
  value: SyntheticWorkerResultEnvelope<Result>;
  expectedNonce: string;
  validateResult?: ValueValidator<Result> | undefined;
} {
  if (!isRecord(data.value)) {
    return false;
  }

  if (
    data.value["type"] !== SYNTHETIC_WORKER_RESULT_MESSAGE_TYPE ||
    data.value["version"] !== SYNTHETIC_WORKER_PROTOCOL_VERSION ||
    data.value["nonce"] !== data.expectedNonce ||
    !isValidWorkerNonce(data.value["nonce"])
  ) {
    return false;
  }

  if (data.value["ok"] === true) {
    if (
      !hasExactKeys(data.value, ["type", "version", "nonce", "ok", "result"])
    ) {
      return false;
    }

    return data.validateResult
      ? data.validateResult(data.value["result"])
      : true;
  }

  if (data.value["ok"] !== false) {
    return false;
  }

  return (
    hasExactKeys(data.value, ["type", "version", "nonce", "ok", "error"]) &&
    isWorkerFailure(data.value["error"])
  );
}
