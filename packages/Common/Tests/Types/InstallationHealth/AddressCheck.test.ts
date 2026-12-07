import { describe, expect, test } from "@jest/globals";
import AddressCheckUtil, {
  ADDRESS_CHECK_BODY_SIZES,
  ADDRESS_CHECK_KEEP_FOR_MS,
  AddressCheckAnswer,
  AddressCheckOutcome,
  AddressCheckProxy,
  AddressCheckReason,
  AddressCheckResult,
  AddressCheckStep,
} from "../../../Types/InstallationHealth/AddressCheck";

/*
 * WHAT THE PROXY IN FRONT OF ONEUPTIME LETS THROUGH, JUDGED (#12976).
 *
 * The address check asks HTTP_PROTOCOL://HOST as a visitor does; these
 * judge its answers: which proxy answered, by its headers and error pages
 * (so its finding says that proxy's fix); whether a WebSocket request was
 * switched, reached OneUptime without its Upgrade header, or was answered
 * by something else; how large a body got through; whether gRPC was
 * answered. Nothing that did not answer counts as a failure.
 */

const answerOf: (
  status: number | null,
  headers?: Record<string, string>,
  body?: string,
  error?: string | null,
) => AddressCheckAnswer = (
  status: number | null,
  headers: Record<string, string> = {},
  body: string = "",
  error: string | null = null,
): AddressCheckAnswer => {
  return { status, headers, body, error };
};

const proxyOf: (
  answers: Array<AddressCheckAnswer | null>,
  signs?: {
    proxyHeaders?: Array<string>;
    via?: string | null;
    forwardedForCount?: number | null;
  },
) => AddressCheckProxy | null = (
  answers: Array<AddressCheckAnswer | null>,
  signs: {
    proxyHeaders?: Array<string>;
    via?: string | null;
    forwardedForCount?: number | null;
  } = {},
): AddressCheckProxy | null => {
  return AddressCheckUtil.getProxy({
    answers: answers,
    proxyHeaders: signs.proxyHeaders || [],
    via: signs.via ?? null,
    forwardedForCount: signs.forwardedForCount ?? 1,
  });
};

// Nginx's own error page, as it answers a body over client_max_body_size.
const NGINX_413_PAGE: string =
  "<html>\r\n<head><title>413 Request Entity Too Large</title></head>\r\n<body>\r\n<center><h1>413 Request Entity Too Large</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

describe("the proxy in front of OneUptime, by its answers", () => {
  test("OneUptime's own ingress answering is no proxy: a bare nginx, and one address in X-Forwarded-For", () => {
    expect(proxyOf([answerOf(200, { server: "nginx" })])).toBeNull();
    expect(
      proxyOf([answerOf(413, { server: "nginx" }, NGINX_413_PAGE)]),
    ).toBeNull();
    expect(proxyOf([null])).toBeNull();
  });

  test("Nginx with its version, or a bare nginx behind which the ingress saw another address", () => {
    expect(proxyOf([answerOf(200, { server: "nginx/1.24.0" })])).toBe(
      AddressCheckProxy.Nginx,
    );
    expect(proxyOf([answerOf(200, { server: "openresty/1.25.3.1" })])).toBe(
      AddressCheckProxy.Nginx,
    );
    expect(
      proxyOf([answerOf(200, { server: "nginx" })], { forwardedForCount: 2 }),
    ).toBe(AddressCheckProxy.Nginx);
    // Its error page names it, when its Server header was taken off.
    expect(
      proxyOf([answerOf(413, {}, NGINX_413_PAGE)], { forwardedForCount: 2 }),
    ).toBe(AddressCheckProxy.Nginx);
  });

  test("ingress-nginx by the headers it writes and OneUptime's ingress does not", () => {
    for (const header of [
      "x-scheme",
      "x-forwarded-scheme",
      "x-original-forwarded-for",
    ]) {
      expect(
        proxyOf([answerOf(200, { server: "nginx" })], {
          proxyHeaders: [header],
          forwardedForCount: 2,
        }),
      ).toBe(AddressCheckProxy.IngressNginx);
    }
  });

  test("CDNs and cloud load balancers before what stands behind them", () => {
    expect(
      proxyOf([answerOf(200, { server: "cloudflare", "cf-ray": "8f0c-AMS" })]),
    ).toBe(AddressCheckProxy.Cloudflare);
    expect(
      proxyOf([answerOf(200, { server: "nginx/1.24.0" })], {
        proxyHeaders: ["cf-connecting-ip"],
      }),
    ).toBe(AddressCheckProxy.Cloudflare);
    expect(proxyOf([answerOf(413, { server: "awselb/2.0" })])).toBe(
      AddressCheckProxy.AwsLoadBalancer,
    );
    expect(
      proxyOf([answerOf(200, { server: "nginx" })], {
        proxyHeaders: ["x-amzn-trace-id"],
      }),
    ).toBe(AddressCheckProxy.AwsLoadBalancer);
    expect(
      proxyOf([answerOf(200, { via: "1.1 google" })], {
        via: "1.1 google",
      }),
    ).toBe(AddressCheckProxy.GoogleLoadBalancer);
  });

  test("Caddy, Traefik, Envoy, Apache and HAProxy by their Server header, or the headers they write", () => {
    expect(proxyOf([answerOf(200, { server: "Caddy" })])).toBe(
      AddressCheckProxy.Caddy,
    );
    expect(proxyOf([answerOf(200, { server: "traefik" })])).toBe(
      AddressCheckProxy.Traefik,
    );
    expect(
      proxyOf([answerOf(200, {})], {
        proxyHeaders: ["x-forwarded-server", "x-forwarded-port"],
      }),
    ).toBe(AddressCheckProxy.Traefik);
    expect(
      proxyOf([answerOf(200, {})], { proxyHeaders: ["x-forwarded-server"] }),
    ).toBe(AddressCheckProxy.Apache);
    expect(proxyOf([answerOf(200, { server: "Apache/2.4.58 (Ubuntu)" })])).toBe(
      AddressCheckProxy.Apache,
    );
    expect(proxyOf([answerOf(200, { server: "envoy" })])).toBe(
      AddressCheckProxy.Envoy,
    );
    expect(proxyOf([answerOf(503, { server: "HAProxy" })])).toBe(
      AddressCheckProxy.HaProxy,
    );
  });
});

