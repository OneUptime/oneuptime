import { RunOptions } from "../ComponentCode";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../../Types/JSON";
import {
  DEFAULT_STEP_RETRY_DELAY_MS,
  MAX_STEP_RETRY_COUNT,
  MAX_STEP_RETRY_DELAY_MS,
  RETRY_COUNT_ARGUMENT_ID,
  RETRY_DELAY_MS_ARGUMENT_ID,
} from "../../../../Types/Workflow/Components/RetryConfig";

export interface StepRetrySettings {
  maxRetries: number;
  initialDelayMs: number;
}

export function readStepRetrySettings(args: JSONObject): StepRetrySettings {
  const rawRetries: unknown = args[RETRY_COUNT_ARGUMENT_ID];
  const parsedRetries: number =
    typeof rawRetries === "number"
      ? rawRetries
      : typeof rawRetries === "string" && rawRetries.trim() !== ""
        ? Number(rawRetries)
        : 0;

  const maxRetries: number = Number.isFinite(parsedRetries)
    ? Math.max(0, Math.min(MAX_STEP_RETRY_COUNT, Math.floor(parsedRetries)))
    : 0;

  const rawDelay: unknown = args[RETRY_DELAY_MS_ARGUMENT_ID];
  const parsedDelay: number =
    typeof rawDelay === "number"
      ? rawDelay
      : typeof rawDelay === "string" && rawDelay.trim() !== ""
        ? Number(rawDelay)
        : DEFAULT_STEP_RETRY_DELAY_MS;

  const initialDelayMs: number =
    Number.isFinite(parsedDelay) && parsedDelay >= 0
      ? Math.min(MAX_STEP_RETRY_DELAY_MS, Math.floor(parsedDelay))
      : DEFAULT_STEP_RETRY_DELAY_MS;

  return {
    maxRetries,
    initialDelayMs,
  };
}

export function isRetryableHttpStatus(statusCode: number): boolean {
  return statusCode === 408 || statusCode === 429 || statusCode >= 500;
}

function sleepMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

/**
 * Executes an outbound HTTP or messaging operation with optional exponential
 * backoff retries when transient failures (5xx, 429, 408, or network errors)
 * occur, bounded by the workflow's remaining deadline.
 */
export async function executeWithStepRetry<
  T extends HTTPResponse<JSONObject> | HTTPErrorResponse,
>(data: {
  args: JSONObject;
  options: RunOptions;
  operationName: string;
  execute: () => Promise<T>;
  sleep?: ((ms: number) => Promise<void>) | undefined;
}): Promise<T> {
  const settings: StepRetrySettings = readStepRetrySettings(data.args);
  const wait: (ms: number) => Promise<void> = data.sleep || sleepMs;

  let attempt: number = 0;

  while (true) {
    try {
      const response: T = await data.execute();

      if (
        response instanceof HTTPErrorResponse &&
        isRetryableHttpStatus(response.statusCode) &&
        attempt < settings.maxRetries
      ) {
        attempt++;
        const delayMs: number = Math.min(
          MAX_STEP_RETRY_DELAY_MS,
          settings.initialDelayMs * Math.pow(2, attempt - 1),
        );

        const remainingMs: number | undefined =
          data.options.getRemainingExecutionTimeInMs?.();

        if (remainingMs !== undefined && remainingMs <= delayMs) {
          data.options.log(
            `${data.operationName} returned HTTP ${response.statusCode}, skipping retry ${attempt}/${settings.maxRetries} because remaining workflow execution time (${remainingMs}ms) is too short.`,
          );
          return response;
        }

        data.options.log(
          `${data.operationName} returned HTTP ${response.statusCode}. Retrying (${attempt}/${settings.maxRetries}) in ${delayMs}ms.`,
        );

        if (delayMs > 0) {
          await wait(delayMs);
        }

        continue;
      }

      return response;
    } catch (err: unknown) {
      if (attempt >= settings.maxRetries) {
        throw err;
      }

      if (
        err instanceof HTTPErrorResponse &&
        !isRetryableHttpStatus(err.statusCode)
      ) {
        throw err;
      }

      attempt++;
      const delayMs: number = Math.min(
        MAX_STEP_RETRY_DELAY_MS,
        settings.initialDelayMs * Math.pow(2, attempt - 1),
      );

      const remainingMs: number | undefined =
        data.options.getRemainingExecutionTimeInMs?.();

      if (remainingMs !== undefined && remainingMs <= delayMs) {
        data.options.log(
          `${data.operationName} failed, skipping retry ${attempt}/${settings.maxRetries} because remaining workflow execution time (${remainingMs}ms) is too short.`,
        );
        throw err;
      }

      const reason: string =
        err instanceof Error ? err.message : String(err || "Unknown error");

      data.options.log(
        `${data.operationName} failed (${reason}). Retrying (${attempt}/${settings.maxRetries}) in ${delayMs}ms.`,
      );

      if (delayMs > 0) {
        await wait(delayMs);
      }
    }
  }
}
