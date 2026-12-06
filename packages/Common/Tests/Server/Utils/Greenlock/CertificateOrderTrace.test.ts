/**
 * What a certificate order's requests met (#12969), through acme-client's
 * own axios instance as GreenlockUtil routes it: the request that got no
 * answer, which acme-client 5.4 hides behind a TypeError, and Let's
 * Encrypt's last problem, whose type acme-client drops. And a rate limit
 * whose Retry-After is hours away fails the order at once instead of
 * holding it for those hours, five times over.
 *
 * No request leaves the test: each one is answered by an adapter of its
 * own, the way axios's http adapter settles an answer.
 */

import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import CertificateOrderTrace, {
  CertificateOrderTraceData,
} from "../../../../Server/Utils/Greenlock/CertificateOrderTrace";
import acme from "acme-client";
import {
  AxiosError,
  AxiosResponse,
  InternalAxiosRequestConfig,
  RawAxiosResponseHeaders,
} from "axios";
import { afterEach, beforeAll, describe, expect, test } from "@jest/globals";

const DIRECTORY_URL: string = "https://acme-v02.api.letsencrypt.org/directory";

const RATE_LIMITED: string =
  "too many certificates (5) already issued for this exact set of identifiers in the last 168h0m0s, retry after 2026-12-05 10:00:00 UTC";

type Adapter = (config: InternalAxiosRequestConfig) => Promise<AxiosResponse>;

// An answer, settled as axios's http adapter settles it.
function answer(
  config: InternalAxiosRequestConfig,
  status: number,
  data: unknown,
  headers: RawAxiosResponseHeaders = {},
): Promise<AxiosResponse> {
  const response: AxiosResponse = {
    status: status,
    statusText: "",
    headers: headers,
    config: config,
    data: data,
  };

  if (config.validateStatus && !config.validateStatus(status)) {
    return Promise.reject(
      new AxiosError(
        `Request failed with status code ${status}`,
        AxiosError.ERR_BAD_REQUEST,
        config,
        null,
        response,
      ),
    );
  }

  return Promise.resolve(response);
}

// A request, as acme-client's HTTP client sends one.
function request(
  url: string,
  adapter: Adapter,
): Promise<AxiosResponse<unknown>> {
  return acme.axios.request({
    url: url,
    method: "get",
    validateStatus: null,
    adapter: adapter,
  });
}

// acme-client's own settings, on its axios instance's defaults.
function acmeSettings(): { retryMaxAttempts: number } {
  return (
    acme.axios.defaults as unknown as {
      acmeSettings: { retryMaxAttempts: number };
    }
  ).acmeSettings;
}

const RETRY_MAX_ATTEMPTS: number = acmeSettings().retryMaxAttempts;

describe("CertificateOrderTrace", () => {
  beforeAll(() => {
    GreenlockUtil.routeAcmeRequests();
  });

  afterEach(() => {
    acmeSettings().retryMaxAttempts = RETRY_MAX_ATTEMPTS;
  });

  test("keeps the request that got no answer, which acme-client hides", async () => {
    // acme-client retries such a request first, for over a minute.
    acmeSettings().retryMaxAttempts = 0;

    const trace: CertificateOrderTraceData = {};

    const failure: unknown = await CertificateOrderTrace.run(
      trace,
      async (): Promise<unknown> => {
        try {
          await request(
            DIRECTORY_URL,
            (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
              return Promise.reject(
                new AxiosError(
                  "getaddrinfo ENOTFOUND acme-v02.api.letsencrypt.org",
                  "ENOTFOUND",
                  config,
                ),
              );
            },
          );
        } catch (err) {
          return err;
        }

        return null;
      },
    );

    // What acme-client throws in its place.
    expect(failure).toBeInstanceOf(TypeError);
    expect((failure as TypeError).message).toContain("reading 'config'");
    expect(trace.networkFailure).toEqual({
      url: DIRECTORY_URL,
      code: "ENOTFOUND",
      message: "getaddrinfo ENOTFOUND acme-v02.api.letsencrypt.org",
    });
  });

  test("keeps the type of Let's Encrypt's problem, from a challenge it found invalid", async () => {
    const trace: CertificateOrderTraceData = {};

    await CertificateOrderTrace.run(trace, async (): Promise<void> => {
      await request(
        "https://acme-v02.api.letsencrypt.org/acme/chall/1/2/3",
        (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
          return answer(config, 200, {
            type: "http-01",
            status: "invalid",
            error: {
              type: "urn:ietf:params:acme:error:dns",
              detail: "DNS problem: NXDOMAIN looking up A for status.acme.com",
            },
          });
        },
      );
    });

    expect(trace.problem).toEqual({
      type: "urn:ietf:params:acme:error:dns",
      detail: "DNS problem: NXDOMAIN looking up A for status.acme.com",
    });
  });

  test("does not wait out a rate limit's Retry-After of a day: the order fails at once", async () => {
    const trace: CertificateOrderTraceData = {};
    let asked: number = 0;

    const response: AxiosResponse<unknown> = await CertificateOrderTrace.run(
      trace,
      (): Promise<AxiosResponse<unknown>> => {
        return request(
          "https://acme-v02.api.letsencrypt.org/acme/new-order",
          (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
            asked++;
            return answer(
              config,
              429,
              {
                type: "urn:ietf:params:acme:error:rateLimited",
                detail: RATE_LIMITED,
              },
              { "retry-after": "86400" },
            );
          },
        );
      },
    );

    expect(response.status).toBe(429);
    expect(asked).toBe(1);
    expect(trace.problem).toEqual({
      type: "urn:ietf:params:acme:error:rateLimited",
      detail: RATE_LIMITED,
    });
  });

  test("still retries a 429 that asks to wait a second", async () => {
    let asked: number = 0;

    const response: AxiosResponse<unknown> = await request(
      "https://acme-v02.api.letsencrypt.org/acme/new-nonce",
      (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
        asked++;
        return asked === 1
          ? answer(config, 429, {}, { "retry-after": "1" })
          : answer(config, 200, {});
      },
    );

    expect(response.status).toBe(200);
    expect(asked).toBe(2);
  });

  test("readRetryAfterInSeconds reads seconds and dates", () => {
    const now: Date = new Date("2026-12-04T10:00:00.000Z");

    expect(CertificateOrderTrace.readRetryAfterInSeconds("120", now)).toBe(120);
    expect(
      CertificateOrderTrace.readRetryAfterInSeconds(
        "Fri, 04 Dec 2026 11:00:00 GMT",
        now,
      ),
    ).toBe(3600);
    expect(CertificateOrderTrace.readRetryAfterInSeconds(undefined, now)).toBe(
      0,
    );
  });

  // Read by Common's RetryAfter (#8928): no wait of its own for what is no Retry-After, and a day is a day.
  test("readRetryAfterInSeconds reads what is no Retry-After as none, and a long wait whole", () => {
    const now: Date = new Date("2026-12-04T10:00:00.000Z");

    expect(CertificateOrderTrace.readRetryAfterInSeconds("-5", now)).toBe(0);
    expect(CertificateOrderTrace.readRetryAfterInSeconds("1.5", now)).toBe(0);
    expect(CertificateOrderTrace.readRetryAfterInSeconds("86400", now)).toBe(
      86400,
    );
  });
});
