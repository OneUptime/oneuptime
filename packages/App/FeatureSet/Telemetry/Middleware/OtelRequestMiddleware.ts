import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import BadRequestException from "Common/Types/Exception/BadRequestException";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import { isSelfTelemetryRequest } from "Common/Server/Utils/Telemetry/SelfTelemetryRequest";
import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger, {
  getLogAttributesFromRequest,
} from "Common/Server/Utils/Logger";
import { stopReadingRequestBody } from "Common/Server/Utils/RequestBodyRefusal";
import OtelPayloadDecoder, {
  SUPPORTED_OTLP_CONTENT_ENCODINGS,
} from "../Utils/OtelPayloadDecoder";
import IngestRequestMetrics, { bodyBytesOf } from "./IngestRequestMetrics";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";

/*
 * Byte ceiling for one OTLP ingest request, measured on the wire (so on
 * the COMPRESSED body when the client sends gzip, deflate or zstd).
 *
 * This middleware reads the socket itself, which means none of the global
 * body-parser limits in StartServer apply to it - before this constant
 * existed the only bound was whatever nginx happened to allow, and a
 * deployment fronted by something else, or reached directly, had none at
 * all. 50 MiB is the same number body-parser is given everywhere else in
 * the app, and the shipped nginx config cuts it to 4 MiB on /otlp and
 * /telemetry, so no legitimate exporter is affected.
 */
export const MAX_OTLP_REQUEST_BYTES: number = 50 * 1024 * 1024;

export default class OpenTelemetryRequestMiddleware {
  /*
   * Read the OTel HTTP request body into a raw Buffer. We deliberately
   * do NOT decompress or decode protobuf here. Both operations are CPU-
   * bound and used to block the Express event loop on every ingest
   * request (large batches spent 50-150ms decoding before the 200 was
   * sent). The handler stores this raw buffer (TelemetryBodyStore) and
   * queues a reference to it; the BullMQ worker performs the inflate +
   * protobuf decode off the HTTP path.
   *
   * It does enforce a byte cap. The worker's inflate has its own ceiling
   * (MAX_DECOMPRESSED_OTLP_BODY_BYTES), but that one only fires after the
   * body has already been read into this process and written to Redis, so
   * both ends need bounding.
   *
   * And it refuses a Content-Encoding the worker cannot undo, before a
   * byte of the body is read. That check has to happen at admission: once
   * the body is queued the exporter has its 200, and a batch the worker
   * then fails to decode is lost with nobody told - GH#3978, where that was
   * every batch from Datadog's recommended Collector config
   * (`compression: zstd`). These routes bypass StartServer's global body
   * parsers, so nothing upstream has inflated, rejected or consumed the
   * body by the time this runs.
   */
  @CaptureSpan()
  public static async parseBody(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      /*
       * Ahead of the already-parsed early-out below, because
       * TelemetryQueueService derives the job's bodyEncoding from this same
       * header whoever read the body.
       */
      if (
        OtelPayloadDecoder.encodingFromContentEncoding(
          req.headers["content-encoding"],
        ) === null
      ) {
        OpenTelemetryRequestMiddleware.rejectUnsupportedEncoding(req, res);
        return;
      }

      if (req.body !== undefined && req.body !== null) {
        return next();
      }

      /*
       * Cheap pre-check before a byte is read. Content-Length is advisory
       * - a chunked request carries none - but when it is present and
       * already over the cap there is no reason to accept the body.
       */
      const contentLengthHeader: string | undefined = headerValueToString(
        req.headers["content-length"],
      );

      if (contentLengthHeader) {
        const declaredLength: number = parseInt(contentLengthHeader, 10);

        if (!isNaN(declaredLength) && declaredLength > MAX_OTLP_REQUEST_BYTES) {
          IngestRequestMetrics.recordPayloadSize(req, declaredLength);
          AppMetrics.getIngestRejectedCounter().add(1, {
            "telemetry.signal": (
              (req as TelemetryRequest).productType || "unknown"
            ).toLowerCase(),
            "telemetry.surface": "otlp",
            reason: "payload_too_large",
          });
          OpenTelemetryRequestMiddleware.rejectTooLarge(
            req,
            res,
            declaredLength,
          );
          return;
        }
      }

      const requestBuffer: Buffer | null = await new Promise<Buffer | null>(
        (
          resolve: (value: Buffer | null) => void,
          reject: (err: Error) => void,
        ) => {
          const chunks: Array<Buffer> = [];
          let receivedBytes: number = 0;
          let rejected: boolean = false;

          const onEnd: () => void = (): void => {
            if (rejected) {
              return;
            }

            resolve(chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks));
          };

          const onError: (err: Error) => void = (err: Error): void => {
            if (rejected) {
              return;
            }

            reject(err);
          };

          const onData: (chunk: Buffer | string) => void = (
            chunk: Buffer | string,
          ): void => {
            if (rejected) {
              return;
            }

            const asBuffer: Buffer = Buffer.isBuffer(chunk)
              ? chunk
              : Buffer.from(chunk, "utf-8");

            receivedBytes += asBuffer.length;

            if (receivedBytes > MAX_OTLP_REQUEST_BYTES) {
              rejected = true;
              chunks.length = 0;

              req.removeListener("data", onData);
              req.removeListener("end", onEnd);

              /*
               * Pause the request and close the connection once the 413 is
               * written (stopReadingRequestBody, #10826) instead of draining
               * every remaining byte. The socket is half-closed after the
               * answer flushes (never torn down immediately), so OTel
               * exporters read the non-retryable 413 rather than seeing a
               * connection reset and looping.
               */
              IngestRequestMetrics.recordPayloadSize(req, receivedBytes);
              AppMetrics.getIngestRejectedCounter().add(1, {
                "telemetry.signal": (
                  (req as TelemetryRequest).productType || "unknown"
                ).toLowerCase(),
                "telemetry.surface": "otlp",
                reason: "payload_too_large",
              });
              OpenTelemetryRequestMiddleware.rejectTooLarge(
                req,
                res,
                receivedBytes,
              );

              resolve(null);
              return;
            }

            chunks.push(asBuffer);
          };

          req.on("data", onData);
          req.on("end", onEnd);
          req.on("error", onError);
        },
      );

