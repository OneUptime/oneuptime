import { describe, expect, test } from "@jest/globals";
import NetworkCheckUtil, {
  NETWORK_CHECK_KEEP_FOR_MS,
  NETWORK_CHECK_MAX_HOSTS,
  NetworkCheckHostResult,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
  NetworkCheckTarget,
} from "../../../Types/InstallationHealth/NetworkCheck";

/*
 * WHAT THE NETWORK CHECK FOUND, AS IT IS KEPT AND READ (#12778).
 *
 * A failed step's code says what happened to a host: a name that did not
 * resolve, a connection refused, dropped or with no route, a certificate
 * not trusted. A setting's URL is a host to check; the same host and port
 * of one feature is checked once. What is kept is read back as it was
 * written, and nothing else: a stored answer is data, never trusted.
 */

const host: (
  data: Partial<NetworkCheckHostResult>,
) => NetworkCheckHostResult = (
  data: Partial<NetworkCheckHostResult>,
): NetworkCheckHostResult => {
  return {
    service: NetworkCheckService.SmsAndCalls,
    host: "api.twilio.com",
    port: 443,
    isTls: true,
    usesProxy: true,
    outcome: NetworkCheckOutcome.Reachable,
    via: null,
    latencyMs: 42,
    addresses: ["203.0.113.7"],
    issuer: "DigiCert Global G2 TLS RSA SHA256 2020 CA1 (DigiCert Inc)",
    error: null,
    ...data,
  };
};

describe("what a failed step means", () => {
  test.each([
    ["ENOTFOUND", NetworkCheckOutcome.DnsFailed],
    ["EAI_AGAIN", NetworkCheckOutcome.DnsFailed],
    ["ETIMEOUT", NetworkCheckOutcome.DnsFailed],
    ["ECONNREFUSED", NetworkCheckOutcome.Refused],
    ["ECONNRESET", NetworkCheckOutcome.Refused],
    ["ETIMEDOUT", NetworkCheckOutcome.TimedOut],
    ["ENETUNREACH", NetworkCheckOutcome.NoRoute],
    ["EHOSTUNREACH", NetworkCheckOutcome.NoRoute],
    ["UNABLE_TO_GET_ISSUER_CERT_LOCALLY", NetworkCheckOutcome.TlsFailed],
    ["SELF_SIGNED_CERT_IN_CHAIN", NetworkCheckOutcome.TlsFailed],
    ["DEPTH_ZERO_SELF_SIGNED_CERT", NetworkCheckOutcome.TlsFailed],
    ["CERT_HAS_EXPIRED", NetworkCheckOutcome.TlsFailed],
    ["ERR_TLS_CERT_ALTNAME_INVALID", NetworkCheckOutcome.TlsFailed],
    ["ERR_SSL_WRONG_VERSION_NUMBER", NetworkCheckOutcome.TlsFailed],
    ["EPROTO", NetworkCheckOutcome.Failed],
    ["", NetworkCheckOutcome.Failed],
  ])("%s is %s", (code: string, outcome: NetworkCheckOutcome) => {
    expect(NetworkCheckUtil.getOutcomeOfError(code)).toBe(outcome);
  });

  test("a code in lower case reads the same", () => {
    expect(NetworkCheckUtil.getOutcomeOfError("econnrefused")).toBe(
      NetworkCheckOutcome.Refused,
    );
    expect(NetworkCheckUtil.getOutcomeOfError(null)).toBe(
      NetworkCheckOutcome.Failed,
    );
  });

  test("only a host found reachable, or not checked, is no failure", () => {
    expect(
      Object.values(NetworkCheckOutcome).filter(
        (outcome: NetworkCheckOutcome): boolean => {
          return !NetworkCheckUtil.isFailure(outcome);
        },
      ),
    ).toEqual([NetworkCheckOutcome.Reachable, NetworkCheckOutcome.NotChecked]);
  });
});

describe("a setting's URL as a host to check", () => {
  test("an https URL is its host on 443, with TLS, through the proxy", () => {
    expect(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.Ai,
        "https://api.openai.com/v1",
      ),
    ).toEqual({
      service: NetworkCheckService.Ai,
      host: "api.openai.com",
      port: 443,
      isTls: true,
      usesProxy: true,
    });
  });

  test("an http URL with a port is that port, without TLS", () => {
    expect(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.Ai,
        "http://ollama:11434",
      ),
    ).toEqual({
      service: NetworkCheckService.Ai,
      host: "ollama",
      port: 11434,
      isTls: false,
      usesProxy: true,
    });
  });

  test("an IPv6 address loses its brackets", () => {
    expect(
      NetworkCheckUtil.getTargetOfUrl(
        NetworkCheckService.SmsAndCalls,
        "https://[fd00::5]:8443/send",
      )?.host,
    ).toBe("fd00::5");
  });

  test.each([null, undefined, "", "not a url", "ftp://files.example.com"])(
    "%s is no host",
    (url: string | null | undefined) => {
      expect(
        NetworkCheckUtil.getTargetOfUrl(NetworkCheckService.Updates, url),
      ).toBeNull();
    },
  );
});

