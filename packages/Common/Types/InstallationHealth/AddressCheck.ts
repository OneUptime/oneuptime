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
 * The server (rust/crates/ou-admin/src/address_check.rs) asks the way a
 * visitor does, through HTTP_PROTOCOL://HOST, whether each gets through.
 * `npm run doctor`, diagnose.sh and Admin > Health > Network & domains ask
 * for it, never anything on its own, and say what failed in the same words,
 * with the fix for the proxy the answers name. This is what it answers, as
 * those pages read it.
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

/*
 * The most a refused body may be for the finding to be one to fix: what
 * every upload and batch needs. Over it, only the largest uploads fail.
 */
export const ADDRESS_CHECK_FIX_BODY_BYTES: number = 5 * 1000 * 1000;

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
