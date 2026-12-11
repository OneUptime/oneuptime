import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import CompatibleIngestBody, {
  CompatibleUndecodedBody,
} from "../Utils/Compatible/CompatibleIngestBody";
import CompatibleIngestFailureMapper, {
  CompatibleIngestFailure,
} from "../Utils/Compatible/CompatibleIngestFailure";
import {
  CompatibleTranslationKind,
  CompatibleTranslationResult,
  LOKI_LIMITS,
} from "../Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator from "../Utils/Compatible/CompatibleTranslationPool";
import { LokiPushError } from "../Utils/Compatible/LokiPush";
import CompatibleIngestService from "./CompatibleIngestService";

/*
 * Loki's push API: POST /loki/api/v1/push (and under /telemetry). See
 * LokiPush for what a stream becomes.
 *
 * A protobuf push (Content-Type application/x-protobuf) is snappy-
 * compressed whether or not it says so, as Loki reads it; anything else is
 * read as JSON, gzip or deflate undone. A Content-Encoding of snappy says
 * nothing more, as in Loki (pkg/loghttp/push): Grafana Alloy and Vector
 * send it with every protobuf push, so its snappy is undone once, never
 * twice, and a JSON body that names it is read as it is.
 *
 * Answered as Loki answers, so a client retries only what it should:
 *
 *   - 204 once the entries are queued;
 *   - 400 with the reason as plain text for a body that cannot be read;
 *   - 413 for a push over LOKI_PUSH_MAX_BYTES as sent or decompressed, or
 *     one that holds more than LOKI_PUSH_MAX_ELEMENTS streams, entries,
 *     labels and structured metadata (or, in JSON, more than
 *     COMPATIBLE_JSON_MAX_VALUES values) - counted before it is decoded;
 *   - 503 with a Retry-After when the queue cannot take it (#13079);
 *   - 429 with a Retry-After while OneUptime catches up
 *     (TelemetryIngestShedding): before the body is read, by the guard, or
 *     before anything is queued, as the guard answers it (#12291).
 *
 * Promtail, Alloy and Vector drop a batch answered 400 or 413 and log why
 * (Alloy counts a 413 as batch_too_large), and retry a 429 or a 5xx;
 * Fluent Bit drops a 400 and retries anything else. The key's own
 * refusals come from the TelemetryIngest guard before the body is read:
 * 401 for a missing or unknown key, 403 for a used-up daily budget, 429
 * for a rate.
 *
 * The key travels as the client's basic_auth (any username, the key as the
 * password) or bearer_token, or as an x-oneuptime-token header.
 *
 * The body is read here, and decoded and translated in a translation
 * thread (CompatibleTranslation).
 *
 * INGESTION BUDGETS
 *
 * The door checked the logs budget without sizing the body (a deferred
 * surface); the push is counted at the size of its body decompressed - the
 * protobuf once its snappy is undone, or the JSON as read - as an OTLP
 * export is, and that same number is what the worker shares out over the
 * services, teams and labels of the batch.
 */

export default class LokiIngestService {
  public static setProductType(
    req: ExpressRequest,
    _res: ExpressResponse,
    next: NextFunction,
  ): void {
    (req as TelemetryRequest).productType = ProductType.Logs;
    next();
  }

  public static isProtobuf(contentType: string | undefined): boolean {
    const mediaType: string = (contentType || "")
      .split(";")[0]!
      .trim()
      .toLowerCase();

    return (
      mediaType === "application/x-protobuf" ||
      mediaType === "application/protobuf"
    );
  }

  @CaptureSpan()
  public static async ingest(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      /*
       * Its Content-Encoding is undone where it is translated - except
       * snappy, which Loki reads as saying nothing (a protobuf push's snappy
       * is undone there all the same).
       */
      const body: CompatibleUndecodedBody =
        await CompatibleIngestBody.readUndecoded(req, { limits: LOKI_LIMITS });

      const translation: CompatibleTranslationResult =
        await CompatibleTranslator.translate(
          {
            kind: CompatibleTranslationKind.LokiPush,
            encoding: body.encoding,
            isProtobuf: LokiIngestService.isProtobuf(
              headerValueToString(req.headers["content-type"]),
            ),
            serviceName: headerValueToString(
              req.headers["x-oneuptime-service-name"],
            ),
          },
          body.raw,
        );

      await CompatibleIngestService.enqueueStaged({
        req: req as TelemetryRequest,
        surface: TelemetryIngestSurface.Loki,
        signals: translation.signals,
        ingestBytes: translation.ingestBytes,
      });

      res.status(204).end();
    } catch (error) {
      if (
        CompatibleIngestFailureMapper.answerShed({
          error: error,
          req: req,
          res: res,
          surface: TelemetryIngestSurface.Loki,
        })
      ) {
        return;
      }

      const failure: CompatibleIngestFailure | null =
        CompatibleIngestFailureMapper.fromError(error, [LokiPushError]);

      if (failure) {
        CompatibleIngestFailureMapper.answerFailure(
          res,
          failure,
          (
            response: ExpressResponse,
            mapped: CompatibleIngestFailure,
          ): void => {
            response
              .status(mapped.statusCode)
              .type("text/plain")
              .send(mapped.message);
          },
        );

        return;
      }

      next(error);
    }
  }
}
