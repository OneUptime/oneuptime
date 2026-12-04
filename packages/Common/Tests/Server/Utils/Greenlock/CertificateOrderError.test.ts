/**
 * What a failed certificate order says (#12969): Let's Encrypt's own reason
 * and the one thing to do about it, a failed fetch of OneUptime's own
 * challenge said as such, and Let's Encrypt out of reach said with the way
 * the request went - not one sentence about ports 80 and 443 for all of
 * them.
 */

import CertificateOrderError, {
  CERTIFICATE_ORDER_SUPPORT_SENTENCE,
  CertificateOrderErrorAnswer,
  CertificateOrderErrorFacts,
} from "../../../../Server/Utils/Greenlock/CertificateOrderError";
import { CertificateOrderFailureCause } from "../../../../Types/CustomDomain/CertificateOrderFailureCause";
import { describe, expect, test } from "@jest/globals";

const DOMAIN: string = "status.acme.com";

// acme-client's message is the detail of Let's Encrypt's problem.
const LETS_ENCRYPT_ANSWERS: {
  dns: string;
  caa: string;
  rateLimit: string;
  accountRateLimit: string;
  timeout: string;
  incorrectResponse: string;
  rejected: string;
} = {
  dns: `DNS problem: NXDOMAIN looking up A for ${DOMAIN} - check that a DNS record exists for this domain`,
  caa: "CAA record for acme.com prevents issuance",
  rateLimit:
    "too many certificates (5) already issued for this exact set of identifiers in the last 168h0m0s, retry after 2026-12-05 10:00:00 UTC: see https://letsencrypt.org/docs/rate-limits/#new-certificates-per-exact-set-of-hostnames",
  accountRateLimit:
    "too many new orders (300) from this account in the last 3h0m0s, retry after 2026-12-04 15:00:00 UTC: see https://letsencrypt.org/docs/rate-limits/#new-orders-per-account",
  timeout: `203.0.113.7: Fetching http://${DOMAIN}/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem)`,
  incorrectResponse: `203.0.113.7: Invalid response from http://${DOMAIN}/.well-known/acme-challenge/abc: 404`,
  rejected:
    'Error creating new order :: Cannot issue for "intranet.local": Domain name does not end with a valid public suffix (TLD)',
};

function describeError(
  error: unknown,
  facts?: Partial<CertificateOrderErrorFacts>,
): CertificateOrderErrorAnswer {
  return CertificateOrderError.describe({
    domain: DOMAIN,
    error: error,
    isPrimaryHost: false,
    isBillingEnabled: false,
    proxyOf: (): string | null => {
      return null;
    },
    ...(facts || {}),
  });
}

// What acme-client 5.4 throws for a request that got no answer at all.
function hiddenNetworkFailure(): TypeError {
  return new TypeError(
    "Cannot read properties of undefined (reading 'config')",
  );
}

