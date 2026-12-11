import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import TelemetryIngestionKeyLastUsed from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyLastUsed";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { TelemetryIngestionBudgetRefusal } from "Common/Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import { drainCloudStreamBody } from "../Utils/CloudStreamBody";
import CompatibleIngestBody, {
  CompatibleUndecodedBody,
} from "../Utils/Compatible/CompatibleIngestBody";
import CompatibleIngestFailureMapper, {
  CompatibleIngestFailure,
} from "../Utils/Compatible/CompatibleIngestFailure";
import {
  CompatibleTranslationKind,
  CompatibleTranslationResult,
  PROMETHEUS_REMOTE_WRITE_LIMITS,
  PrometheusRemoteWriteOutcome,
} from "../Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator from "../Utils/Compatible/CompatibleTranslationPool";
import PrometheusRemoteWrite, {
  PrometheusRemoteWriteError,
  PrometheusRemoteWriteVersion,
} from "../Utils/Compatible/PrometheusRemoteWrite";
import CompatibleIngestService from "./CompatibleIngestService";

/*
 * Prometheus remote write: POST /prometheus/api/v1/write (and under
 * /telemetry). See PrometheusRemoteWrite for what a series becomes.
 *
 * Answered as the remote write specifications ask, so a sender retries
 * only what it should:
 *
 *   - 204 once the samples are queued;
 *   - 400 for a body that is not a write request (a sender drops it, it
 *     would never be accepted), and for a partial write: data neither
 *     version allows is refused, the rest is queued, and the answer's text
 *     says what was refused;
 *   - 413 for a body over PROMETHEUS_REMOTE_WRITE_MAX_BYTES as sent or
 *     decompressed, or one that holds more than
 *     PROMETHEUS_REMOTE_WRITE_MAX_ELEMENTS series, labels and samples;
 *   - 415 for a proto or a content coding this endpoint does not read, with
 *     Accept and Accept-Encoding saying what it does (2.0);
 *   - 503 with a Retry-After when the queue cannot take it (a sender
 *     retries after the delay, #13079), and when it was refused while
 *     OneUptime catches up (TelemetryIngestShedding, answerShed) - not a
 *     429, which Prometheus drops unless queue_config's retry_on_http_429
 *     is set.
 *
 * The key's own refusals come from the TelemetryIngest guard before the
 * body is read: 401 for a missing or unknown key, 403 for a used-up daily
 * budget (retrying cannot help until it resets), 429 with Retry-After for
 * a rate - and, while OneUptime catches up, the 503 with a Retry-After
 * above (#12659). A 2.0 request is told how many samples, histograms and
 * exemplars were written, in the X-Prometheus-Remote-Write-*-Written
 * headers.
 *
 * The key travels as remote write's own `authorization` (Bearer) or
 * `basic_auth` settings, or as an x-oneuptime-token header.
 *
 * The body is read here, and decoded and translated in a translation
 * thread (CompatibleTranslation), which says what was written and refused.
 *
 * INGESTION BUDGETS
 *
 * The door checked the budget without sizing the body (a deferred
 * surface); the request is counted at the size of its body once its
 * snappy compression is undone - "bytes are counted decompressed", as an
 * OTLP export is - and that same number is what the worker shares out
 * over the services, teams and labels of the batch.
 */

// What a 415 says this endpoint reads (remote write 2.0's Accept headers).
export const PROMETHEUS_REMOTE_WRITE_ACCEPT: string =
  "application/x-protobuf;proto=prometheus.WriteRequest, application/x-protobuf;proto=io.prometheus.write.v2.Request";

export default class PrometheusRemoteWriteIngestService {
  public static setProductType(
    req: ExpressRequest,
    _res: ExpressResponse,
    next: NextFunction,
  ): void {
    (req as TelemetryRequest).productType = ProductType.Metrics;
    next();
  }

