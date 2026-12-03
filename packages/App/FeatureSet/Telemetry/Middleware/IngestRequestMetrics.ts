import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
  RequestHandler,
} from "Common/Server/Utils/Express";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";

/*
 * ONEUPTIME'S OWN INGEST METRICS, FOR EVERY ROUTE & PROTOCOL TELEMETRY ARRIVES BY.
 *
 * Emits:
 *   - telemetry.ingest.request.count         (Counter, 1)
 *   - telemetry.ingest.request.duration      (Histogram, ms)
 *   - telemetry.ingest.request.payload.size  (Histogram, By, explicit buckets)
 *   - telemetry.ingest.bytes                 (Counter, By — total wire bytes received)
 *
 * Partitioned by bounded low-cardinality attributes: `telemetry.signal`,
 * `telemetry.surface`, and (for request count & duration) `outcome`.
 *
 * Mounted after the ingestion-disabled check and before the key check - and
 * before a compatible endpoint's credential mapping - so a request refused
 * for its key is counted as rejected too.
 *
 * The outcome is the status the route answered with, read on "finish" or
 * "close": 2xx accepted, 4xx rejected (a remote write partial write's 400
 * among them), anything else an error. A request whose client left before
 * any answer was sent reaches "close" holding Node's default of 200, which
 * is not an answer: it is an error - its sender saw no success, and will
 * retry it.
 *
 * The payload size is the body as received, before its coding is undone.
 * Routes that read their bodies after the key check record their size once
 * the body is read (OtelRequestMiddleware.readBodyAfterKey,
 * CompatibleIngestBody). Any other body is measured as it was read
 * (bytesReadOf): its Content-Length - the bytes sent - or, sent without
 * one, the bytes the App's parsers read off the connection (a gzip body's
 * compressed, OneUptimeRequest.bodyBytesRead), or the body itself while it
 * is bytes or text. One StartServer read before routing is recorded when
 * this runs; one read after it (AppBodyParsers /
 * RequestBodyAfterAuthentication) once the route has answered, whatever
 * its handler made of req.body - or, never read, at its Content-Length
 * when the route accepted it - so no surface silently drops payload size
 * metrics. A parsed body is not serialized again to be measured (#12290):
 * that was a full JSON.stringify of every such batch - a Fluent batch of up
 * to 50 MiB, after its answer was sent - of the body as its handler had
 * reshaped it, not what was sent.
 */

export type IngestMetricsSignal =
  | "traces"
  | "metrics"
  | "logs"
  | "profiles"
  | "session-replay"
  | "events"
  | "security-events"
  | "change-events"
  | "kubernetes-cost"
  | "lineage"
  | "artifacts"
  | "webhooks"
  | "symbols"
  | "probe"
  | "server-monitor"
  | "incoming-request";

export type IngestSurfaceLabel = TelemetryIngestSurface | string;

// Where each OTLP/HTTP signal arrives: what an OTLP route records by default.
const OTLP_SURFACES: Partial<
  Record<IngestMetricsSignal, TelemetryIngestSurface>
> = {
  traces: TelemetryIngestSurface.OtelTraces,
  metrics: TelemetryIngestSurface.OtelMetrics,
  logs: TelemetryIngestSurface.OtelLogs,
  profiles: TelemetryIngestSurface.OtelProfiles,
};

// A request whose payload is recorded once its body is read, and with what.
const PENDING_PAYLOADS: WeakMap<
  ExpressRequest,
  Record<string, string>
> = new WeakMap<ExpressRequest, Record<string, string>>();

// The bytes a body holds while it is bytes or text: 0 for one parsed (#12290).
export const bodyBytesOf: (body: unknown) => number = (
  body: unknown,
): number => {
  if (body instanceof Uint8Array) {
    return body.byteLength;
  }

  if (typeof body === "string") {
    return Buffer.byteLength(body);
  }

  return 0;
};

const contentLengthBytesOf: (req: ExpressRequest) => number = (
  req: ExpressRequest,
): number => {
  const raw: unknown = req.headers?.["content-length"];
  const first: unknown = Array.isArray(raw) ? raw[0] : raw;
  if (typeof first === "number") {
    return Number.isFinite(first) && first > 0 ? first : 0;
  }
  if (typeof first === "string") {
    const parsed: number = Number(first);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
  }
  return 0;
};

/*
 * The bytes a request's body arrived as, once it is read: its
 * Content-Length - the bytes sent, before their coding is undone - or, sent
 * without one, what the App's parsers read of it (bodyBytesRead: a gzip
 * body's compressed), or the body itself while it is bytes or text. 0
 * while it is unread, or read and empty.
 */
export const bytesReadOf: (req: ExpressRequest) => number = (
  req: ExpressRequest,
): number => {
  const counted: unknown = (req as OneUptimeRequest).bodyBytesRead;
  const read: number =
    typeof counted === "number" && Number.isFinite(counted) && counted > 0
      ? counted
      : 0;
  const held: number = bodyBytesOf((req as { body?: unknown }).body);

  if (read === 0 && held === 0) {
    return 0;
  }

  return contentLengthBytesOf(req) || read || held;
};

