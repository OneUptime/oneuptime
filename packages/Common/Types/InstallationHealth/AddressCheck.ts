/*
 * WHAT THE PROXY IN FRONT OF ONEUPTIME LETS THROUGH (#12976).
 *
 * A reverse proxy, load balancer, CDN or ingress controller in front of
 * OneUptime can open the dashboard and still break whatever is not an
 * ordinary request: Nginx passes no Upgrade header unless told to, so live
 * updates never get a WebSocket; Nginx and ingress-nginx refuse a body over
 * 1 MB, so an attachment, a probe's screenshot or a telemetry batch fails
 * with HTTP 413; a proxy that speaks no HTTP/2 to its clients cannot carry
 * OTLP over gRPC. Each shows up far from its cause, in one feature, for
 * some people.
 *
 * The address check (Server/Utils/Network/AddressCheck) asks the way a
 * visitor does, from the server, through HTTP_PROTOCOL://HOST, with a proof
 * only this installation answers (CustomDomainServerReadiness): whether
 * HOST resolves, whether the request reaches this OneUptime with its host
 * name and scheme, whether a WebSocket upgrade on /realtime/ gets through,
 * whether a body of 5 MB, then 50 MB, does, and over HTTPS whether an
 * HTTP/2 gRPC call does. `npm run doctor`, diagnose.sh and Admin > Health >
 * Network & domains ask for it, never anything on its own, and say what
 * failed in the same words, with the fix for the proxy the answers name
 * (getProxy).
 *
 * Pure, with no Node or browser APIs.
 */

// The proxies whose fix the findings say in their own terms (ProxyFixes).
export enum AddressCheckProxy {
  Nginx = "nginx",
  IngressNginx = "ingress-nginx",
  Traefik = "traefik",
  Caddy = "caddy",
  Apache = "apache",
  HaProxy = "haproxy",
  Envoy = "envoy",
  Cloudflare = "cloudflare",
  AwsLoadBalancer = "aws-load-balancer",
  GoogleLoadBalancer = "google-load-balancer",
}

// What the check tries, in the order it tries them.
export enum AddressCheckStep {
  Dns = "dns",
  Reach = "reach",
  Host = "host",
  ForwardedProto = "forwarded-proto",
  WebSocket = "websocket",
  RequestSize = "request-size",
  Grpc = "grpc",
  Hsts = "hsts",
}

export enum AddressCheckOutcome {
  Ok = "ok",
  Failed = "failed",
  // Worth knowing, nothing to fix: gRPC not passed on, no HSTS header.
  Info = "info",
  // Not tried, or no answer to judge by: never a failure.
  NotChecked = "not-checked",
}

// Why a step came out as it did, beyond its outcome.
export enum AddressCheckReason {
  // HOST is empty, localhost or a loopback address: nobody outside opens it.
  LoopbackHost = "loopback-host",
  // The address could not be opened from this server, or not as this OneUptime.
  Unreachable = "unreachable",
  // The request reached OneUptime as another host, so later requests may be routed elsewhere.
  HostRewritten = "host-rewritten",
  NotHttps = "not-https",
  // Nothing answered within the step's time.
  TimedOut = "timed-out",
  // An error, such as a connection reset, before any answer.
  NoAnswer = "no-answer",
  /*
   * The WebSocket request reached OneUptime as a plain request: the proxy
   * dropped its Upgrade and Connection headers (engine.io's 400, code 3).
   */
  UpgradeDropped = "upgrade-dropped",
  // Something other than OneUptime answered the request: its status says what.
  NotPassedOn = "not-passed-on",
  // HTTP 413: a limit on request bodies.
  TooLarge = "too-large",
  // The connection was closed while the body was being sent.
  ClosedWhileSending = "closed-while-sending",
  // The address speaks no HTTP/2 over TLS (no "h2" in ALPN).
  NoHttp2 = "no-http2",
}

/*
 * The host names OneUptime's ingress serves the whole application on
 * besides HOST (server_name in Nginx/default.conf.template): a request that
 * names one still reaches the dashboard, and any other name is served as a
 * status page's custom domain.
 */
export const ADDRESS_CHECK_INGRESS_OWN_NAMES: ReadonlyArray<string> = [
  "localhost",
  "ingress",
];

// The bodies the request size step sends: the first, then the second only if the first got through.
export const ADDRESS_CHECK_BODY_SIZES: ReadonlyArray<number> = [
  5 * 1000 * 1000,
  50 * 1000 * 1000,
];

/*
 * The most a refused body may be for the finding to be one to fix: what
 * every upload and batch needs. Over it, only the largest uploads fail.
 */
