import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import { ERROR_REFERENCE_FIELD } from "../../../Types/Exception/UnexplainedError";
import { JSONObject } from "../../../Types/JSON";
import {
  TELEMETRY_AI_STREAM_CONTENT_TYPE,
  TelemetryAiProgressStep,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "../../../Types/Telemetry/TelemetryAiProgress";
import {
  isTelemetryAiAbortError,
  postTelemetryAiStream,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/TelemetryAiStream";

const postMock: Mock<(...args: Array<unknown>) => Promise<unknown>> = jest.fn();
const refreshSessionMock: Mock<() => Promise<boolean>> = jest.fn();

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (...args: Array<unknown>): Promise<unknown> => {
        return postMock(...args);
      },
      refreshSession: (): Promise<boolean> => {
        return refreshSessionMock();
      },
    },
  };
});

function makeByteStream(chunks: Array<string>): ReadableStream<Uint8Array> {
  const encoder: TextEncoder = new TextEncoder();
  let index: number = 0;

  return {
    getReader: () => {
      return {
        read: async () => {
          if (index >= chunks.length) {
            return { done: true, value: undefined };
          }

          const value: Uint8Array = encoder.encode(chunks[index]!);
          index += 1;

          return { done: false, value };
        },
        releaseLock: () => {},
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
}

function makeFetchResponse(options: {
  ok?: boolean;
  status?: number;
  contentType?: string;
  chunks?: Array<string>;
  jsonBody?: JSONObject;
  textBody?: string;
}): globalThis.Response {
  const contentType: string =
    options.contentType ?? `${TELEMETRY_AI_STREAM_CONTENT_TYPE}; charset=utf-8`;

  return {
    ok: options.ok ?? true,
    status: options.status ?? 200,
    headers: {
      get: (name: string): string | null => {
        return name.toLowerCase() === "content-type" ? contentType : null;
      },
    },
    body: options.chunks ? makeByteStream(options.chunks) : null,
    json: async () => {
      return options.jsonBody ?? {};
    },
    text: async () => {
      return options.textBody ?? JSON.stringify(options.jsonBody ?? {});
    },
  } as unknown as globalThis.Response;
}

const originalFetch: typeof globalThis.fetch | undefined = globalThis.fetch;

describe("postTelemetryAiStream", () => {
  beforeEach(() => {
    postMock.mockReset();
    refreshSessionMock.mockReset();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch as typeof globalThis.fetch;
  });

  test("streams NDJSON steps split across arbitrary chunk boundaries and returns the final result", async () => {
    const line1: string = JSON.stringify({
      type: "step",
      step: {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
    });
    const line2: string = JSON.stringify({
      type: "step",
      step: {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 12, errorSpanCount: 2 },
      },
    });
    const line3: string = JSON.stringify({
      type: "result",
      data: { ok: true },
    });
    const fullPayload: string = `${line1}\n${line2}\n${line3}\n`;

    const fetchMock: Mock<(...args: Array<unknown>) => Promise<unknown>> = jest
      .fn<(...args: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValue(
        makeFetchResponse({
          chunks: [
            fullPayload.slice(0, 25),
            fullPayload.slice(25, 110),
            fullPayload.slice(110),
          ],
        }),
      );
    globalThis.fetch = fetchMock as unknown as typeof globalThis.fetch;

    const steps: Array<TelemetryAiProgressStep> = [];
    const data: JSONObject = await postTelemetryAiStream({
      url: URL.fromString(
        "https://oneuptime.com/api/telemetry-exception/ai-explanation/1",
      ),
      headers: { tenantid: "project-1" },
      onStep: (step: TelemetryAiProgressStep) => {
        steps.push(step);
      },
    });

    expect(data).toEqual({ ok: true });
    expect(steps).toEqual([
      {
        id: TelemetryAiStepId.ReadException,
        status: TelemetryAiStepStatus.Done,
      },
      {
        id: TelemetryAiStepId.ReadTrace,
        status: TelemetryAiStepStatus.Done,
        detail: { count: 12, errorSpanCount: 2 },
      },
    ]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const init: RequestInit = fetchMock.mock.calls[0]![1] as RequestInit;
    expect(init.credentials).toBe("include");
    expect((init.headers as Record<string, string>)["Accept"]).toContain(
      TELEMETRY_AI_STREAM_CONTENT_TYPE,
    );
  });

  test("falls back cleanly when the server responds with plain application/json", async () => {
    globalThis.fetch = jest
      .fn<(...args: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValue(
        makeFetchResponse({
          contentType: "application/json",
          jsonBody: { explanation: { summary: "Done" } },
        }),
      ) as unknown as typeof globalThis.fetch;

    const data: JSONObject = await postTelemetryAiStream({
      url: URL.fromString(
        "https://oneuptime.com/api/telemetry-exception/ai-explanation/1",
      ),
      headers: {},
    });

    expect(data).toEqual({ explanation: { summary: "Done" } });
  });

  test("refreshes the session once on 401 and retries the streaming request", async () => {
    refreshSessionMock.mockResolvedValue(true);
    const fetchMock: Mock<(...args: Array<unknown>) => Promise<unknown>> = jest
      .fn<(...args: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValueOnce(
        makeFetchResponse({
          ok: false,
          status: 401,
          contentType: "application/json",
          jsonBody: { message: "Unauthorized" },
        }),
      )
      .mockResolvedValueOnce(
        makeFetchResponse({
          chunks: [
            `${JSON.stringify({ type: "result", data: { ok: true } })}\n`,
          ],
        }),
      );
    globalThis.fetch = fetchMock as unknown as typeof globalThis.fetch;

    const data: JSONObject = await postTelemetryAiStream({
      url: URL.fromString(
        "https://oneuptime.com/api/telemetry-exception/ai-explanation/1",
      ),
      headers: {},
    });

    expect(refreshSessionMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(data).toEqual({ ok: true });
  });

  test("turns a streamed error event into an HTTPErrorResponse preserving status and reference", async () => {
    globalThis.fetch = jest
      .fn<(...args: Array<unknown>) => Promise<unknown>>()
      .mockResolvedValue(
        makeFetchResponse({
          chunks: [
            `${JSON.stringify({
              type: "error",
              message: "AI is turned off for this project.",
              statusCode: 400,
              reference: "ref-999",
            })}\n`,
          ],
        }),
      ) as unknown as typeof globalThis.fetch;

    let caught: unknown;

    try {
      await postTelemetryAiStream({
        url: URL.fromString(
          "https://oneuptime.com/api/telemetry-exception/ai-explanation/1",
        ),
        headers: {},
      });
    } catch (err) {
      caught = err;
    }

    expect(caught).toBeInstanceOf(HTTPErrorResponse);
    const httpError: HTTPErrorResponse = caught as HTTPErrorResponse;
    expect(httpError.statusCode).toBe(400);
    expect((httpError.data as JSONObject)["message"]).toBe(
      "AI is turned off for this project.",
    );
    expect((httpError.data as JSONObject)[ERROR_REFERENCE_FIELD]).toBe(
      "ref-999",
    );
  });

  test("falls back to API.post when fetch is unavailable", async () => {
    globalThis.fetch = undefined as unknown as typeof globalThis.fetch;
    postMock.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, { ok: true }, {}),
    );

    const data: JSONObject = await postTelemetryAiStream({
      url: URL.fromString(
        "https://oneuptime.com/api/telemetry-exception/ai-explanation/1",
      ),
      headers: {},
    });

    expect(postMock).toHaveBeenCalledTimes(1);
    expect(data).toEqual({ ok: true });
  });

  test("identifies AbortError and canceled errors cleanly", () => {
    const abortErr: Error = new Error("Aborted");
    abortErr.name = "AbortError";

    expect(isTelemetryAiAbortError(abortErr)).toBe(true);
    expect(isTelemetryAiAbortError({ code: "ERR_CANCELED" })).toBe(true);
    expect(isTelemetryAiAbortError(new Error("Other"))).toBe(false);
    expect(isTelemetryAiAbortError(null)).toBe(false);
  });
});