  /*
   * A request refused while OneUptime catches up (TelemetryIngestShedding):
   * 503 with a Retry-After and the refusal's words, as text like every
   * answer here. The ingest guard answers so before the body is read (the
   * route's answerShed, #12659), and the enqueue before any of it is
   * queued (TelemetryIngestShedError, #12291). Not a 429: Prometheus
   * retries a 5xx, and drops a batch answered 429 unless queue_config's
   * retry_on_http_429 is set.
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

    PrometheusRemoteWriteIngestService.answer(
      data.res,
      503,
      data.refusal.message,
    );
  }

  @CaptureSpan()
  public static async ingest(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      const version: PrometheusRemoteWriteVersion | null =
        PrometheusRemoteWrite.versionOf(
          headerValueToString(req.headers["content-type"]),
        );

      if (version === null) {
        drainCloudStreamBody(req);
        PrometheusRemoteWriteIngestService.unsupported(
          res,
          "Unsupported remote write proto. Send prometheus.WriteRequest (remote write 1.0) or io.prometheus.write.v2.Request (2.0).",
        );
        return;
      }

      const body: CompatibleUndecodedBody =
        await CompatibleIngestBody.readUndecoded(req, {
          limits: PROMETHEUS_REMOTE_WRITE_LIMITS,
        });

      const translation: CompatibleTranslationResult =
        await CompatibleTranslator.translate(
          {
            kind: CompatibleTranslationKind.PrometheusRemoteWrite,
            encoding: body.encoding,
            version: version,
            serviceName: headerValueToString(
              req.headers["x-oneuptime-service-name"],
            ),
          },
          body.raw,
        );

      const outcome: PrometheusRemoteWriteOutcome | undefined =
        translation.prometheus;

      if (!outcome) {
        throw new Error("A remote write translation said nothing it wrote.");
      }

      await CompatibleIngestService.enqueueStaged({
        req: req as TelemetryRequest,
        surface: TelemetryIngestSurface.PrometheusRemoteWrite,
        signals: translation.signals,
        ingestBytes: translation.ingestBytes,
      });

      if (version === PrometheusRemoteWriteVersion.V2) {
        PrometheusRemoteWriteIngestService.setWrittenHeaders(res, outcome);
      }

      if (outcome.refused) {
        /*
         * What was accepted is queued, so the key was used: stamped here,
         * as the guard stamps it only on a success.
         */
        const policy: TelemetryRequest["ingestionKeyPolicy"] | undefined = (
          req as Partial<TelemetryRequest>
        ).ingestionKeyPolicy;

        if (policy && outcome.hasMetrics) {
          TelemetryIngestionKeyLastUsed.stamp(policy);
        }

        PrometheusRemoteWriteIngestService.answer(res, 400, outcome.refused);
        return;
      }

      res.status(204).end();
    } catch (error) {
      if (error instanceof TelemetryIngestShedError) {
        PrometheusRemoteWriteIngestService.answerShed({
          res: res,
          refusal: error.refusal,
        });
        return;
      }

      const failure: CompatibleIngestFailure | null =
        CompatibleIngestFailureMapper.fromError(error, [
          PrometheusRemoteWriteError,
        ]);

      if (failure) {
        CompatibleIngestFailureMapper.answerFailure(
          res,
          failure,
          (
            response: ExpressResponse,
            mapped: CompatibleIngestFailure,
          ): void => {
            if (mapped.statusCode === 415) {
              PrometheusRemoteWriteIngestService.unsupported(
                response,
                mapped.message,
              );
              return;
            }

            PrometheusRemoteWriteIngestService.answer(
              response,
              mapped.statusCode,
              mapped.message,
            );
          },
        );
        return;
      }

      next(error);
    }
  }

  // Remote write 2.0's count of what was written, on any answer to it.
  private static setWrittenHeaders(
    res: ExpressResponse,
    translation: PrometheusRemoteWriteOutcome,
  ): void {
    res.setHeader(
      "X-Prometheus-Remote-Write-Samples-Written",
      String(translation.samplesWritten),
    );
    res.setHeader(
      "X-Prometheus-Remote-Write-Histograms-Written",
      String(translation.histogramsWritten),
    );
    res.setHeader(
      "X-Prometheus-Remote-Write-Exemplars-Written",
      String(translation.exemplarsWritten),
    );
  }

  // A 415, with what this endpoint reads (remote write 2.0 asks for both).
  private static unsupported(res: ExpressResponse, message: string): void {
    if (res.headersSent) {
      return;
    }

    res.setHeader("Accept", PROMETHEUS_REMOTE_WRITE_ACCEPT);
    res.setHeader("Accept-Encoding", "snappy");
    PrometheusRemoteWriteIngestService.answer(res, 415, message);
  }

  // Prometheus logs a refusal's body as it is: plain text.
  private static answer(
    res: ExpressResponse,
    statusCode: number,
    message: string,
  ): void {
    if (res.headersSent) {
      return;
    }

    res.status(statusCode).type("text/plain").send(message);
  }
}