export const ADDRESS_CHECK_FIX_BODY_BYTES: number = 5 * 1000 * 1000;

// Each request but the bodies waits this long at most.
export const ADDRESS_CHECK_STEP_TIMEOUT_MS: number = 5 * 1000;

// The bodies, together, are sent within this long; a slower link is not checked.
export const ADDRESS_CHECK_BODY_TIMEOUT_MS: number = 15 * 1000;

// What the check found is kept, and shown, this long.
export const ADDRESS_CHECK_KEEP_FOR_MS: number = 24 * 60 * 60 * 1000;

// Live updates' path, asked as a browser asks for a WebSocket.
export const ADDRESS_CHECK_WEBSOCKET_PATH: string =
  "/realtime/?EIO=4&transport=websocket";

/*
 * Where the bodies go: the readiness proof's own address under /api, which
 * OneUptime's ingress takes 50 MB on (Nginx/default.conf.template), so a
 * refusal is the proxy's. Followed by the proof.
 */
export const ADDRESS_CHECK_BODY_PATH: string =
  "/api/status-page/custom-domain-readiness/";

// A gRPC call any OTLP exporter makes: OneUptime answers it with a grpc-status.
export const ADDRESS_CHECK_GRPC_PATH: string =
  "/opentelemetry.proto.collector.trace.v1.TraceService/Export";

/*
 * The request headers that say which proxy carried a request, beyond those
 * OneUptime's own ingress writes (X-Forwarded-For, X-Forwarded-Proto,
 * X-Real-IP, X-Request-Id): the readiness proof's answer names those it
 * arrived with (CustomDomainServerReadiness.answerTo), never their values
 * but Via's.
 */
export const ADDRESS_CHECK_PROXY_HEADERS: ReadonlyArray<string> = [
  "cf-ray",
  "cf-connecting-ip",
  "x-amzn-trace-id",
  "x-cloud-trace-context",
  "via",
  "x-forwarded-server",
  "x-forwarded-port",
  "x-forwarded-host",
  "x-scheme",
  "x-forwarded-scheme",
  "x-original-forwarded-for",
  "x-envoy-external-address",
  "x-envoy-expected-rq-timeout-ms",
];

// What one request of the check got: an answer, or an error before one.
export interface AddressCheckAnswer {
  // The HTTP status; 101 for a WebSocket upgrade. Null when nothing answered.
  status: number | null;
  // The answer's headers, lower case: those getProxy reads.
  headers: Record<string, string>;
  // The first few kilobytes of the answer's body.
  body: string;
  // What failed, as Node said it ("ECONNRESET", "ETIMEDOUT"), when nothing answered.
  error: string | null;
  // Over TLS, the protocol ALPN chose: "h2", "http/1.1".
  alpn?: string | null | undefined;
}

export interface AddressCheckStepResult {
  step: AddressCheckStep;
  outcome: AddressCheckOutcome;
  reason: AddressCheckReason | null;
  // The HTTP status that answered, when one did.
  status: number | null;
  // What failed, as Node said it.
  error: string | null;
  /*
   * The request size step: the body that was refused, or the largest that
   * got through.
   */
  bytes: number | null;
  /*
   * What was seen: the addresses HOST resolved to (Dns), the host name the
   * request reached OneUptime with (Host), the Strict-Transport-Security
   * header (Hsts).
   */
  value: string | null;
}

export interface AddressCheckResult {
  checkedAt: string;
  // HTTP_PROTOCOL://HOST: what was opened.
  address: string;
  // The proxy in front, as its answers named it; null when none did.
  proxy: AddressCheckProxy | null;
  // The Server header the address answered with.
  server: string | null;
  // The proxy headers the request reached OneUptime with (ADDRESS_CHECK_PROXY_HEADERS).
  proxyHeaders: Array<string>;
  /*
   * How many addresses X-Forwarded-For held when the request reached
   * OneUptime: one is OneUptime's own ingress's, each further one a proxy's
   * in front of it. Null when it did not reach OneUptime.
   */
  forwardedForCount: number | null;
  steps: Array<AddressCheckStepResult>;
}

// What getProxy reads: the answers' headers, and the proxy headers a request arrived with.
export interface AddressCheckProxySigns {
  // The proof request's answer's headers, and the refused body's.
  answers: Array<AddressCheckAnswer | null>;
  proxyHeaders: Array<string>;
  via: string | null;
  forwardedForCount: number | null;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown, limit: number) => string | null = (
  value: unknown,
  limit: number,
): string | null => {
  return typeof value === "string" && value.trim()
    ? value.trim().slice(0, limit)
    : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.round(value)
    : null;
};

