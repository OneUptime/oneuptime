import OpenTelemetryAPI, {
  Context,
  Span,
  SpanKind,
  SpanStatusCode,
  Tracer,
} from "@opentelemetry/api";
import API, {
  OutgoingRequest,
  OutgoingRequestTracer,
} from "../../../Utils/API";
import Dictionary from "../../../Types/Dictionary";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import { JSONObject } from "../../../Types/JSON";
import { ExpressRequest, ExpressResponse, NextFunction } from "../Express";
import {
  isLoopbackHost,
  normalizeHost,
} from "../../../Utils/Telemetry/NetworkHost";
import Telemetry from "../Telemetry";
import AppMetrics from "./AppMetrics";
import { isIngestRequestPath } from "../IngestRequestPath";
import TraceSampling, { withRootSampleRatio } from "./TraceSampling";
import { isSelfTelemetryRequest } from "./SelfTelemetryRequest";

/*
 * W3C trace-context propagation across OneUptime's own processes.
 *
 * OneUptime instruments itself with hand-placed spans (@CaptureSpan) rather
 * than auto-instrumentation, which left both ends of every hop between its
 * processes dark: an incoming request never joined the caller's trace, and an
 * outgoing request never offered its trace to the callee. Every process
 * therefore started its own traces, and a self-hosted estate showed its
 * browser apps, API, workers, probes and runner as disconnected islands on
 * the service map — there was no parent/child pair across services for the
 * dependency job to find.
 *
 * Two halves, both installed by StartServer for every OneUptime process and
 * both inert unless Telemetry.init installed a span exporter:
 *
 *   Incoming — a SERVER span per request that continues the caller's trace
 *   from its `traceparent` header. Everything the request does, including
 *   every @CaptureSpan below it, nests under that span.
 *
 *   Outgoing — a CLIENT span per request made through the shared API client,
 *   with `traceparent` injected. Deliberately limited to OneUptime's own
 *   hosts: the same client sends monitor checks, webhooks and workflow calls
 *   to customer endpoints, and those requests must go out byte-for-byte as
 *   configured.
 *
 * Span attributes stay low-cardinality and secret-free: method, route
 * template, status, and host/port — never a path, query string or header
 * value (webhook URLs carry credentials in their paths).
 */

const TRACER_NAME: string = "oneuptime-http";

/*
 * Requests that say nothing about a dependency and would drown the rest:
 * orchestrator health checks (every few seconds per pod), metrics scrapes,
 * CORS preflights and static assets.
 */
const IGNORED_PATH_PREFIXES: Array<string> = ["/status", "/metrics"];
const IGNORED_PATH_SEGMENTS: Array<string> = ["/status/live", "/status/ready"];
const STATIC_ASSET_REGEX: RegExp =
  /\.(js|mjs|css|map|png|jpe?g|gif|svg|ico|webp|woff2?|ttf|eot|txt|json)$/i;

/** Environment variables whose URLs point at OneUptime's own processes. */
export const INTERNAL_URL_ENV_VARIABLES: Array<string> = [
  "ONEUPTIME_URL",
  "PROBE_INGEST_URL",
  "TELEMETRY_WRITER_URL",
];

/** Environment variables that hold bare OneUptime hostnames. */
export const INTERNAL_HOSTNAME_ENV_VARIABLES: Array<string> = [
  "HOST",
  "SERVER_APP_HOSTNAME",
  "SERVER_HOME_HOSTNAME",
];

/** Operator-supplied extra hosts, comma separated. */
export const EXTRA_PROPAGATION_HOSTS_ENV_VARIABLE: string =
  "OPENTELEMETRY_TRACE_PROPAGATION_HOSTS";

function hostOf(value: string | undefined): string | null {
  if (!value || !value.trim()) {
    return null;
  }
  try {
    return normalizeHost(new globalThis.URL(value.trim()).hostname);
  } catch {
    return normalizeHost(value);
  }
}

/** The hosts outgoing requests may carry trace context to. */
export function resolvePropagationHosts(
  env: Dictionary<string | undefined>,
): Set<string> {
  const hosts: Set<string> = new Set<string>();
  const add: (host: string | null) => void = (host: string | null): void => {
    if (host) {
      hosts.add(host);
    }
  };
  for (const name of INTERNAL_URL_ENV_VARIABLES) {
    add(hostOf(env[name]));
  }
  for (const name of INTERNAL_HOSTNAME_ENV_VARIABLES) {
    add(normalizeHost(env[name]));
  }
  for (const entry of (env[EXTRA_PROPAGATION_HOSTS_ENV_VARIABLE] || "").split(
    ",",
  )) {
    add(normalizeHost(entry));
  }
  /*
   * "localhost" is where every unset hostname variable defaults, which would
   * otherwise make any local call eligible — including a probe checking a
   * customer service on the same machine.
   */
  for (const host of Array.from(hosts)) {
    if (isLoopbackHost(host)) {
      hosts.delete(host);
    }
  }
  return hosts;
}