describe("each host of a feature is checked once", () => {
  test("the same host and port of one feature is dropped; of another, kept", () => {
    const twilio: NetworkCheckTarget = {
      service: NetworkCheckService.SmsAndCalls,
      host: "api.twilio.com",
      port: 443,
      isTls: true,
      usesProxy: true,
    };

    expect(
      NetworkCheckUtil.withoutRepeats([
        twilio,
        { ...twilio, host: "API.TWILIO.COM" },
        { ...twilio, service: NetworkCheckService.WhatsApp },
      ]),
    ).toEqual([twilio, { ...twilio, service: NetworkCheckService.WhatsApp }]);
  });

  test(`at most ${NETWORK_CHECK_MAX_HOSTS} hosts`, () => {
    const targets: Array<NetworkCheckTarget> = Array.from(
      { length: NETWORK_CHECK_MAX_HOSTS + 5 },
      (_: unknown, index: number): NetworkCheckTarget => {
        return {
          service: NetworkCheckService.Ai,
          host: `llm-${index}.example.com`,
          port: 443,
          isTls: true,
          usesProxy: true,
        };
      },
    );

    expect(NetworkCheckUtil.withoutRepeats(targets)).toHaveLength(
      NETWORK_CHECK_MAX_HOSTS,
    );
  });
});

describe("what is kept is fresh for a day", () => {
  const checkedAt: Date = new Date("2026-12-04T10:00:00.000Z");
  const result: NetworkCheckResult = {
    checkedAt: checkedAt.toISOString(),
    resolvers: ["127.0.0.11"],
    hosts: [],
  };

  test("within a day it is shown", () => {
    expect(
      NetworkCheckUtil.isFresh(
        result,
        new Date(checkedAt.getTime() + NETWORK_CHECK_KEEP_FOR_MS - 1),
      ),
    ).toBe(true);
  });

  test("after a day it is not", () => {
    expect(
      NetworkCheckUtil.isFresh(
        result,
        new Date(checkedAt.getTime() + NETWORK_CHECK_KEEP_FOR_MS),
      ),
    ).toBe(false);
  });

  test("one from the future, past a clock's drift, is not", () => {
    expect(
      NetworkCheckUtil.isFresh(
        result,
        new Date(checkedAt.getTime() - 10 * 60 * 1000),
      ),
    ).toBe(false);
  });
});

describe("a kept result, read back", () => {
  test("reads back as it was written", () => {
    const result: NetworkCheckResult = {
      checkedAt: "2026-12-04T10:00:00.000Z",
      resolvers: ["10.0.0.2", "10.0.0.3"],
      hosts: [
        host({}),
        host({
          service: NetworkCheckService.Email,
          host: "smtp.example.com",
          port: 587,
          isTls: false,
          usesProxy: false,
          outcome: NetworkCheckOutcome.TimedOut,
          latencyMs: null,
          issuer: null,
          error: "ETIMEDOUT",
        }),
      ],
    };

    expect(NetworkCheckUtil.parse(JSON.parse(JSON.stringify(result)))).toEqual(
      result,
    );
  });

  test.each([null, "text", [], {}, { checkedAt: "yesterday" }])(
    "%p is no result",
    (value: unknown) => {
      expect(NetworkCheckUtil.parse(value)).toBeNull();
    },
  );

  test("a host that is not one is left out", () => {
    const parsed: NetworkCheckResult | null = NetworkCheckUtil.parse({
      checkedAt: "2026-12-04T10:00:00.000Z",
      resolvers: ["10.0.0.2", 7, ""],
      hosts: [
        host({}),
        { ...host({}), host: "<script>" },
        { ...host({}), port: 70000 },
        { ...host({}), service: "carrier-pigeon" },
        { ...host({}), outcome: "fine" },
        "api.twilio.com",
      ],
    });

    expect(parsed?.resolvers).toEqual(["10.0.0.2"]);
    expect(parsed?.hosts).toEqual([host({})]);
  });
});