const NODE_TIMEOUT_CODES: ReadonlyArray<string> = [
  "ETIMEDOUT",
  "ESOCKETTIMEDOUT",
  "TIMEOUT",
];

// engine.io's answer to a WebSocket request that came without its Upgrade header: 400, code 3.
const ENGINE_IO_BAD_REQUEST: RegExp = /"code"\s*:\s*3\b/;

// A Via header that names Google's load balancer: "1.1 google".
const GOOGLE_VIA: RegExp = /\bgoogle\b/;

// Nginx's own error pages: "<center>nginx</center>", OpenResty's too.
const NGINX_ERROR_PAGE: RegExp = /<center>(nginx|openresty)/;

// An address as HTTP_PROTOCOL://HOST writes it.
const HTTP_ADDRESS: RegExp = /^https?:\/\//;

export default class AddressCheckUtil {
  // A step that was not tried, and why.
  public static notChecked(
    step: AddressCheckStep,
    reason: AddressCheckReason,
    error?: string | null,
  ): AddressCheckStepResult {
    return {
      step: step,
      outcome: AddressCheckOutcome.NotChecked,
      reason: reason,
      status: null,
      error: error || null,
      bytes: null,
      value: null,
    };
  }

  // A step's result, with what was not given empty.
  public static stepOf(data: {
    step: AddressCheckStep;
    outcome: AddressCheckOutcome;
    reason?: AddressCheckReason | null | undefined;
    status?: number | null | undefined;
    error?: string | null | undefined;
    bytes?: number | null | undefined;
    value?: string | null | undefined;
  }): AddressCheckStepResult {
    return {
      step: data.step,
      outcome: data.outcome,
      reason: data.reason || null,
      status: data.status ?? null,
      error: data.error || null,
      bytes: data.bytes ?? null,
      value: data.value || null,
    };
  }

  // Why nothing answered: in time, or not at all.
  public static reasonOfError(error: string | null): AddressCheckReason {
    return NODE_TIMEOUT_CODES.includes(String(error || "").toUpperCase())
      ? AddressCheckReason.TimedOut
      : AddressCheckReason.NoAnswer;
  }

  /*
   * How many addresses an X-Forwarded-For header holds: "a, b" is two. A
   * header that came more than once, as Node joins it, counts each.
   */
  public static countForwardedFor(header: string | null | undefined): number {
    return String(header || "")
      .split(",")
      .filter((entry: string): boolean => {
        return entry.trim().length > 0;
      }).length;
  }

  /*
   * The proxy in front of OneUptime, from what answered and what the
   * request arrived with; null when nothing names one, as when OneUptime's
   * own ingress answers: its Server header is a bare "nginx"
   * (server_tokens off), and it writes no header of its own beyond those
   * every request carries.
   */
  public static getProxy(
    signs: AddressCheckProxySigns,
  ): AddressCheckProxy | null {
    const headers: Set<string> = new Set<string>(
      signs.proxyHeaders.map((name: string): string => {
        return name.toLowerCase();
      }),
    );
    const servers: Array<string> = [];
    const bodies: Array<string> = [];
    // Via, as the request arrived with it and as each answer came back with it.
    const vias: Array<string> = [String(signs.via || "")];

    for (const answer of signs.answers) {
      if (!answer) {
        continue;
      }

      const server: string = String(answer.headers["server"] || "")
        .trim()
        .toLowerCase();

      if (server) {
        servers.push(server);
      }

      if (answer.headers["cf-ray"]) {
        servers.push("cloudflare");
      }

      vias.push(String(answer.headers["via"] || ""));
      bodies.push(String(answer.body || "").toLowerCase());
    }

    const via: string = vias.join(" ").toLowerCase();
    const hasServer: (pattern: RegExp) => boolean = (
      pattern: RegExp,
    ): boolean => {
      return servers.some((server: string): boolean => {
        return pattern.test(server);
      });
    };

    if (
      hasServer(/cloudflare/) ||
      headers.has("cf-ray") ||
      headers.has("cf-connecting-ip")
    ) {
      return AddressCheckProxy.Cloudflare;
    }

    if (hasServer(/^awselb/) || headers.has("x-amzn-trace-id")) {
      return AddressCheckProxy.AwsLoadBalancer;
    }

    if (
      GOOGLE_VIA.test(via) ||
      hasServer(/^google frontend/) ||
      headers.has("x-cloud-trace-context")
    ) {
      return AddressCheckProxy.GoogleLoadBalancer;
    }

    if (
      headers.has("x-scheme") ||
      headers.has("x-forwarded-scheme") ||
      headers.has("x-original-forwarded-for")
    ) {
      return AddressCheckProxy.IngressNginx;
    }

    if (hasServer(/^caddy/)) {
      return AddressCheckProxy.Caddy;
    }

    if (hasServer(/^traefik/)) {
      return AddressCheckProxy.Traefik;
    }

    if (
      hasServer(/^envoy/) ||
      headers.has("x-envoy-external-address") ||
      headers.has("x-envoy-expected-rq-timeout-ms")
    ) {
      return AddressCheckProxy.Envoy;
    }

    if (hasServer(/^apache/)) {
      return AddressCheckProxy.Apache;
    }

    // Traefik writes both, Apache's mod_proxy the first alone.
    if (headers.has("x-forwarded-server")) {
      return headers.has("x-forwarded-port")
        ? AddressCheckProxy.Traefik
        : AddressCheckProxy.Apache;
    }

    if (hasServer(/haproxy/)) {
      return AddressCheckProxy.HaProxy;
    }

    /*
     * Nginx with its version, which OneUptime's ingress never sends, or a
     * bare "nginx" - in a header or an error page - when the request
     * passed a proxy before OneUptime's ingress: X-Forwarded-For held an
     * address more than the ingress's own.
     */
    if (hasServer(/^(nginx|openresty)\/\d/)) {
      return AddressCheckProxy.Nginx;
    }

    const isBehindAnother: boolean = (signs.forwardedForCount || 0) > 1;

    if (
      isBehindAnother &&
      (hasServer(/^(nginx|openresty)/) ||
        bodies.some((body: string): boolean => {
          return NGINX_ERROR_PAGE.test(body);
        }))
    ) {
      return AddressCheckProxy.Nginx;
    }

    return null;
  }