/** Should an incoming request get a SERVER span at all? */
export function shouldTraceIncomingRequest(req: {
  method?: string | undefined;
  path?: string | undefined;
}): boolean {
  const method: string = (req.method || "").toUpperCase();
  if (method === "OPTIONS" || method === "HEAD") {
    return false;
  }
  const path: string = req.path || "/";
  if (
    IGNORED_PATH_PREFIXES.some((prefix: string): boolean => {
      return path === prefix || path.startsWith(`${prefix}/`);
    }) ||
    IGNORED_PATH_SEGMENTS.some((segment: string): boolean => {
      return path.endsWith(segment);
    })
  ) {
    return false;
  }
  return !STATIC_ASSET_REGEX.test(path);
}

/** Format an Express route.path (string, string[], or RegExp) into a bounded template. */
export function formatRoutePath(routePath: unknown): string | null {
  if (typeof routePath === "string") {
    return routePath;
  }
  if (Array.isArray(routePath)) {
    const first: unknown = routePath[0];
    if (typeof first === "string") {
      return first;
    }
    if (first instanceof RegExp) {
      return first.toString();
    }
    return null;
  }
  if (routePath instanceof RegExp) {
    return routePath.toString();
  }
  return null;
}

/** `GET /api/monitor/:id` when Express matched a route, `GET` otherwise. */
export function serverSpanName(req: {
  method?: string | undefined;
  baseUrl?: string | undefined;
  route?: { path?: unknown } | undefined;
}): { name: string; route: string | null } {
  const method: string = (req.method || "HTTP").toUpperCase();
  const formattedPath: string | null = formatRoutePath(req.route?.path);
  if (formattedPath !== null) {
    const route: string = `${req.baseUrl || ""}${formattedPath}` || "/";
    return { name: `${method} ${route}`, route };
  }
  return { name: method, route: null };
}

export default class TraceContextPropagation {
  private static propagationHosts: Set<string> | null = null;
  private static activeOverride: boolean | null = null;

  /** Propagation follows span export: no exporter, no spans, no headers. */
  public static isActive(): boolean {
    if (this.activeOverride !== null) {
      return this.activeOverride;
    }
    return Telemetry.isSpanExportEnabled();
  }

  /** Test seam: force the active state (null restores the default). */
  public static setActiveOverride(active: boolean | null): void {
    this.activeOverride = active;
  }

  public static getPropagationHosts(): Set<string> {
    if (!this.propagationHosts) {
      this.propagationHosts = resolvePropagationHosts(process.env);
    }
    return this.propagationHosts;
  }

  /** Test seam: re-read the allowlist (from `env`, or process.env lazily). */
  public static resetPropagationHosts(
    env?: Dictionary<string | undefined>,
  ): void {
    this.propagationHosts = env ? resolvePropagationHosts(env) : null;
  }

  /** Route every request of the shared API client through the tracer. */
  public static installOutgoingRequestTracer(): void {
    API.setOutgoingRequestTracer(this.outgoingRequestTracer);
  }

  private static getTracer(): Tracer {
    return OpenTelemetryAPI.trace.getTracer(TRACER_NAME);
  }

