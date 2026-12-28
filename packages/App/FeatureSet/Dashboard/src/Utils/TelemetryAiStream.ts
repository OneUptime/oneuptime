import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Headers from "Common/Types/API/Headers";
import URL from "Common/Types/API/URL";
import { ERROR_REFERENCE_FIELD } from "Common/Types/Exception/UnexplainedError";
import { JSONObject } from "Common/Types/JSON";
import {
  readTelemetryAiStreamEvent,
  TELEMETRY_AI_STREAM_CONTENT_TYPE,
  TelemetryAiProgressCallback,
  TelemetryAiStreamEvent,
} from "Common/Types/Telemetry/TelemetryAiProgress";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * CLIENT TRANSPORT FOR STREAMING TELEMETRY AI ROUTES.
 *
 * Sends a POST with Accept: application/x-ndjson, application/json so the
 * server streams real-time step progress events as each database / telemetry
 * query and LLM call runs. Automatically refreshes an expired session once on
 * 401 (matching BaseAPI), falls back cleanly to plain JSON answers if a proxy
 * or older backend returns application/json, and falls back to API.post in
 * environments without streaming fetch (such as unit tests that mock API.post).
 * Either way the request names the project it is for: it sends
 * ModelAPI.getCommonHeaders()'s tenant header itself, beside the caller's
 * headers.
 */

export interface TelemetryAiStreamRequestOptions {
  url: URL;
  headers: Headers;
  data?: JSONObject | undefined;
  signal?: AbortSignal | undefined;
  onStep?: TelemetryAiProgressCallback | undefined;
}

export function isTelemetryAiAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") {
    return false;
  }

  const record: { name?: unknown; code?: unknown } = err as {
    name?: unknown;
    code?: unknown;
  };

  return record.name === "AbortError" || record.code === "ERR_CANCELED";
}

function buildErrorFromEvent(event: {
  message: string;
  statusCode?: number | undefined;
  reference?: string | undefined;
}): HTTPErrorResponse {
  const payload: JSONObject = {};

  if (event.message) {
    payload["message"] = event.message;
  }

  if (event.reference) {
    payload[ERROR_REFERENCE_FIELD] = event.reference;
  }

  return new HTTPErrorResponse(event.statusCode || 500, payload, {});
}

async function parseErrorResponse(
  response: globalThis.Response,
): Promise<HTTPErrorResponse> {
  let payload: JSONObject = {};

  try {
    const text: string = await response.text();

    if (text.trim()) {
      const parsed: unknown = JSON.parse(text);

      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        payload = parsed as JSONObject;
      }
    }
  } catch {
    // Empty or non-JSON error body: API.getFriendlyMessage handles it by status.
  }

  return new HTTPErrorResponse(response.status || 500, payload, {});
}

async function readNdjsonStream(
  body: ReadableStream<Uint8Array>,
  onStep?: TelemetryAiProgressCallback | undefined,
): Promise<JSONObject> {
  const reader: ReadableStreamDefaultReader<Uint8Array> = body.getReader();
  const decoder: TextDecoder = new TextDecoder();
  let buffer: string = "";
  let resultData: JSONObject | null = null;
  let streamError: HTTPErrorResponse | null = null;

  const processLine: (rawLine: string) => void = (rawLine: string): void => {
    const trimmed: string = rawLine.trim();

    if (!trimmed) {
      return;
    }

    let parsed: unknown;

    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return;
    }

    const event: TelemetryAiStreamEvent | null =
      readTelemetryAiStreamEvent(parsed);

    if (!event) {
      return;
    }

    if (event.type === "step") {
      onStep?.(event.step);
    } else if (event.type === "result") {
      resultData = event.data;
    } else if (event.type === "error") {
      streamError = buildErrorFromEvent(event);
    }
  };

  try {
    while (true) {
      const { done, value } = await reader.read();

      if (done) {
        break;
      }

      if (value) {
        buffer += decoder.decode(value, { stream: true });

        let newlineIndex: number = buffer.indexOf("\n");

        while (newlineIndex !== -1) {
          const line: string = buffer.slice(0, newlineIndex);
          buffer = buffer.slice(newlineIndex + 1);
          processLine(line);
          newlineIndex = buffer.indexOf("\n");
        }
      }
    }

    buffer += decoder.decode();

    if (buffer.trim()) {
      processLine(buffer);
    }
  } finally {
    reader.releaseLock();
  }

  if (streamError) {
    throw streamError;
  }

  if (!resultData) {
    throw new HTTPErrorResponse(500, {}, {});
  }

  return resultData;
}

function canUseStreamingFetch(): boolean {
  return (
    typeof globalThis.fetch === "function" && typeof TextDecoder !== "undefined"
  );
}

async function sendStreamingFetch(
  options: TelemetryAiStreamRequestOptions,
  hasRefreshedSession: boolean,
): Promise<globalThis.Response> {
  const response: globalThis.Response = await globalThis.fetch(
    options.url.toString(),
    {
      method: "POST",
      credentials: "include",
      headers: {
        "Content-Type": "application/json",
        Accept: `${TELEMETRY_AI_STREAM_CONTENT_TYPE}, application/json`,
        ...ModelAPI.getCommonHeaders(),
        ...options.headers,
      },
      body: JSON.stringify(options.data || {}),
      ...(options.signal ? { signal: options.signal } : {}),
    },
  );

  if (
    response.status === 401 &&
    !hasRefreshedSession &&
    typeof API.refreshSession === "function"
  ) {
    const refreshed: boolean = await API.refreshSession();

    if (refreshed) {
      return await sendStreamingFetch(options, true);
    }
  }

  return response;
}

export async function postTelemetryAiStream(
  options: TelemetryAiStreamRequestOptions,
): Promise<JSONObject> {
  if (!canUseStreamingFetch()) {
    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post({
        url: options.url,
        data: options.data || {},
        headers: { ...ModelAPI.getCommonHeaders(), ...options.headers },
      });

    if (response instanceof HTTPErrorResponse) {
      throw response;
    }

    return response.data as JSONObject;
  }

  const response: globalThis.Response = await sendStreamingFetch(
    options,
    false,
  );

  if (!response.ok) {
    throw await parseErrorResponse(response);
  }

  const contentType: string = (
    response.headers.get("content-type") || ""
  ).toLowerCase();

  if (contentType.includes(TELEMETRY_AI_STREAM_CONTENT_TYPE) && response.body) {
    return await readNdjsonStream(response.body, options.onStep);
  }

  const json: unknown = await response.json();

  if (!json || typeof json !== "object" || Array.isArray(json)) {
    throw new HTTPErrorResponse(500, {}, {});
  }

  return json as JSONObject;
}
