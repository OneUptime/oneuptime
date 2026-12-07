import {
  ExpressRequest,
  ExpressResponse,
  OneUptimeRequest,
} from "../../Express";
import logger, { getLogAttributesFromRequest } from "../../Logger";
import StatusCode from "../../../../Types/API/StatusCode";
import { isEmptyErrorPhrase } from "../../../../Types/Exception/ErrorMessageRule";
import Exception from "../../../../Types/Exception/Exception";
import {
  getUnexplainedServerErrorMessage,
  toErrorReference,
} from "../../../../Types/Exception/UnexplainedError";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import {
  TELEMETRY_AI_STREAM_CONTENT_TYPE,
  TelemetryAiProgressCallback,
  TelemetryAiProgressStep,
  TelemetryAiStreamEvent,
  upsertTelemetryAiProgressStep,
} from "../../../../Types/Telemetry/TelemetryAiProgress";

/*
 * OPT-IN NDJSON PROGRESS STREAM FOR TELEMETRY AI ROUTES.
 *
 * Callers that accept application/x-ndjson (or pass ?stream=true) receive one
 * JSON line per real backend step as it starts and finishes, followed by a
 * final result (or error) line. Callers that do not ask for a stream receive
 * the route's existing JSON response untouched.
 */

export function wantsTelemetryAiStream(req: ExpressRequest): boolean {
  const queryStream: unknown = req.query?.["stream"];

  if (queryStream === "true" || queryStream === "1") {
    return true;
  }

  const acceptHeader: unknown =
    req.headers?.["accept"] || req.headers?.["Accept"];

  if (typeof acceptHeader === "string") {
    return acceptHeader
      .toLowerCase()
      .includes(TELEMETRY_AI_STREAM_CONTENT_TYPE);
  }

  return false;
}

function describeStreamError(
  req: ExpressRequest,
  err: unknown,
): { message: string; statusCode: number; reference?: string | undefined } {
  if (err instanceof Exception) {
    const status: number =
      StatusCode.isValidStatusCode(err.code) && err.code >= 400
        ? err.code
        : 500;
    const rawMessage: string = (err.message || "").trim();

    if (rawMessage && !isEmptyErrorPhrase(rawMessage)) {
      return {
        message: rawMessage,
        statusCode: status,
      };
    }

    const request: OneUptimeRequest = req as OneUptimeRequest;
    const reference: string | null = toErrorReference(request?.requestId);

    return {
      message: getUnexplainedServerErrorMessage(reference),
      statusCode: status,
      ...(reference ? { reference } : {}),
    };
  }

  const request: OneUptimeRequest = req as OneUptimeRequest;
  const reference: string | null = toErrorReference(request?.requestId);

  logger.error(
    `Telemetry AI stream failed${reference ? ` (reference ${reference})` : ""}: ${err instanceof Error ? err.message : String(err)}`,
    getLogAttributesFromRequest(request),
  );

  return {
    message: getUnexplainedServerErrorMessage(reference),
    statusCode: 500,
    ...(reference ? { reference } : {}),
  };
}

export async function runTelemetryAiStream(data: {
  req: ExpressRequest;
  res: ExpressResponse;
  run: (emitStep: TelemetryAiProgressCallback) => Promise<JSONObject>;
}): Promise<void> {
  const { req, res, run } = data;
  let closed: boolean = false;
  let steps: Array<TelemetryAiProgressStep> = [];

  const markClosed: () => void = (): void => {
    closed = true;
  };

  if (typeof req.on === "function") {
    req.on("close", markClosed);
  }

  res.status(200);
  res.setHeader(
    "Content-Type",
    `${TELEMETRY_AI_STREAM_CONTENT_TYPE}; charset=utf-8`,
  );
  res.setHeader("Cache-Control", "no-cache, no-store, no-transform");
  // Tell Nginx and reverse proxies not to buffer progress lines until res.end().
  res.setHeader("X-Accel-Buffering", "no");

  if (typeof res.flushHeaders === "function") {
    res.flushHeaders();
  }

  const writeEvent: (event: TelemetryAiStreamEvent) => void = (
    event: TelemetryAiStreamEvent,
  ): void => {
    if (closed || res.writableEnded) {
      return;
    }

    try {
      res.write(`${JSON.stringify(event)}\n`);
    } catch {
      closed = true;
    }
  };

  const emitStep: TelemetryAiProgressCallback = (
    step: TelemetryAiProgressStep,
  ): void => {
    steps = upsertTelemetryAiProgressStep(steps, step);
    writeEvent({ type: "step", step });
  };

  try {
    const payload: JSONObject = await run(emitStep);

    writeEvent({
      type: "result",
      data: {
        ...payload,
        steps: steps as unknown as JSONArray,
      },
    });
  } catch (err) {
    const errorInfo: {
      message: string;
      statusCode: number;
      reference?: string | undefined;
    } = describeStreamError(req, err);

    writeEvent({
      type: "error",
      message: errorInfo.message,
      statusCode: errorInfo.statusCode,
      ...(errorInfo.reference ? { reference: errorInfo.reference } : {}),
    });
  } finally {
    if (typeof req.off === "function") {
      req.off("close", markClosed);
    }

    if (!res.writableEnded) {
      res.end();
    }
  }
}