  /**
   * Express middleware: continue the caller's trace in a SERVER span that
   * stays active for the whole request.
   */
  public static incomingRequestMiddleware(
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): void {
    if (
      !TraceContextPropagation.isActive() ||
      !shouldTraceIncomingRequest(req)
    ) {
      next();
      return;
    }

    let parentContext: Context = OpenTelemetryAPI.propagation.extract(
      OpenTelemetryAPI.context.active(),
      req.headers,
    );

    /*
     * Telemetry ingest is most of the requests, all alike: a trace one starts
     * is kept at the ingest ratio (TraceSampling), not the traces ratio. One
     * that continues a caller's trace is kept as the caller's is.
     *
     * OneUptime's own telemetry, sent to the project that watches it
     * (#12833), is never traced: the trace would be sent too, as another
     * request. Its span is still made, unkept, so that nothing the request
     * does is traced either - the job it queues included.
     */
    if (isIngestRequestPath(req.path || "/")) {
      parentContext = withRootSampleRatio(
        parentContext,
        isSelfTelemetryRequest(req.headers)
          ? 0
          : TraceSampling.getIngestTracesSampleRatio(),
      );
    }

    const host: string | null = normalizeHost(req.hostname);
    const span: Span = TraceContextPropagation.getTracer().startSpan(
      (req.method || "HTTP").toUpperCase(),
      {
        kind: SpanKind.SERVER,
        attributes: {
          "http.request.method": (req.method || "").toUpperCase(),
          "url.scheme": req.protocol || "http",
          ...(host ? { "server.address": host } : {}),
        },
      },
      parentContext,
    );

    /*
     * A request whose trace is not kept still runs inside its span - so all
     * it does knows not to trace either - but has nothing to name or end.
     */
    if (!span.isRecording()) {
      OpenTelemetryAPI.context.with(
        OpenTelemetryAPI.trace.setSpan(parentContext, span),
        next,
      );
      return;
    }

    let ended: boolean = false;
    const endSpan: () => void = (): void => {
      if (ended) {
        return;
      }
      ended = true;
      const { name, route } = serverSpanName(
        req as ExpressRequest & {
          baseUrl?: string;
          route?: { path?: unknown };
        },
      );
      span.updateName(name);
      if (route) {
        span.setAttribute("http.route", route);
      }

      /*
       * Copy request-level correlation identifiers resolved after the SERVER
       * span started (auth middleware populates tenantId/userAuthorization,
       * StartServer populates requestId) onto the root SERVER span so trace
       * search by projectId/userId/requestId finds the root span itself.
       */
      const enrichedReq: ExpressRequest & {
        requestId?: string | undefined;
        tenantId?: { toString(): string } | undefined;
        userAuthorization?: { userId?: { toString(): string } } | undefined;
      } = req as ExpressRequest & {
        requestId?: string | undefined;
        tenantId?: { toString(): string } | undefined;
        userAuthorization?: { userId?: { toString(): string } } | undefined;
      };
      try {
        if (enrichedReq.requestId) {
          span.setAttribute("requestId", enrichedReq.requestId);
        }
        if (enrichedReq.tenantId) {
          span.setAttribute("projectId", enrichedReq.tenantId.toString());
        }
        if (enrichedReq.userAuthorization?.userId) {
          span.setAttribute(
            "userId",
            enrichedReq.userAuthorization.userId.toString(),
          );
        }
      } catch {
        // Correlation attributes are best-effort.
      }

      /*
       * Node's http.ServerResponse defaults statusCode to 200. When a client
       * disconnects before any headers are sent (headersSent === false),
       * reporting 200 would misclassify an aborted connection as success.
       */
      const headersSent: boolean | undefined = (
        res as ExpressResponse & { headersSent?: boolean }
      ).headersSent;
      const clientAborted: boolean = headersSent === false;
      const statusCode: number = clientAborted ? 0 : res.statusCode || 0;
      span.setAttribute("http.response.status_code", statusCode);
      if (clientAborted) {
        span.setAttribute("error.type", "client_aborted");
      }
      /*
       * Per semconv a SERVER span is an error only for 5xx: a 4xx is the
       * caller's mistake, correctly answered.
       */
      if (statusCode >= 500) {
        span.setStatus({ code: SpanStatusCode.ERROR });
        span.setAttribute("error.type", String(statusCode));
      }
      span.end();
    };
    res.on("finish", endSpan);
    res.on("close", endSpan);

    OpenTelemetryAPI.context.with(
      OpenTelemetryAPI.trace.setSpan(parentContext, span),
      next,
    );
  }

  public static isInternalHost(url: string): boolean {
    const host: string | null = hostOf(url);
    return Boolean(host && this.getPropagationHosts().has(host));
  }

  public static shouldPropagateTo(url: string): boolean {
    if (!this.isActive()) {
      return false;
    }
    return this.isInternalHost(url);
  }