const emitPayloadBytes: (
  bytes: number,
  attributes: Record<string, string>,
) => void = (bytes: number, attributes: Record<string, string>): void => {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return;
  }

  AppMetrics.getIngestPayloadBytes().record(bytes, attributes);
  AppMetrics.getIngestBytesCounter().add(bytes, attributes);
};

/*
 * The metrics of one route: its signal, and the surface it is (an OTLP
 * route's by default).
 */
export const ingestMetricsMiddleware: (
  signal: IngestMetricsSignal,
  surface?: IngestSurfaceLabel | undefined,
) => RequestHandler = (
  signal: IngestMetricsSignal,
  surface?: IngestSurfaceLabel | undefined,
): RequestHandler => {
  const surfaceName: string = surface ?? OTLP_SURFACES[signal] ?? signal;

  return (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void => {
    const startNs: bigint = process.hrtime.bigint();

    const payloadAttributes: Record<string, string> = {
      "telemetry.signal": signal,
      "telemetry.surface": surfaceName,
    };

    // A body StartServer read before routing: as it was read.
    const payloadBytes: number = bytesReadOf(req);

    if (payloadBytes > 0) {
      emitPayloadBytes(payloadBytes, payloadAttributes);
    } else {
      PENDING_PAYLOADS.set(req, payloadAttributes);
    }

    let recorded: boolean = false;
    const recordOnce: () => void = (): void => {
      if (recorded) {
        return;
      }
      recorded = true;

      const statusCode: number = res.headersSent ? res.statusCode || 0 : 0;
      const outcome: string =
        statusCode >= 200 && statusCode < 300
          ? "accepted"
          : statusCode >= 400 && statusCode < 500
            ? "rejected"
            : "error";

      /*
       * If the route read its body after auth via generic body parsers
       * (AppBodyParsers / RequestBodyAfterAuthentication) rather than calling
       * IngestRequestMetrics.recordPayloadSize explicitly, measure it here as
       * it was read, or a body never read at its Content-Length for accepted
       * requests, so every surface emits byte volume metrics. Requests
       * rejected before reading the body still emit 0.
       */
      const pendingAttributes: Record<string, string> | undefined =
        PENDING_PAYLOADS.get(req);
      PENDING_PAYLOADS.delete(req);

      if (pendingAttributes) {
        const lateBytes: number =
          bytesReadOf(req) ||
          (outcome === "accepted" ? contentLengthBytesOf(req) : 0);
        if (lateBytes > 0) {
          emitPayloadBytes(lateBytes, pendingAttributes);
        }
      }

      const elapsedNs: bigint = process.hrtime.bigint() - startNs;
      const durationMs: number = Number(elapsedNs) / 1e6;

      const attributes: Record<string, string> = {
        "telemetry.signal": signal,
        "telemetry.surface": surfaceName,
        outcome,
      };

      AppMetrics.getIngestCounter().add(1, attributes);
      AppMetrics.getIngestDuration().record(durationMs, attributes);
    };

    res.on("finish", recordOnce);
    res.on("close", recordOnce);

    next();
  };
};

export default class IngestRequestMetrics {
  /*
   * A body read after the metrics were mounted (an OTLP or compatible
   * endpoint's), as received: recorded once, for a request the metrics
   * middleware is mounted on, and ignored for any other.
   */
  public static recordPayloadSize(req: ExpressRequest, bytes: number): void {
    const attributes: Record<string, string> | undefined =
      PENDING_PAYLOADS.get(req);

    if (!attributes) {
      return;
    }

    PENDING_PAYLOADS.delete(req);

    if (bytes > 0) {
      emitPayloadBytes(bytes, attributes);
    }
  }

  /*
   * Direct recording helper for non-Express protocols (OTLP/gRPC, MQTT,
   * Azure Event Hubs) so every protocol emits the same request count,
   * duration, payload size histogram and total wire bytes counter.
   */
  public static recordProtocolIngest(data: {
    signal: IngestMetricsSignal;
    surface: IngestSurfaceLabel;
    outcome: "accepted" | "rejected" | "error";
    durationMs: number;
    payloadBytes?: number | undefined;
  }): void {
    try {
      const payloadAttributes: Record<string, string> = {
        "telemetry.signal": data.signal,
        "telemetry.surface": data.surface,
      };

      if (
        data.payloadBytes !== undefined &&
        Number.isFinite(data.payloadBytes) &&
        data.payloadBytes > 0
      ) {
        emitPayloadBytes(data.payloadBytes, payloadAttributes);
      }

      const requestAttributes: Record<string, string> = {
        ...payloadAttributes,
        outcome: data.outcome,
      };

      AppMetrics.getIngestCounter().add(1, requestAttributes);
      AppMetrics.getIngestDuration().record(
        Math.max(0, data.durationMs),
        requestAttributes,
      );
    } catch {
      // Self-observability must never break protocol ingestion.
    }
  }
}