describe("a WebSocket request for live updates", () => {
  test("switched (101) got through", () => {
    expect(AddressCheckUtil.getWebSocketStep(answerOf(101))).toMatchObject({
      step: AddressCheckStep.WebSocket,
      outcome: AddressCheckOutcome.Ok,
      status: 101,
    });
  });

  test("engine.io's 400, code 3, is the request reaching OneUptime without its Upgrade header", () => {
    expect(
      AddressCheckUtil.getWebSocketStep(
        answerOf(400, {}, '{"code":3,"message":"Bad request"}'),
      ),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.UpgradeDropped,
      status: 400,
    });
  });

  test("any other answer was something else's", () => {
    expect(AddressCheckUtil.getWebSocketStep(answerOf(502))).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.NotPassedOn,
      status: 502,
    });
    expect(
      AddressCheckUtil.getWebSocketStep(answerOf(400, {}, "Bad Request")),
    ).toMatchObject({ reason: AddressCheckReason.NotPassedOn });
  });

  test("no answer is not checked, never a failure", () => {
    expect(
      AddressCheckUtil.getWebSocketStep(answerOf(null, {}, "", "ETIMEDOUT")),
    ).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      reason: AddressCheckReason.TimedOut,
      error: "ETIMEDOUT",
    });
    expect(
      AddressCheckUtil.getWebSocketStep(answerOf(null, {}, "", "ECONNRESET")),
    ).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      reason: AddressCheckReason.NoAnswer,
    });
  });
});

describe("bodies of 5 MB, then 50 MB", () => {
  const [SMALL, LARGE] = ADDRESS_CHECK_BODY_SIZES as [number, number];

  const read: (bytes: number) => {
    bytes: number;
    answer: AddressCheckAnswer;
    read: number | null;
  } = (
    bytes: number,
  ): { bytes: number; answer: AddressCheckAnswer; read: number | null } => {
    return { bytes, answer: answerOf(200), read: bytes };
  };

  test("are 5 and 50 MB", () => {
    expect(ADDRESS_CHECK_BODY_SIZES).toEqual([5000000, 50000000]);
  });

  test("both read whole by OneUptime got through", () => {
    expect(
      AddressCheckUtil.getRequestSizeStep([read(SMALL), read(LARGE)]),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Ok,
      bytes: LARGE,
    });
  });

  test("a 413 is a limit, with the body it refused", () => {
    expect(
      AddressCheckUtil.getRequestSizeStep([
        { bytes: SMALL, answer: answerOf(413), read: null },
      ]),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.TooLarge,
      status: 413,
      bytes: SMALL,
    });
    expect(
      AddressCheckUtil.getRequestSizeStep([
        read(SMALL),
        { bytes: LARGE, answer: answerOf(413), read: null },
      ]),
    ).toMatchObject({ reason: AddressCheckReason.TooLarge, bytes: LARGE });
  });

  test("a connection closed while the body was sent, or another answer, did not let it through", () => {
    expect(
      AddressCheckUtil.getRequestSizeStep([
        { bytes: SMALL, answer: answerOf(null, {}, "", "EPIPE"), read: null },
      ]),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.ClosedWhileSending,
      error: "EPIPE",
      bytes: SMALL,
    });
    expect(
      AddressCheckUtil.getRequestSizeStep([
        { bytes: SMALL, answer: answerOf(502), read: null },
      ]),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Failed,
      reason: AddressCheckReason.NotPassedOn,
      status: 502,
    });
  });

  test("a body that did not finish in time says nothing of a limit", () => {
    expect(
      AddressCheckUtil.getRequestSizeStep([
        read(SMALL),
        {
          bytes: LARGE,
          answer: answerOf(null, {}, "", "ETIMEDOUT"),
          read: null,
        },
      ]),
    ).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      reason: AddressCheckReason.TimedOut,
      bytes: SMALL,
    });
    expect(AddressCheckUtil.getRequestSizeStep([])).toMatchObject({
      outcome: AddressCheckOutcome.NotChecked,
      bytes: null,
    });
  });
});