describe("CertificateOrderError", () => {
  describe("Let's Encrypt's answer, and the next step of its kind", () => {
    test.each([
      [
        "a DNS problem",
        LETS_ENCRYPT_ANSWERS.dns,
        CertificateOrderFailureCause.Dns,
        `Check the DNS records of ${DOMAIN}: its CNAME record must point at OneUptime`,
      ],
      [
        "a CAA record",
        LETS_ENCRYPT_ANSWERS.caa,
        CertificateOrderFailureCause.Caa,
        'Add letsencrypt.org to that CAA record (0 issue "letsencrypt.org")',
      ],
      [
        "a rate limit, with the time it passes",
        LETS_ENCRYPT_ANSWERS.rateLimit,
        CertificateOrderFailureCause.NameRateLimit,
        "Nothing to change: Let's Encrypt allows another order after 2026-12-05 10:00 UTC",
      ],
      [
        "the installation account's rate limit",
        LETS_ENCRYPT_ANSWERS.accountRateLimit,
        CertificateOrderFailureCause.AccountRateLimit,
        "this installation's Let's Encrypt account may order again after 2026-12-04 15:00 UTC",
      ],
      [
        "a connection that timed out",
        LETS_ENCRYPT_ANSWERS.timeout,
        CertificateOrderFailureCause.Connection,
        `Let's Encrypt must reach ${DOMAIN} on port 80: open port 80 of this server to the internet`,
      ],
      [
        "an answer that is not the challenge",
        LETS_ENCRYPT_ANSWERS.incorrectResponse,
        CertificateOrderFailureCause.IncorrectResponse,
        "a proxy that does not pass /.well-known/acme-challenge/ on to OneUptime",
      ],
      [
        "a name it does not issue for",
        LETS_ENCRYPT_ANSWERS.rejected,
        CertificateOrderFailureCause.RejectedName,
        "Let's Encrypt issues certificates only for public domain names it allows",
      ],
    ])(
      "%s",
      (
        _kind: string,
        detail: string,
        cause: CertificateOrderFailureCause,
        nextStep: string,
      ) => {
        const answer: CertificateOrderErrorAnswer = describeError(
          new Error(detail),
        );

        expect(answer.cause).toBe(cause);
        expect(answer.message).toContain(
          `Let's Encrypt refused the certificate for ${DOMAIN}: ${detail}`,
        );
        expect(answer.message).toContain(nextStep);
        expect(answer.message).not.toContain("port 443");
      },
    );

    test("HOST's DNS problem points its own record at this server", () => {
      expect(
        describeError(new Error(LETS_ENCRYPT_ANSWERS.dns), {
          isPrimaryHost: true,
        }).message,
      ).toContain(`Point the A or AAAA record of ${DOMAIN} at this server.`);
    });

    test("the problem's type, when the order's trace has it, decides over the words", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        new Error("Issuance for this name is not allowed today"),
        {
          problem: {
            type: "urn:ietf:params:acme:error:caa",
            detail: "Issuance for this name is not allowed today",
          },
        },
      );

      expect(answer.cause).toBe(CertificateOrderFailureCause.Caa);
      expect(answer.message).toContain(
        "Let's Encrypt refused the certificate for status.acme.com: Issuance for this name is not allowed today.",
      );
    });

    test("a problem it has no words for is still Let's Encrypt's answer", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        new Error("The service is down for maintenance"),
        {
          problem: {
            type: "urn:ietf:params:acme:error:serverInternal",
            detail: "The service is down for maintenance",
          },
        },
      );

      expect(answer.cause).toBe(CertificateOrderFailureCause.Other);
      expect(answer.message).toBe(
        "Let's Encrypt refused the certificate for status.acme.com: The service is down for maintenance. OneUptime orders again by itself.",
      );
    });

    test("secondary validation's answers are read the same", () => {
      expect(
        describeError(
          new Error(
            `During secondary validation: ${LETS_ENCRYPT_ANSWERS.timeout}`,
          ),
        ).cause,
      ).toBe(CertificateOrderFailureCause.Connection);
    });
  });

  describe("OneUptime's own fetch of the challenge, before Let's Encrypt is asked", () => {
    test("an answer without the challenge", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        new Error(`Authorization not found in HTTP response from ${DOMAIN}`),
      );

      expect(answer.cause).toBe(CertificateOrderFailureCause.SelfCheck);
      expect(answer.message).toContain(
        `OneUptime could not fetch its own challenge at http://${DOMAIN}/.well-known/acme-challenge/ from inside its network`,
      );
      expect(answer.message).toContain("the answer did not hold the challenge");
      expect(answer.message).toContain("hairpin NAT, split DNS");
      expect(answer.message).not.toContain("Let's Encrypt refused");
    });

    test("a refused connection, which acme-client hides, read from the order's trace", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        hiddenNetworkFailure(),
        {
          networkFailure: {
            url: `http://${DOMAIN}:80/.well-known/acme-challenge/abc`,
            code: "ECONNREFUSED",
            message: "connect ECONNREFUSED 10.0.0.5:80",
          },
        },
      );

      expect(answer.cause).toBe(CertificateOrderFailureCause.SelfCheck);
      expect(answer.message).toContain(
        "the connection was refused (ECONNREFUSED)",
      );
      expect(answer.message).not.toContain("Let's Encrypt refused");
    });

    test("an HTTP error from the challenge's address, through the outbound proxy", () => {
      const error: Error & {
        config?: { url: string };
        response?: { status: number };
      } = new Error("Request failed with status code 502");
      error.config = {
        url: `http://${DOMAIN}:80/.well-known/acme-challenge/abc`,
      };
      error.response = { status: 502 };

      const answer: CertificateOrderErrorAnswer = describeError(error, {
        proxyOf: (): string => {
          return "proxy.internal:3128";
        },
      });

      expect(answer.cause).toBe(CertificateOrderFailureCause.SelfCheck);
      expect(answer.message).toContain(
        "from inside its network (through the outbound proxy proxy.internal:3128)",
      );
      expect(answer.message).toContain("it answered HTTP 502");
    });
  });

  describe("Let's Encrypt out of reach", () => {
    const directoryUnanswered: Partial<CertificateOrderErrorFacts> = {
      networkFailure: {
        url: "https://acme-v02.api.letsencrypt.org/directory",
        code: "ENOTFOUND",
        message: "getaddrinfo ENOTFOUND acme-v02.api.letsencrypt.org",
      },
    };

    test("directly", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        hiddenNetworkFailure(),
        directoryUnanswered,
      );

      expect(answer.cause).toBe(
        CertificateOrderFailureCause.LetsEncryptUnreachable,
      );
      expect(answer.message).toBe(
        "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) directly, without a proxy: the name does not resolve (ENOTFOUND). Let this server make HTTPS requests to acme-v02.api.letsencrypt.org, or set HTTPS_PROXY to the proxy it must go through.",
      );
    });

    test("through the outbound proxy, named without its password", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        hiddenNetworkFailure(),
        {
          ...directoryUnanswered,
          proxyOf: (url: URL): string | null => {
            return url.hostname === "acme-v02.api.letsencrypt.org"
              ? "proxy.internal:3128"
              : null;
          },
        },
      );

      expect(answer.message).toContain(
        "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) through the outbound proxy proxy.internal:3128: the name does not resolve (ENOTFOUND).",
      );
      expect(answer.message).toContain(
        "Check that the proxy lets this server reach acme-v02.api.letsencrypt.org over HTTPS.",
      );
    });

    test("a directory that answers with an error", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        new Error(
          "Attempting to read ACME directory returned error 407: https://acme-v02.api.letsencrypt.org/directory",
        ),
      );

      expect(answer.cause).toBe(
        CertificateOrderFailureCause.LetsEncryptUnreachable,
      );
      expect(answer.message).toContain(
        "the proxy asked for a user name and password (HTTP 407)",
      );
    });
  });

  describe("on OneUptime Cloud", () => {
    test("a cause the domain's owner can fix is still said", () => {
      const answer: CertificateOrderErrorAnswer = describeError(
        new Error(LETS_ENCRYPT_ANSWERS.caa),
        { isBillingEnabled: true },
      );

      expect(answer.message).toContain(LETS_ENCRYPT_ANSWERS.caa);
      expect(answer.message).not.toContain("support@oneuptime.com");
    });

    test.each([
      [
        "the shared account's rate limit",
        new Error(LETS_ENCRYPT_ANSWERS.accountRateLimit),
      ],
      ["an error nobody expected", new Error("connection pool exhausted")],
    ])("%s says to contact support", (_kind: string, error: Error) => {
      expect(describeError(error, { isBillingEnabled: true }).message).toBe(
        CERTIFICATE_ORDER_SUPPORT_SENTENCE(DOMAIN),
      );
    });

    test("Let's Encrypt out of reach says to contact support", () => {
      expect(
        describeError(hiddenNetworkFailure(), {
          isBillingEnabled: true,
          networkFailure: {
            url: "https://acme-v02.api.letsencrypt.org/directory",
            code: "ETIMEDOUT",
            message: "connect ETIMEDOUT",
          },
        }).message,
      ).toBe(CERTIFICATE_ORDER_SUPPORT_SENTENCE(DOMAIN));
    });
  });

  test("an error that is not Let's Encrypt's says what it was, and where to look", () => {
    const answer: CertificateOrderErrorAnswer = describeError(
      new Error("connection pool exhausted"),
    );

    expect(answer.cause).toBe(CertificateOrderFailureCause.Other);
    expect(answer.message).toBe(
      `Unable to order certificate for ${DOMAIN}: connection pool exhausted. OneUptime orders again by itself. If it keeps failing, look for ${DOMAIN} in the app and worker logs; LOG_LEVEL=DEBUG logs each step.`,
    );
  });

  test("a long answer is cut", () => {
    const answer: CertificateOrderErrorAnswer = describeError(
      new Error(
        `${LETS_ENCRYPT_ANSWERS.incorrectResponse} ${"x".repeat(2000)}`,
      ),
    );

    expect(answer.message.length).toBeLessThan(800);
    expect(answer.message).toContain("...");
  });

  test("readRetryAfter reads Let's Encrypt's time, and nothing else", () => {
    expect(
      CertificateOrderError.readRetryAfter(
        LETS_ENCRYPT_ANSWERS.rateLimit,
      )?.toISOString(),
    ).toBe("2026-12-05T10:00:00.000Z");
    expect(
      CertificateOrderError.readRetryAfter(LETS_ENCRYPT_ANSWERS.caa),
    ).toBeNull();
  });
});
