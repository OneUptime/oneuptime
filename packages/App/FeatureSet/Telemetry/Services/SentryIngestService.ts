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
} from "../Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator from "../Utils/Compatible/CompatibleTranslationPool";
import { SentryEnvelopeError } from "../Utils/Compatible/SentryEnvelope";
import CompatibleIngestService from "./CompatibleIngestService";

/*
 * Sentry's ingest API: POST /sentry/api/<n>/envelope/ and
 * /sentry/api/<n>/store/ (and under /telemetry), where a DSN of
 * https://<key>@<host>/telemetry/sentry/<n> makes every Sentry SDK send.
 * See SentryEnvelope for what an error, a transaction, a log, a cron
 * check-in, feedback or a profile becomes.
 *
 * Answered as Sentry answers: 200 with the event's {"id"}, 400 with a
 * {"detail"} for a body that is not an envelope or an event, 413 for one
 * whose JSON holds more than COMPATIBLE_JSON_MAX_VALUES values (counted
 * before it is parsed) - the SDK drops either - and 503 with a Retry-After
 * when the queue cannot take it (#13079). While OneUptime catches up, a
 * request is 429 with a
 * Retry-After, for which the SDK pauses: before its body is read when
 * every signal it may carry is refused (TelemetryIngestRouteOptions), and
 * before any of it is queued when one it holds is (#12291). An
 * envelope's spans, logs and profiles are queued as separate jobs, each
 * counted against its own signal's ingestion budget
 * (CompatibleIngestService) at the size of the items it came from,
 * decompressed: its profiles against the profiles budget, its check-ins
 * and feedback against the logs one, and its attachments, replays and
 * sessions, which are not kept, against none.
 *
 * The key is the DSN's public key: server SDKs send it in X-Sentry-Auth,
 * browser SDKs as ?sentry_key= (a simple request, so no CORS preflight),
 * and a browser app's DSN carries a Browser ingestion key - this is the
 * one compatible surface a browser key may write to.
 *
 * A body is read here, and decoded, counted, parsed and translated in a
 * translation thread (CompatibleTranslation), which says the event's id.
 */
export default class SentryIngestService {
  public static setProductType(
    req: ExpressRequest,
    _res: ExpressResponse,
    next: NextFunction,
  ): void {
    (req as TelemetryRequest).productType = ProductType.Traces;
    next();
  }

  /*
   * An envelope: one limit for its header lines and items together, each
   * signal counted at the bytes of the items it came from.
   */
  @CaptureSpan()
  public static async ingestEnvelope(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      await SentryIngestService.translateAndQueue(
        req,
        res,
        CompatibleTranslationKind.SentryEnvelope,
      );
    } catch (error) {
      SentryIngestService.fail(error, req, res, next);
    }
  }

  /*
   * A store event: its JSON values counted before it is parsed, and one
   * event, which becomes a span or a log record, counted at all of the body.
   */
  @CaptureSpan()
  public static async ingestStoreEvent(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      await SentryIngestService.translateAndQueue(
        req,
        res,
        CompatibleTranslationKind.SentryStoreEvent,
      );
    } catch (error) {
      SentryIngestService.fail(error, req, res, next);
    }
  }

  private static async translateAndQueue(
    req: ExpressRequest,
    res: ExpressResponse,
    kind:
      | CompatibleTranslationKind.SentryEnvelope
      | CompatibleTranslationKind.SentryStoreEvent,
  ): Promise<void> {
    const body: CompatibleUndecodedBody =
      await CompatibleIngestBody.readUndecoded(req);

    const translation: CompatibleTranslationResult =
      await CompatibleTranslator.translate(
        {
          kind: kind,
          encoding: body.encoding,
          serviceName: SentryIngestService.serviceNameOf(req),
        },
        body.raw,
      );

    await CompatibleIngestService.enqueueStaged({
      req: req as TelemetryRequest,
      surface: TelemetryIngestSurface.Sentry,
      signals: translation.signals,
      ingestBytes: translation.ingestBytes,
    });

    SentryIngestService.answer(res, translation.eventId);
  }

  private static answer(
    res: ExpressResponse,
    eventId: string | null | undefined,
  ): void {
    if (res.headersSent) {
      return;
    }

    res.status(200).json(eventId ? { id: eventId } : {});
  }

  private static serviceNameOf(req: ExpressRequest): string | undefined {
    return headerValueToString(req.headers["x-oneuptime-service-name"]);
  }

  private static fail(
    error: unknown,
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    if (
      CompatibleIngestFailureMapper.answerShed({
        error: error,
        req: req,
        res: res,
        surface: TelemetryIngestSurface.Sentry,
      })
    ) {
      return;
    }

    const failure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(error, [SentryEnvelopeError]);

    if (!failure) {
      next(error);
      return;
    }

    CompatibleIngestFailureMapper.answerFailure(
      res,
      failure,
      (response: ExpressResponse, mapped: CompatibleIngestFailure): void => {
        response.status(mapped.statusCode).json({ detail: mapped.message });
      },
    );
  }
}
