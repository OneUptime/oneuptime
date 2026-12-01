import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../Utils/Express";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import { formatRoutePath } from "../Utils/Telemetry/TraceContextPropagation";

// The route of a request that matched none, as the metrics name it.
export const UNMATCHED_HTTP_ROUTE: string = "unmatched";

/*
 * The Express route template a request matched (e.g. /api/users/:id), under
 * the path its router is mounted at, or UNMATCHED_HTTP_ROUTE when it matched
 * none - a 404, or a middleware that answered before any route - rather
 * than the raw URL, so a count by route stays a few names. The metrics'
 * http.route, and the route a client's refusal is counted under
 * (ClientRefusalLog).
 */
export const getHttpRouteTemplate: (req: ExpressRequest) => string = (
  req: ExpressRequest,
): string => {
  const routeWithMethod: { path?: unknown } | undefined = (
    req as ExpressRequest & { route?: { path?: unknown } }
  ).route;

  const baseUrl: string = (req as ExpressRequest & { baseUrl?: string }).baseUrl
    ? (req as ExpressRequest & { baseUrl: string }).baseUrl
    : "";

  const formattedPath: string | null = formatRoutePath(routeWithMethod?.path);

  return formattedPath !== null
    ? `${baseUrl}${formattedPath}`
    : UNMATCHED_HTTP_ROUTE;
};

const parseContentLength: (raw: unknown) => number = (raw: unknown): number => {
  if (typeof raw === "number") {
    return Number.isFinite(raw) && raw > 0 ? raw : 0;
  }
  if (typeof raw === "string") {
    const parsed: number = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
  }
  if (Array.isArray(raw) && raw.length > 0) {
    return parseContentLength(raw[0]);
  }
  return 0;
};

/**
 * Express middleware that records HTTP server metrics (request count,
 * duration, in-flight gauge, and request/response body sizes) for every
 * request.
 *
 * Attributes are kept low-cardinality on purpose:
 *   - http.request.method: GET / POST / ...
 *   - http.route:          Express route template (e.g. /api/users/:id)
 *                          or "unmatched" when nothing matched the request.
 *   - http.response.status_code: full status code (bounded set).
 *   - status_class: 2xx / 3xx / 4xx / 5xx — handy for fast queries.
 *
 * High-cardinality identifiers (raw URL, query string, userId, projectId,
 * requestId) intentionally stay on traces and logs.
 */
const HttpMetricsMiddleware: (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void => {
  const startNs: bigint = process.hrtime.bigint();
  const method: string = (req.method || "UNKNOWN").toUpperCase();
  const startBytesRead: number | undefined = (
    req as ExpressRequest & { socket?: { bytesRead?: number } }
  ).socket?.bytesRead;
  const startBytesWritten: number | undefined = (
    res as ExpressResponse & { socket?: { bytesWritten?: number } }
  ).socket?.bytesWritten;

  const inFlight: ReturnType<typeof AppMetrics.getHttpRequestsInFlight> =
    AppMetrics.getHttpRequestsInFlight();

  inFlight.add(1, { "http.request.method": method });

  let recorded: boolean = false;

  const recordOnce: () => void = (): void => {
    if (recorded) {
      return;
    }
    recorded = true;

    const elapsedNs: bigint = process.hrtime.bigint() - startNs;
    const durationMs: number = Number(elapsedNs) / 1e6;

    /*
     * Node initializes res.statusCode to 200 before headers are sent. If the
     * client disconnected before any response was written (headersSent === false),
     * record status 0 / "unknown" rather than falsely counting a 2xx success.
     */
    const headersSent: boolean | undefined = (
      res as ExpressResponse & { headersSent?: boolean }
    ).headersSent;
    const statusCode: number = headersSent === false ? 0 : res.statusCode || 0;
    const statusClass: string =
      statusCode >= 100 && statusCode < 600
        ? `${Math.floor(statusCode / 100)}xx`
        : "unknown";

    /*
     * Express populates req.route once the request has matched a route
     * handler. For 404s (no match), record the request under a stable
     * "unmatched" label rather than the raw URL to avoid cardinality blowup.
     */
    const routeTemplate: string = getHttpRouteTemplate(req);

    const attributes: Record<string, string | number> = {
      "http.request.method": method,
      "http.route": routeTemplate,
      "http.response.status_code": statusCode,
      status_class: statusClass,
    };

    AppMetrics.getHttpRequestCounter().add(1, attributes);
    AppMetrics.getHttpRequestDuration().record(durationMs, attributes);
    inFlight.add(-1, { "http.request.method": method });

    /*
     * Record HTTP request/response payload sizes when available (from
     * Content-Length headers or socket byte deltas), keeping labels bounded.
     */
    try {
      const reqHeaders: Record<string, unknown> | undefined = (
        req as ExpressRequest & { headers?: Record<string, unknown> }
      ).headers;
      let requestBytes: number = parseContentLength(
        reqHeaders?.["content-length"],
      );
      if (requestBytes === 0 && startBytesRead !== undefined) {
        const endBytesRead: number | undefined = (
          req as ExpressRequest & { socket?: { bytesRead?: number } }
        ).socket?.bytesRead;
        if (endBytesRead !== undefined && endBytesRead > startBytesRead) {
          requestBytes = endBytesRead - startBytesRead;
        }
      }

      if (requestBytes > 0) {
        AppMetrics.getHttpRequestBodySize().record(requestBytes, {
          "http.request.method": method,
          "http.route": routeTemplate,
        });
      }

      const resContentLength: unknown =
        typeof (res as ExpressResponse & { getHeader?: (k: string) => unknown })
          .getHeader === "function"
          ? res.getHeader("content-length")
          : undefined;
      let responseBytes: number = parseContentLength(resContentLength);
      if (responseBytes === 0 && startBytesWritten !== undefined) {
        const endBytesWritten: number | undefined = (
          res as ExpressResponse & { socket?: { bytesWritten?: number } }
        ).socket?.bytesWritten;
        if (
          endBytesWritten !== undefined &&
          endBytesWritten > startBytesWritten
        ) {
          responseBytes = endBytesWritten - startBytesWritten;
        }
      }

      if (responseBytes > 0) {
        AppMetrics.getHttpResponseBodySize().record(responseBytes, {
          "http.request.method": method,
          "http.route": routeTemplate,
          status_class: statusClass,
        });
      }
    } catch {
      // Body size observation must never break response completion.
    }
  };

  res.on("finish", recordOnce);
  res.on("close", recordOnce);

  next();
};

export default HttpMetricsMiddleware;