      if (requestBuffer === null) {
        // Already answered with 413. Do not continue down the stack.
        return;
      }

      req.body = requestBuffer;

      next();
    } catch (err) {
      return next(err);
    }
  }

  /*
   * THE BODY, READ ONCE THE INGEST KEY IS RIGHT (#10814): the reader an OTLP
   * route gives its key check (TelemetryIngest.forSurface), which runs it
   * after every check of the key and its rate, and before the ingestion
   * budget, which measures the bytes it read. Every exporter sends its key
   * in a header (x-oneuptime-token: an SDK's OTEL_EXPORTER_OTLP_HEADERS, the
   * Collector's otlphttp headers), so a request without the right key has
   * nothing of its body read: up to MAX_OTLP_REQUEST_BYTES of it, for
   * anyone, before.
   *
   * It is parseBody, as it was: the bytes raw, held to the cap, a coding the
   * worker cannot undo refused 415, each answered here, which ends the
   * request. The size is recorded once the body is read, as a compatible
   * endpoint's is: the ingest metrics are mounted before the key check, so
   * a request refused for its key is counted too (IngestRequestMetrics).
   */
  public static async readBodyAfterKey(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    await OpenTelemetryRequestMiddleware.parseBody(req, res, ((
      err?: unknown,
    ): void => {
      if (!err) {
        const body: unknown = req.body;

        IngestRequestMetrics.recordPayloadSize(req, bodyBytesOf(body));
      }

      next(err);
    }) as NextFunction);
  }

  private static rejectTooLarge(
    req: ExpressRequest,
    res: ExpressResponse,
    bytes: number,
  ): void {
    stopReadingRequestBody(req, res);

    if (res.headersSent) {
      return;
    }

    res.status(413).json({
      error: "payload-too-large",
      message: `An OTLP ingest request may not exceed ${MAX_OTLP_REQUEST_BYTES} bytes. Received at least ${bytes}.`,
    });
  }

  /*
   * 415, not 400: RFC 9110 section 15.5.16 names 415 for an unsupported
   * content coding and says to list the acceptable ones in Accept-Encoding.
   * Like the 413 above it is non-retryable for OTLP exporters: the
   * Collector's otlphttp exporter retries only 429, 502, 503 and 504, so it
   * logs a permanent "responded with HTTP Status Code 415" error and drops
   * the batch instead of resending it forever. (That exporter parses a 4xx
   * body as a protobuf google.rpc.Status, so it does not print this JSON
   * message; curl and other clients that show the body do.)
   */
  private static rejectUnsupportedEncoding(
    req: ExpressRequest,
    res: ExpressResponse,
  ): void {
    /*
     * Pause the unread body and close the connection once the 415 is written
     * instead of draining every remaining byte off the socket (#10826).
     */
    stopReadingRequestBody(req, res);

    if (res.headersSent) {
      return;
    }

    // Echoed into a JSON body only, and capped so a huge header is not.
    const received: string = String(req.headers["content-encoding"]).slice(
      0,
      100,
    );
    const supported: string = SUPPORTED_OTLP_CONTENT_ENCODINGS.join(", ");

    res.setHeader("Accept-Encoding", supported);
    res.status(415).json({
      error: "unsupported-content-encoding",
      message: `Unsupported Content-Encoding "${received}". OTLP/HTTP request bodies must be uncompressed or compressed with exactly one of: ${supported}. Set the exporter's compression to one of these.`,
    });
  }

  /*
   * Identify the OTel signal type from the URL and stash format /
   * encoding metadata on the request so the handler can forward it to
   * the queue. No payload decoding happens here — that has moved to
   * the worker.
   */
  @CaptureSpan()
  public static async getProductType(
    req: ExpressRequest,
    _res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> {
    try {
      let productType: ProductType;

      if (req.url.includes("/otlp/v1/traces")) {
        productType = ProductType.Traces;
      } else if (req.url.includes("/otlp/v1/logs")) {
        productType = ProductType.Logs;
      } else if (req.url.includes("/otlp/v1/metrics")) {
        productType = ProductType.Metrics;
      } else if (req.url.includes("/otlp/v1/profiles")) {
        productType = ProductType.Profiles;
      } else {
        throw new BadRequestException("Invalid URL: " + req.baseUrl);
      }

      (req as TelemetryRequest).productType = productType;

      /*
       * Not for OneUptime's own telemetry, sent to the project that
       * watches it (#12833): each line would be sent too, as another
       * request.
       */
      if (
        (typeof logger.isLevelEnabled !== "function" ||
          logger.isLevelEnabled(ConfigLogLevel.DEBUG)) &&
        !isSelfTelemetryRequest(req.headers)
      ) {
        const contentType: string | undefined = headerValueToString(
          req.headers["content-type"],
        );
        const isProtobuf: boolean =
          !contentType ||
          contentType.includes("application/x-protobuf") ||
          contentType.includes("application/protobuf");

        const logAttributes: ReturnType<typeof getLogAttributesFromRequest> =
          getLogAttributesFromRequest(req as any);
        logger.debug("Product Type: " + productType, logAttributes);
        logger.debug("Is Protobuf: " + isProtobuf, logAttributes);
      }

      next();
    } catch (err) {
      return next(err);
    }
  }
}
