import {
  executeWithStepRetry,
  isRetryableHttpStatus,
  readStepRetrySettings,
} from "../../../../../Server/Types/Workflow/Components/RetryHelper";
import { RunOptions } from "../../../../../Server/Types/Workflow/ComponentCode";
import HTTPErrorResponse from "../../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import Exception from "../../../../../Types/Exception/Exception";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  DEFAULT_STEP_RETRY_DELAY_MS,
  MAX_STEP_RETRY_COUNT,
  MAX_STEP_RETRY_DELAY_MS,
  RETRY_COUNT_ARGUMENT_ID,
  RETRY_DELAY_MS_ARGUMENT_ID,
} from "../../../../../Types/Workflow/Components/RetryConfig";
import { describe, expect, jest, test } from "@jest/globals";

function makeOptions(overrides: Partial<RunOptions> = {}): {
  options: RunOptions;
  logs: Array<string>;
} {
  const logs: Array<string> = [];
  const options: RunOptions = {
    log: (value: unknown): void => {
      logs.push(String(value));
    },
    workflowLogId: new ObjectID("11111111-1111-4111-8111-111111111111"),
    workflowId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    projectId: new ObjectID("33333333-3333-4333-8333-333333333333"),
    onError: (err: Exception): Exception => {
      return err;
    },
    executeWorkflow: async (): Promise<void> => {},
    ...overrides,
  };

  return { options, logs };
}

describe("readStepRetrySettings", () => {
  test("defaults to zero retries and default delay when omitted or invalid", () => {
    expect(readStepRetrySettings({})).toEqual({
      maxRetries: 0,
      initialDelayMs: DEFAULT_STEP_RETRY_DELAY_MS,
    });
    expect(
      readStepRetrySettings({
        [RETRY_COUNT_ARGUMENT_ID]: "not-a-number",
        [RETRY_DELAY_MS_ARGUMENT_ID]: -50,
      }),
    ).toEqual({
      maxRetries: 0,
      initialDelayMs: DEFAULT_STEP_RETRY_DELAY_MS,
    });
  });

  test("clamps retries and delay to safe upper bounds", () => {
    expect(
      readStepRetrySettings({
        [RETRY_COUNT_ARGUMENT_ID]: "99",
        [RETRY_DELAY_MS_ARGUMENT_ID]: 999_999,
      }),
    ).toEqual({
      maxRetries: MAX_STEP_RETRY_COUNT,
      initialDelayMs: MAX_STEP_RETRY_DELAY_MS,
    });
    expect(
      readStepRetrySettings({
        [RETRY_COUNT_ARGUMENT_ID]: 2.9,
        [RETRY_DELAY_MS_ARGUMENT_ID]: "250",
      }),
    ).toEqual({
      maxRetries: 2,
      initialDelayMs: 250,
    });
  });
});

describe("isRetryableHttpStatus", () => {
  test("retries transient 408, 429, and 5xx statuses and skips 4xx client errors", () => {
    expect(isRetryableHttpStatus(408)).toBe(true);
    expect(isRetryableHttpStatus(429)).toBe(true);
    expect(isRetryableHttpStatus(500)).toBe(true);
    expect(isRetryableHttpStatus(503)).toBe(true);
    expect(isRetryableHttpStatus(400)).toBe(false);
    expect(isRetryableHttpStatus(401)).toBe(false);
    expect(isRetryableHttpStatus(404)).toBe(false);
  });
});

describe("executeWithStepRetry", () => {
  test("retries retryable HTTPErrorResponse with exponential backoff until success", async () => {
    const { options, logs } = makeOptions();
    const sleeps: Array<number> = [];
    let calls: number = 0;

    const okResponse: HTTPResponse<JSONObject> = new HTTPResponse<JSONObject>(
      200,
      { ok: true },
      {},
    );

    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await executeWithStepRetry({
        args: {
          [RETRY_COUNT_ARGUMENT_ID]: 3,
          [RETRY_DELAY_MS_ARGUMENT_ID]: 100,
        },
        options,
        operationName: "API GET",
        sleep: async (ms: number): Promise<void> => {
          sleeps.push(ms);
        },
        execute: async (): Promise<
          HTTPResponse<JSONObject> | HTTPErrorResponse
        > => {
          calls++;

          if (calls <= 2) {
            return new HTTPErrorResponse(503, {}, {});
          }

          return okResponse;
        },
      });

    expect(result).toBe(okResponse);
    expect(calls).toBe(3);
    expect(sleeps).toEqual([100, 200]);
    expect(
      logs.some((line: string) => {
        return line.includes("Retrying (1/3)");
      }),
    ).toBe(true);
    expect(
      logs.some((line: string) => {
        return line.includes("Retrying (2/3)");
      }),
    ).toBe(true);
  });

  test("does not retry non-retryable 400 errors", async () => {
    const { options } = makeOptions();
    const sleep: ReturnType<typeof jest.fn> = jest.fn();
    let calls: number = 0;

    const badRequest: HTTPErrorResponse = new HTTPErrorResponse(400, {}, {});

    const result: HTTPErrorResponse = await executeWithStepRetry({
      args: { [RETRY_COUNT_ARGUMENT_ID]: 3, [RETRY_DELAY_MS_ARGUMENT_ID]: 100 },
      options,
      operationName: "API POST",
      sleep: sleep as unknown as (ms: number) => Promise<void>,
      execute: async (): Promise<HTTPErrorResponse> => {
        calls++;
        return badRequest;
      },
    });

    expect(result).toBe(badRequest);
    expect(calls).toBe(1);
    expect(sleep).not.toHaveBeenCalled();
  });

  test("retries thrown transient network errors and stops when remaining execution budget is too short", async () => {
    const { options, logs } = makeOptions({
      getRemainingExecutionTimeInMs: () => {
        return 50;
      },
    });
    let calls: number = 0;

    const result: HTTPErrorResponse = await executeWithStepRetry({
      args: { [RETRY_COUNT_ARGUMENT_ID]: 2, [RETRY_DELAY_MS_ARGUMENT_ID]: 200 },
      options,
      operationName: "Slack webhook",
      execute: async (): Promise<HTTPErrorResponse> => {
        calls++;
        return new HTTPErrorResponse(429, {}, {});
      },
    });

    expect(calls).toBe(1);
    expect(result.statusCode).toBe(429);
    expect(
      logs.some((line: string) => {
        return line.includes("skipping retry 1/2");
      }),
    ).toBe(true);
  });
});
