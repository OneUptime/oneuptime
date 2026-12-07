import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import { EventEmitter } from "events";
import {
  ExpressRequest,
  ExpressResponse,
} from "../../../../../Server/Utils/Express";
import {
  runTelemetryAiStream,
  wantsTelemetryAiStream,
} from "../../../../../Server/Utils/AI/TelemetryAi/TelemetryAiStream";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import {
  TELEMETRY_AI_STREAM_CONTENT_TYPE,
  TelemetryAiProgressCallback,
  TelemetryAiStepId,
  TelemetryAiStepStatus,
} from "../../../../../Types/Telemetry/TelemetryAiProgress";

interface MockStreamResponse {
  res: ExpressResponse;
  headers: Record<string, string>;
  chunks: Array<string>;
  statusCode: number | undefined;
  flushHeadersMock: Mock<() => void>;
  endMock: Mock<() => void>;
}

function createMockResponse(): MockStreamResponse {
  const headers: Record<string, string> = {};
  const chunks: Array<string> = [];
  const flushHeadersMock: Mock<() => void> = jest.fn<() => void>();
  const state: { statusCode: number | undefined; ended: boolean } = {
    statusCode: undefined,
    ended: false,
  };
  const endMock: Mock<() => void> = jest.fn<() => void>((): void => {
    state.ended = true;
  });

  const res: ExpressResponse = {
    status: (code: number) => {
      state.statusCode = code;
      return res;
    },
    setHeader: (name: string, value: string) => {
      headers[name.toLowerCase()] = value;
      return res;
    },
    flushHeaders: flushHeadersMock,
    write: (chunk: string) => {
      chunks.push(chunk);
      return true;
    },
    end: endMock,
    get writableEnded(): boolean {
      return state.ended;
    },
  } as unknown as ExpressResponse;

  return {
    res,
    headers,
    chunks,
    get statusCode() {
      return state.statusCode;
    },
    flushHeadersMock,
    endMock,
  };
}

function createMockRequest(
  overrides: Record<string, unknown> = {},
): ExpressRequest & EventEmitter {
  const emitter: EventEmitter = new EventEmitter();

  return Object.assign(emitter, {
    headers: {},
    query: {},
    method: "POST",
    originalUrl: "/api/telemetry-exception/ai-explanation/1",
    ...overrides,
  }) as unknown as ExpressRequest & EventEmitter;
}

describe("TelemetryAiStream", () => {
  test("detects streaming opt-in via Accept header or stream query param", () => {
    expect(
      wantsTelemetryAiStream(
        createMockRequest({
          headers: {
            accept: `${TELEMETRY_AI_STREAM_CONTENT_TYPE}, application/json`,
          },
        }),
      ),
    ).toBe(true);
    expect(
      wantsTelemetryAiStream(createMockRequest({ query: { stream: "true" } })),
    ).toBe(true);
    expect(
      wantsTelemetryAiStream(createMockRequest({ query: { stream: "1" } })),
    ).toBe(true);
    expect(
      wantsTelemetryAiStream(
        createMockRequest({ headers: { accept: "application/json" } }),
      ),
    ).toBe(false);
    expect(wantsTelemetryAiStream(createMockRequest())).toBe(false);
  });

  test("streams NDJSON step events with proxy anti-buffering headers and final result", async () => {
    const req: ExpressRequest & EventEmitter = createMockRequest();
    const mock: MockStreamResponse = createMockResponse();

    await runTelemetryAiStream({
      req,
      res: mock.res,
      run: async (emitStep: TelemetryAiProgressCallback) => {
        emitStep({
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        });
        emitStep({
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Done,
        });
        emitStep({
          id: TelemetryAiStepId.ReadDeploys,
          status: TelemetryAiStepStatus.Done,
          detail: { count: 2 },
        });

        return { ok: true };
      },
    });

    expect(mock.statusCode).toBe(200);
    expect(mock.headers["content-type"]).toBe(
      `${TELEMETRY_AI_STREAM_CONTENT_TYPE}; charset=utf-8`,
    );
    expect(mock.headers["cache-control"]).toBe(
      "no-cache, no-store, no-transform",
    );
    expect(mock.headers["x-accel-buffering"]).toBe("no");
    expect(mock.flushHeadersMock).toHaveBeenCalledTimes(1);
    expect(mock.endMock).toHaveBeenCalledTimes(1);

    const events: Array<Record<string, unknown>> = mock.chunks.map(
      (chunk: string) => {
        expect(chunk.endsWith("\n")).toBe(true);
        return JSON.parse(chunk.trim()) as Record<string, unknown>;
      },
    );

    expect(events).toEqual([
      {
        type: "step",
        step: {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        },
      },
      {
        type: "step",
        step: {
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Done,
        },
      },
      {
        type: "step",
        step: {
          id: TelemetryAiStepId.ReadDeploys,
          status: TelemetryAiStepStatus.Done,
          detail: { count: 2 },
        },
      },
      {
        type: "result",
        data: {
          ok: true,
          steps: [
            {
              id: TelemetryAiStepId.ReadException,
              status: TelemetryAiStepStatus.Done,
            },
            {
              id: TelemetryAiStepId.ReadDeploys,
              status: TelemetryAiStepStatus.Done,
              detail: { count: 2 },
            },
          ],
        },
      },
    ]);
  });

  test("emits a structured error event when a known Exception is thrown mid-stream", async () => {
    const req: ExpressRequest & EventEmitter = createMockRequest();
    const mock: MockStreamResponse = createMockResponse();

    await runTelemetryAiStream({
      req,
      res: mock.res,
      run: async (emitStep: TelemetryAiProgressCallback) => {
        emitStep({
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        });
        throw new BadDataException("AI is turned off for this project.");
      },
    });

    const events: Array<Record<string, unknown>> = mock.chunks.map(
      (chunk: string) => {
        return JSON.parse(chunk.trim()) as Record<string, unknown>;
      },
    );

    expect(events[events.length - 1]).toEqual({
      type: "error",
      message: "AI is turned off for this project.",
      statusCode: 400,
    });
    expect(mock.endMock).toHaveBeenCalledTimes(1);
  });

  test("emits a safe unexplained error with reference for unexpected crashes", async () => {
    const req: ExpressRequest & EventEmitter = createMockRequest({
      requestId: "abcdef12-3456-4789-8000-000000000000",
    });
    const mock: MockStreamResponse = createMockResponse();

    await runTelemetryAiStream({
      req,
      res: mock.res,
      run: async () => {
        throw new Error("internal database socket reset");
      },
    });

    const errorEvent: Record<string, unknown> = JSON.parse(
      mock.chunks[0]!.trim(),
    ) as Record<string, unknown>;

    expect(errorEvent["type"]).toBe("error");
    expect(errorEvent["statusCode"]).toBe(500);
    expect(errorEvent["reference"]).toBe("abcdef12");
    expect(String(errorEvent["message"])).not.toContain(
      "internal database socket reset",
    );
  });

  test("stops writing cleanly once the client closes the connection", async () => {
    const req: ExpressRequest & EventEmitter = createMockRequest();
    const mock: MockStreamResponse = createMockResponse();

    await runTelemetryAiStream({
      req,
      res: mock.res,
      run: async (emitStep: TelemetryAiProgressCallback) => {
        emitStep({
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Running,
        });
        req.emit("close");
        emitStep({
          id: TelemetryAiStepId.ReadException,
          status: TelemetryAiStepStatus.Done,
        });

        return { ok: true };
      },
    });

    expect(mock.chunks).toHaveLength(1);
    expect(mock.endMock).toHaveBeenCalledTimes(1);
  });
});