  public static recordHttpClientMetrics(data: {
    method: string;
    statusCode: number;
    target: "internal" | "external";
    library: "axios" | "fetch";
    durationMs: number;
  }): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled !== "function" ||
        !Telemetry.isMetricsEnabled()
      ) {
        return;
      }

      const statusClass: string =
        data.statusCode >= 200 && data.statusCode < 300
          ? "2xx"
          : data.statusCode >= 300 && data.statusCode < 400
            ? "3xx"
            : data.statusCode >= 400 && data.statusCode < 500
              ? "4xx"
              : data.statusCode >= 500 && data.statusCode < 600
                ? "5xx"
                : "error";

      if (typeof AppMetrics.getHttpClientRequestCounter === "function") {
        AppMetrics.getHttpClientRequestCounter().add(1, {
          "http.request.method": data.method,
          "http.response.status_code": String(data.statusCode),
          "http.response.status_class": statusClass,
          "http.client.target": data.target,
          "http.client.library": data.library,
        });
      }

      if (typeof AppMetrics.getHttpClientRequestDuration === "function") {
        AppMetrics.getHttpClientRequestDuration().record(
          Math.max(0, data.durationMs),
          {
            "http.request.method": data.method,
            "http.response.status_class": statusClass,
            "http.client.target": data.target,
            "http.client.library": data.library,
          },
        );
      }
    } catch {
      // Metrics must never disrupt outbound HTTP requests.
    }
  }

  private static readonly outgoingRequestTracer: OutgoingRequestTracer = {
    trace: async <T>(
      request: OutgoingRequest,
      send: () => Promise<T>,
    ): Promise<T> => {
      const method: string = (request.method || "GET").toUpperCase();
      const shouldTrace: boolean = TraceContextPropagation.shouldPropagateTo(
        request.url,
      );
      const shouldMeasure: boolean =
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled();

      if (!shouldTrace) {
        if (!shouldMeasure) {
          return send();
        }

        const startNs: bigint = process.hrtime.bigint();
        const target: "internal" | "external" =
          TraceContextPropagation.isInternalHost(request.url)
            ? "internal"
            : "external";

        try {
          const result: T = await send();
          const statusCode: number =
            result instanceof HTTPResponse
              ? (result as HTTPResponse<JSONObject>).statusCode || 0
              : 0;
          TraceContextPropagation.recordHttpClientMetrics({
            method,
            statusCode,
            target,
            library: "axios",
            durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
          });
          return result;
        } catch (err) {
          const statusCode: number =
            typeof (err as { statusCode?: unknown })?.statusCode === "number"
              ? (err as { statusCode: number }).statusCode ?? 0
              : 0;
          TraceContextPropagation.recordHttpClientMetrics({
            method,
            statusCode,
            target,
            library: "axios",
            durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
          });
          throw err;
        }
      }

      let port: number | undefined = undefined;
      let scheme: string | undefined = undefined;
      try {
        const parsed: globalThis.URL = new globalThis.URL(request.url);
        scheme = parsed.protocol.replace(/:$/, "");
        port = parsed.port
          ? Number(parsed.port)
          : scheme === "https"
            ? 443
            : 80;
      } catch {
        // Host was resolvable above; scheme and port are best-effort extras.
      }
      const host: string | null = hostOf(request.url);
      const startNs: bigint = shouldMeasure
        ? process.hrtime.bigint()
        : BigInt(0);

      return TraceContextPropagation.getTracer().startActiveSpan(
        method,
        {
          kind: SpanKind.CLIENT,
          attributes: {
            "http.request.method": method,
            ...(host ? { "server.address": host } : {}),
            ...(port ? { "server.port": port } : {}),
            ...(scheme ? { "url.scheme": scheme } : {}),
          },
        },
        async (span: Span): Promise<T> => {
          OpenTelemetryAPI.propagation.inject(
            OpenTelemetryAPI.context.active(),
            request.headers,
          );
          try {
            const result: T = await send();
            const statusCode: number | undefined =
              result instanceof HTTPResponse
                ? (result as HTTPResponse<JSONObject>).statusCode
                : undefined;
            if (statusCode !== undefined && statusCode > 0) {
              span.setAttribute("http.response.status_code", statusCode);
              if (statusCode >= 400) {
                span.setAttribute("error.type", String(statusCode));
                span.setStatus({ code: SpanStatusCode.ERROR });
              }
            }
            if (shouldMeasure) {
              TraceContextPropagation.recordHttpClientMetrics({
                method,
                statusCode: statusCode || 0,
                target: "internal",
                library: "axios",
                durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
              });
            }
            return result;
          } catch (err) {
            const errorType: string =
              err instanceof Error
                ? (err as Error & { code?: string }).code || err.name || "Error"
                : "Error";
            span.setAttribute("error.type", errorType);
            span.setStatus({
              code: SpanStatusCode.ERROR,
              ...(err instanceof Error ? { message: err.message } : {}),
            });
            if (shouldMeasure) {
              const statusCode: number =
                typeof (err as { statusCode?: unknown })?.statusCode ===
                "number"
                  ? (err as { statusCode: number }).statusCode ?? 0
                  : 0;
              TraceContextPropagation.recordHttpClientMetrics({
                method,
                statusCode,
                target: "internal",
                library: "axios",
                durationMs: Number(process.hrtime.bigint() - startNs) / 1e6,
              });
            }
            throw err;
          } finally {
            span.end();
          }
        },
      );
    },
  };
}
