import {
  QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
  QueueUnavailableException,
} from "Common/Server/Infrastructure/QueueUnavailable";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import { sendTelemetryIngestionBudgetRefusal } from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetHttp";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import { CompatibleBodyError } from "./CompatibleBodyDecoding";

/*
 * Why a compatible endpoint could not take a request, as the status code
 * its client should be answered with - each endpoint words the body in its
 * own protocol's shape (plain text for Prometheus and Loki, HEC's
 * {"text", "code"}, Datadog's {"errors"}, Sentry's {"detail"}).
 *
 *   - 400, 413, 415: the request itself is wrong, and sending it again
 *     will not help. Every one of these clients drops the batch and logs
 *     the reason, rather than retrying it forever.
 *   - 503 with a Retry-After: the queue could not take it. Every one of
 *     them retries a 503, and clients that honour Retry-After wait the
 *     asked delay (QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS, #13079).
 *   - 429 with a Retry-After: OneUptime is catching up
 *     (TelemetryIngestShedding), as the ingest guard answers before a body
 *     is read (answerShed, #12291). Splunk HEC says "Server is busy" (a
 *     503) and remote write a 503, each with a Retry-After: Prometheus
 *     drops a batch answered 429 unless told to retry it.
 *
 * Anything else is a fault of ours, left to the error handler.
 */

export interface CompatibleIngestFailure {
  statusCode: number;
  message: string;
  retryAfterSeconds?: number | undefined;
}

// The queue could not take a translated batch (CompatibleIngestService).
export class CompatibleQueueUnavailableError extends Error {
  public readonly retryAfterSeconds: number;

  public constructor(
    retryAfterSeconds: number = QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
  ) {
    super("Telemetry queue unavailable. Please retry.");
    this.name = "CompatibleQueueUnavailableError";
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

// An error a translator throws for a body it cannot read (always a 400).
export interface CompatibleTranslatorError extends Error {
  statusCode?: number | undefined;
}

export default class CompatibleIngestFailureMapper {
  /*
   * A request refused while OneUptime catches up (TelemetryIngestShedError,
   * thrown by CompatibleIngestService before it queues any of it), answered
   * as the ingest guard answers one before its body is read: 429 with a
   * Retry-After (sendTelemetryIngestionBudgetRefusal), which the Datadog
   * Agent and Loki's clients retry after it, and for which Sentry's SDKs
   * pause. True once answered.
   */
  public static answerShed(data: {
    error: unknown;
    req: ExpressRequest;
    res: ExpressResponse;
    surface: TelemetryIngestSurface;
  }): boolean {
    if (!(data.error instanceof TelemetryIngestShedError)) {
      return false;
    }

    sendTelemetryIngestionBudgetRefusal({
      req: data.req,
      res: data.res,
      refusal: data.error.refusal,
      surface: data.surface,
    });

    return true;
  }

  /*
   * Answers a mapped failure once, setting Retry-After when the failure
   * carries a delay (such as a queue that cannot take the batch, #13079)
   * before handing off to `send` for the endpoint's protocol-native body.
   */
  public static answerFailure(
    res: ExpressResponse,
    failure: CompatibleIngestFailure,
    send: (res: ExpressResponse, failure: CompatibleIngestFailure) => void,
  ): void {
    if (res.headersSent) {
      return;
    }

    if (
      typeof failure.retryAfterSeconds === "number" &&
      Number.isFinite(failure.retryAfterSeconds) &&
      failure.retryAfterSeconds > 0
    ) {
      res.setHeader(
        "Retry-After",
        String(Math.ceil(failure.retryAfterSeconds)),
      );
    }

    send(res, failure);
  }

  public static fromError(
    error: unknown,
    translatorErrors: ReadonlyArray<new (...args: Array<never>) => Error>,
  ): CompatibleIngestFailure | null {
    if (error instanceof CompatibleQueueUnavailableError) {
      return {
        statusCode: 503,
        message: error.message,
        retryAfterSeconds: error.retryAfterSeconds,
      };
    }

    if (error instanceof QueueUnavailableException) {
      return {
        statusCode: 503,
        message: error.message,
        retryAfterSeconds:
          error.retryAfterSeconds ?? QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
      };
    }

    if (error instanceof CompatibleBodyError) {
      return { statusCode: error.statusCode, message: error.message };
    }

    for (const translatorError of translatorErrors) {
      if (error instanceof translatorError) {
        const statusCode: unknown = (error as CompatibleTranslatorError)
          .statusCode;

        return {
          statusCode:
            typeof statusCode === "number" &&
            statusCode >= 400 &&
            statusCode < 500
              ? statusCode
              : 400,
          message: error.message,
        };
      }
    }

    return null;
  }
}
