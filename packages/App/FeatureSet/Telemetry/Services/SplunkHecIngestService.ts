import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { TelemetryIngestionBudgetRefusal } from "Common/Types/Telemetry/TelemetryIngestionBudget";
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
import {
  HEC_HTTP_STATUS,
  HEC_RESPONSES,
  SplunkHecDefaults,
  SplunkHecResponseName,
} from "../Utils/Compatible/SplunkHec";
import CompatibleIngestService from "./CompatibleIngestService";

/*
 * Splunk's HTTP Event Collector: POST /services/collector[/event][/1.0]
 * and /services/collector/raw[/1.0], GET /services/collector/health (each
 * also under /telemetry). See SplunkHec for what an event becomes.
 *
 * Answered as HEC answers - {"text": "Success", "code": 0}, and HEC's own
 * codes and statuses for a body it refuses (no data, invalid data format
 * with the invalid-event-number, a missing or blank event field) - so a
 * client that reads HEC's answers reads these. A body whose JSON holds
 * more than COMPATIBLE_JSON_MAX_VALUES values is a 413, counted before it
 * is parsed (JsonElementCount). A batch of logs and metric events is
 * queued as two jobs, each counted against its own signal's ingestion
 * budget (CompatibleIngestService): the batch at the size of its body
 * decompressed, as an OTLP export is, shared out over the two by the
 * records each became. Indexer acknowledgement is not offered: a client
 * that asks for it gets no ackId.
 *
 * The token travels as HEC's own `Authorization: Splunk <token>`, as basic
 * auth (any username, the key as the password), as a bearer token or as an
 * x-oneuptime-token header.
 *
 * A body is read here, and decoded, counted, parsed and translated in a
 * translation thread (CompatibleTranslation), which says what HEC answers
 * a body it refuses.
 *
 * While OneUptime catches up (TelemetryIngestShedding), a batch is HEC's
 * "Server is busy" with a Retry-After (answerShed): before its body is
 * read when every signal it may carry is refused, and before any of it is
 * queued when one it holds is (#12291).
 */
export default class SplunkHecIngestService {
  public static setProductType(
    req: ExpressRequest,
    _res: ExpressResponse,
    next: NextFunction,
  ): void {
    (req as TelemetryRequest).productType = ProductType.Logs;
    next();
  }

  /*
   * A batch refused while OneUptime catches up: answered as Splunk answers
   * a HEC that cannot take more - 503, "Server is busy", code 9, which HEC
   * clients send again - with a Retry-After saying when (#12291).
   */
  public static answerShed(data: {
    res: ExpressResponse;
    refusal: TelemetryIngestionBudgetRefusal;
  }): void {
    if (data.res.headersSent) {
      return;
    }

    if (data.refusal.retryAfterSeconds) {
      data.res.setHeader("Retry-After", String(data.refusal.retryAfterSeconds));
    }

    SplunkHecIngestService.answer(data.res, "serverBusy");
  }

  // HEC's health check: no token needed, as in Splunk.
  public static health(_req: ExpressRequest, res: ExpressResponse): void {
    SplunkHecIngestService.answer(res, "healthy");
  }

  @CaptureSpan()
  public static async ingestEvents(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const body: CompatibleUndecodedBody =
        await CompatibleIngestBody.readUndecoded(req);

      const translation: CompatibleTranslationResult =
        await CompatibleTranslator.translate(
          {
            kind: CompatibleTranslationKind.SplunkHecEvents,
            encoding: body.encoding,
            defaults: SplunkHecIngestService.defaultsOf(req),
            serviceName: headerValueToString(
              req.headers["x-oneuptime-service-name"],
            ),
          },
          body.raw,
        );

      if (translation.splunkRefusal) {
        res
          .status(translation.splunkRefusal.httpStatus)
          .json(translation.splunkRefusal.body);
        return;
      }

      await CompatibleIngestService.enqueueStaged({
        req: req as TelemetryRequest,
        surface: TelemetryIngestSurface.SplunkHec,
        signals: translation.signals,
        ingestBytes: translation.ingestBytes,
      });

      SplunkHecIngestService.answer(res, "success");
    } catch (error) {
      SplunkHecIngestService.fail(error, res, next);
    }
  }

  @CaptureSpan()
  public static async ingestRaw(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const body: CompatibleUndecodedBody =
        await CompatibleIngestBody.readUndecoded(req);

      const translation: CompatibleTranslationResult =
        await CompatibleTranslator.translate(
          {
            kind: CompatibleTranslationKind.SplunkHecRaw,
            encoding: body.encoding,
            defaults: SplunkHecIngestService.defaultsOf(req),
            serviceName: headerValueToString(
              req.headers["x-oneuptime-service-name"],
            ),
          },
          body.raw,
        );

      if (translation.logCount === 0) {
        SplunkHecIngestService.answer(res, "noData");
        return;
      }

      await CompatibleIngestService.enqueueStaged({
        req: req as TelemetryRequest,
        surface: TelemetryIngestSurface.SplunkHec,
        signals: translation.signals,
        ingestBytes: translation.ingestBytes,
      });

      SplunkHecIngestService.answer(res, "success");
    } catch (error) {
      SplunkHecIngestService.fail(error, res, next);
    }
  }

  // ?host=&source=&sourcetype=&index=&time=: what an event leaves out.
  public static defaultsOf(req: ExpressRequest): SplunkHecDefaults {
    const query: Record<string, unknown> = (req.query || {}) as Record<
      string,
      unknown
    >;

    const read: (name: string) => string | undefined = (
      name: string,
    ): string | undefined => {
      const value: unknown = query[name];

      if (typeof value === "string") {
        return value;
      }

      if (Array.isArray(value) && typeof value[0] === "string") {
        return value[0];
      }

      return undefined;
    };

    return {
      host: read("host"),
      source: read("source"),
      sourcetype: read("sourcetype"),
      index: read("index"),
      time: read("time"),
    };
  }

  private static fail(
    error: unknown,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    if (error instanceof TelemetryIngestShedError) {
      SplunkHecIngestService.answerShed({ res: res, refusal: error.refusal });
      return;
    }

    const failure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(error, []);

    if (!failure) {
      next(error);
      return;
    }

    CompatibleIngestFailureMapper.answerFailure(
      res,
      failure,
      (response: ExpressResponse, mapped: CompatibleIngestFailure): void => {
        if (mapped.statusCode === 503) {
          SplunkHecIngestService.answer(response, "serverBusy");
          return;
        }

        // A body it cannot read: HEC's "Invalid data format", with why.
        response.status(mapped.statusCode).json({
          text: mapped.message,
          code: HEC_RESPONSES.invalidDataFormat.code,
        });
      },
    );
  }

  private static answer(
    res: ExpressResponse,
    name: SplunkHecResponseName,
  ): void {
    if (res.headersSent) {
      return;
    }

    res.status(HEC_HTTP_STATUS[name]).json({
      text: HEC_RESPONSES[name].text,
      code: HEC_RESPONSES[name].code,
    });
  }
}