describe("a gRPC call over HTTPS", () => {
  test("answered with a grpc-status got through: OneUptime answers every call with one", () => {
    expect(
      AddressCheckUtil.getGrpcStep({
        ...answerOf(200, { "grpc-status": "16" }),
        alpn: "h2",
      }),
    ).toMatchObject({ outcome: AddressCheckOutcome.Ok, status: 200 });
  });

  test("no HTTP/2, or an answer without a grpc-status, is worth knowing, never a failure", () => {
    expect(
      AddressCheckUtil.getGrpcStep({ ...answerOf(null), alpn: "http/1.1" }),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Info,
      reason: AddressCheckReason.NoHttp2,
      value: "http/1.1",
    });
    expect(
      AddressCheckUtil.getGrpcStep({ ...answerOf(404), alpn: "h2" }),
    ).toMatchObject({
      outcome: AddressCheckOutcome.Info,
      reason: AddressCheckReason.NotPassedOn,
      status: 404,
    });
    expect(
      AddressCheckUtil.getGrpcStep({
        ...answerOf(null, {}, "", "ECONNRESET"),
        alpn: "h2",
      }),
    ).toMatchObject({ outcome: AddressCheckOutcome.NotChecked });
  });
});

describe("what the check found, kept and read back", () => {
  const NOW: Date = new Date("2026-12-06T10:00:00.000Z");

  const RESULT: AddressCheckResult = {
    checkedAt: "2026-12-06T09:00:00.000Z",
    address: "https://oneuptime.example.com",
    proxy: AddressCheckProxy.Nginx,
    server: "nginx/1.24.0",
    proxyHeaders: ["via"],
    forwardedForCount: 2,
    steps: [
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.Dns,
        outcome: AddressCheckOutcome.Ok,
        value: "203.0.113.10",
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.WebSocket,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.UpgradeDropped,
        status: 400,
      }),
      AddressCheckUtil.stepOf({
        step: AddressCheckStep.RequestSize,
        outcome: AddressCheckOutcome.Failed,
        reason: AddressCheckReason.TooLarge,
        status: 413,
        bytes: 5000000,
      }),
    ],
  };

  test("reads back what it kept", () => {
    expect(AddressCheckUtil.parse(JSON.parse(JSON.stringify(RESULT)))).toEqual(
      RESULT,
    );
    expect(
      AddressCheckUtil.getStep(RESULT, AddressCheckStep.RequestSize)?.bytes,
    ).toBe(5000000);
    expect(AddressCheckUtil.getStep(RESULT, AddressCheckStep.Grpc)).toBeNull();
    expect(AddressCheckUtil.getStep(null, AddressCheckStep.Grpc)).toBeNull();
  });

  test("leaves out what is not one: unknown steps, proxies and headers, statuses out of range", () => {
    expect(AddressCheckUtil.parse(null)).toBeNull();
    expect(
      AddressCheckUtil.parse({ ...RESULT, checkedAt: "yesterday" }),
    ).toBeNull();
    expect(
      AddressCheckUtil.parse({ ...RESULT, address: "javascript:alert(1)" }),
    ).toBeNull();

    const parsed: AddressCheckResult | null = AddressCheckUtil.parse({
      ...RESULT,
      proxy: "squid",
      proxyHeaders: ["via", "authorization", "CF-RAY"],
      steps: [
        { step: "teleport", outcome: "ok" },
        { step: "websocket", outcome: "maybe" },
        { step: "grpc", outcome: "info", status: 1000, reason: "because" },
      ],
    });

    expect(parsed?.proxy).toBeNull();
    expect(parsed?.proxyHeaders).toEqual(["via", "cf-ray"]);
    expect(parsed?.steps).toEqual([
      {
        step: AddressCheckStep.Grpc,
        outcome: AddressCheckOutcome.Info,
        reason: null,
        status: null,
        error: null,
        bytes: null,
        value: null,
      },
    ]);
  });

  test("is shown for a day, and not from the future", () => {
    expect(AddressCheckUtil.isFresh(RESULT, NOW)).toBe(true);
    expect(
      AddressCheckUtil.isFresh(
        RESULT,
        new Date(Date.parse(RESULT.checkedAt) + ADDRESS_CHECK_KEEP_FOR_MS),
      ),
    ).toBe(false);
    expect(
      AddressCheckUtil.isFresh(
        { ...RESULT, checkedAt: "2026-12-06T11:00:00.000Z" },
        NOW,
      ),
    ).toBe(false);
  });

  test("counts the addresses X-Forwarded-For held", () => {
    expect(AddressCheckUtil.countForwardedFor("203.0.113.7")).toBe(1);
    expect(AddressCheckUtil.countForwardedFor("203.0.113.7, 10.0.0.2")).toBe(2);
    expect(AddressCheckUtil.countForwardedFor(" , ")).toBe(0);
    expect(AddressCheckUtil.countForwardedFor(undefined)).toBe(0);
  });
});