  /*
   * A WebSocket request for live updates: switched (101), or reached
   * OneUptime without its Upgrade header (engine.io's 400, code 3), or
   * answered by something else.
   */
  public static getWebSocketStep(
    answer: AddressCheckAnswer,
  ): AddressCheckStepResult {
    if (answer.status === null) {
      return AddressCheckUtil.notChecked(
        AddressCheckStep.WebSocket,
        AddressCheckUtil.reasonOfError(answer.error),
        answer.error,
      );
    }

    if (answer.status === 101) {
      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Ok,
        status: 101,
      });
    }

    return AddressCheckUtil.stepOf({
      step: AddressCheckStep.WebSocket,
      outcome: AddressCheckOutcome.Failed,
      reason:
        answer.status === 400 && ENGINE_IO_BAD_REQUEST.test(answer.body)
          ? AddressCheckReason.UpgradeDropped
          : AddressCheckReason.NotPassedOn,
      status: answer.status,
    });
  }

  /*
   * The bodies, in the order sent (ADDRESS_CHECK_BODY_SIZES): each that
   * OneUptime read whole got through; the first that did not says why - a
   * 413, another answer, or the connection closed while it was sent. A body
   * that did not finish in time says nothing of a limit.
   */
  public static getRequestSizeStep(
    sent: Array<{
      bytes: number;
      answer: AddressCheckAnswer;
      read: number | null;
    }>,
  ): AddressCheckStepResult {
    let largest: number | null = null;

    for (const body of sent) {
      if (body.answer.status === 200 && body.read === body.bytes) {
        largest = body.bytes;
        continue;
      }

      if (body.answer.status === 413) {
        return AddressCheckUtil.stepOf({
          step: AddressCheckStep.RequestSize,
          outcome: AddressCheckOutcome.Failed,
          reason: AddressCheckReason.TooLarge,
          status: 413,
          bytes: body.bytes,
        });
      }

      if (body.answer.status === null) {
        const reason: AddressCheckReason = AddressCheckUtil.reasonOfError(
          body.answer.error,
        );

        if (reason === AddressCheckReason.TimedOut) {
          return AddressCheckUtil.stepOf({
            step: AddressCheckStep.RequestSize,
            outcome: AddressCheckOutcome.NotChecked,
            reason: reason,
            error: body.answer.error,
            bytes: largest,
          });
        }

        return AddressCheckUtil.stepOf({
          step: AddressCheckStep.RequestSize,
          outcome: AddressCheckOutcome.Failed,
          reason: AddressCheckReason.ClosedWhileSending,
          error: body.answer.error,
          bytes: body.bytes,
        });
      }

      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.RequestSize,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.NotPassedOn,
        status: body.answer.status,
        bytes: body.bytes,
      });
    }

    return AddressCheckUtil.stepOf({
      step: AddressCheckStep.RequestSize,
      outcome:
        largest === null
          ? AddressCheckOutcome.NotChecked
          : AddressCheckOutcome.Ok,
      reason: largest === null ? AddressCheckReason.NoAnswer : null,
      bytes: largest,
    });
  }

  /*
   * A gRPC call over HTTPS: OneUptime answers every call with a
   * grpc-status, a refusal of the missing key included. Speaking no HTTP/2,
   * or answering without a grpc-status, the address carries no OTLP over
   * gRPC: worth knowing, for whoever sends it there.
   */
  public static getGrpcStep(
    answer: AddressCheckAnswer,
  ): AddressCheckStepResult {
    if (
      answer.alpn !== undefined &&
      answer.alpn !== null &&
      answer.alpn !== "h2"
    ) {
      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.Grpc,
        outcome: AddressCheckOutcome.Info,
        reason: AddressCheckReason.NoHttp2,
        value: answer.alpn || null,
      });
    }

    if (answer.status === null) {
      return AddressCheckUtil.notChecked(
        AddressCheckStep.Grpc,
        AddressCheckUtil.reasonOfError(answer.error),
        answer.error,
      );
    }

    if (answer.headers["grpc-status"] !== undefined) {
      return AddressCheckUtil.stepOf({
        step: AddressCheckStep.Grpc,
        outcome: AddressCheckOutcome.Ok,
        status: answer.status,
      });
    }

    return AddressCheckUtil.stepOf({
      step: AddressCheckStep.Grpc,
      outcome: AddressCheckOutcome.Info,
      reason: AddressCheckReason.NotPassedOn,
      status: answer.status,
    });
  }

  // One step's result, when the check made it.
  public static getStep(
    result: AddressCheckResult | null | undefined,
    step: AddressCheckStep,
  ): AddressCheckStepResult | null {
    return (
      (result?.steps || []).find((entry: AddressCheckStepResult): boolean => {
        return entry.step === step;
      }) || null
    );
  }

  // Found within the last ADDRESS_CHECK_KEEP_FOR_MS: still shown.
  public static isFresh(result: AddressCheckResult, now: Date): boolean {
    const checkedAt: number = Date.parse(result.checkedAt);

    return (
      Number.isFinite(checkedAt) &&
      now.getTime() - checkedAt < ADDRESS_CHECK_KEEP_FOR_MS &&
      checkedAt <= now.getTime() + 60 * 1000
    );
  }

  // A stored or answered result, read back; null when it is not one.
  public static parse(value: unknown): AddressCheckResult | null {
    if (!isObject(value)) {
      return null;
    }

    const checkedAt: string | null = readText(value["checkedAt"], 64);
    const address: string | null = readText(value["address"], 300);

    if (
      !checkedAt ||
      !Number.isFinite(Date.parse(checkedAt)) ||
      !address ||
      !HTTP_ADDRESS.test(address)
    ) {
      return null;
    }

    const steps: Array<AddressCheckStepResult> = [];
    const stepNames: Array<string> = Object.values(AddressCheckStep);
    const outcomes: Array<string> = Object.values(AddressCheckOutcome);
    const reasons: Array<string> = Object.values(AddressCheckReason);

    for (const row of Array.isArray(value["steps"]) ? value["steps"] : []) {
      if (
        !isObject(row) ||
        !stepNames.includes(String(row["step"])) ||
        !outcomes.includes(String(row["outcome"]))
      ) {
        continue;
      }

      const status: number | null = readCount(row["status"]);

      steps.push({
        step: row["step"] as AddressCheckStep,
        outcome: row["outcome"] as AddressCheckOutcome,
        reason: reasons.includes(String(row["reason"]))
          ? (row["reason"] as AddressCheckReason)
          : null,
        status:
          status !== null && status >= 100 && status <= 599 ? status : null,
        error: readText(row["error"], 120),
        bytes: readCount(row["bytes"]),
        value: readText(row["value"], 300),
      });
    }

    const proxies: Array<string> = Object.values(AddressCheckProxy);

    return {
      checkedAt: checkedAt,
      address: address,
      proxy: proxies.includes(String(value["proxy"]))
        ? (value["proxy"] as AddressCheckProxy)
        : null,
      server: readText(value["server"], 120),
      proxyHeaders: (Array.isArray(value["proxyHeaders"])
        ? value["proxyHeaders"]
        : []
      )
        .map((name: unknown): string => {
          return String(name || "").toLowerCase();
        })
        .filter((name: string): boolean => {
          return ADDRESS_CHECK_PROXY_HEADERS.includes(name);
        }),
      forwardedForCount: readCount(value["forwardedForCount"]),
      steps: steps.slice(0, Object.values(AddressCheckStep).length),
    };
  }
}
