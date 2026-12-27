import {
  getRequestFailureDescriptionText,
  readRequestFailureDescription,
  REQUEST_FAILURE_DESCRIPTIONS,
  RequestFailureDescription,
  RequestFailureDescriptionReading,
  writeRequestFailureDescription,
} from "../../Utils/Monitor/RequestFailureDescriptions";
import { dashboardTranslator } from "../Helpers/DashboardLocales";
import { describe, expect, test } from "@jest/globals";

/*
 * THE WEBSITE AND API CHECKS' ERROR DETAILS, READ IN THE READER'S LANGUAGE
 * (#8001).
 *
 * Each explanation the probe stores for a failed Website or API request is
 * one of RequestFailureDescriptions', so the summaries read it back and draw
 * it in the reader's language while English stays character for character as
 * stored.
 */

interface FailedRequest {
  name: string;
  description: RequestFailureDescription;
  values?: RequestFailureDescriptionReading["values"];
}

const FAILED_REQUESTS: Array<FailedRequest> = [
  {
    name: "a target the guard refused as invalid",
    description: RequestFailureDescription.InvalidTarget,
    values: { message: "Monitor target URL is not valid." },
  },
  {
    name: "a target the guard could not reach",
    description: RequestFailureDescription.TargetUnreachable,
  },
  {
    name: "a connection the probe could not open",
    description: RequestFailureDescription.ProbeCouldNotConnect,
  },
  {
    name: "an IPv6 connection the probe could not open",
    description: RequestFailureDescription.ProbeCouldNotConnectOverIPv6,
  },
  {
    name: "a probe that cannot send IPv6",
    description: RequestFailureDescription.ProbeCannotSendIPv6,
  },
  {
    name: "no IPv6 route",
    description: RequestFailureDescription.NoIPv6Route,
  },
  {
    name: "a network that cannot be reached",
    description: RequestFailureDescription.NetworkUnreachable,
  },
  {
    name: "a name that did not resolve",
    description: RequestFailureDescription.DnsResolutionFailed,
  },
  {
    name: "a refused connection",
    description: RequestFailureDescription.ConnectionRefused,
  },
  {
    name: "a reset connection",
    description: RequestFailureDescription.ConnectionReset,
  },
  {
    name: "an aborted connection",
    description: RequestFailureDescription.ConnectionAborted,
  },
  {
    name: "a request that timed out",
    description: RequestFailureDescription.RequestTimedOut,
  },
  {
    name: "a revoked certificate",
    description: RequestFailureDescription.CertificateRevoked,
  },
  {
    name: "an expired certificate",
    description: RequestFailureDescription.CertificateExpired,
  },
  {
    name: "a self-signed certificate",
    description: RequestFailureDescription.SelfSignedCertificate,
  },
  {
    name: "an unknown authority",
    description: RequestFailureDescription.CertificateUnknownAuthority,
  },
  {
    name: "a TLS handshake",
    description: RequestFailureDescription.TlsHandshakeFailed,
  },
  {
    name: "a network error",
    description: RequestFailureDescription.NetworkError,
  },
  {
    name: "an unreachable host",
    description: RequestFailureDescription.HostUnreachable,
  },
  {
    name: "a 503",
    description: RequestFailureDescription.HttpServerError,
    values: { status: "503" },
  },
  {
    name: "a 404",
    description: RequestFailureDescription.HttpNotFound,
    values: { status: "404" },
  },
  {
    name: "a 403",
    description: RequestFailureDescription.HttpForbidden,
    values: { status: "403" },
  },
  {
    name: "a 401",
    description: RequestFailureDescription.HttpUnauthorized,
    values: { status: "401" },
  },
  {
    name: "a 400",
    description: RequestFailureDescription.HttpBadRequest,
    values: { status: "400" },
  },
  {
    name: "a 429",
    description: RequestFailureDescription.HttpClientError,
    values: { status: "429" },
  },
  {
    name: "a 302",
    description: RequestFailureDescription.HttpStatus,
    values: { status: "302" },
  },
  {
    name: "a request with no response",
    description: RequestFailureDescription.NoResponse,
  },
  {
    name: "anything else",
    description: RequestFailureDescription.RequestFailed,
    values: { message: "Something unexpected" },
  },
];

describe("RequestFailureDescriptions round-trips every Website and API explanation", () => {
  test.each(FAILED_REQUESTS)("$name", (request: FailedRequest) => {
    const stored: string = writeRequestFailureDescription(
      request.description,
      request.values,
    );

    expect(readRequestFailureDescription(stored)).toEqual({
      description: request.description,
      values: request.values || {},
    });
  });

  test("a fixed one is the table's English, character for character", () => {
    const stored: string = writeRequestFailureDescription(
      RequestFailureDescription.ConnectionRefused,
    );

    expect(stored).toBe(
      REQUEST_FAILURE_DESCRIPTIONS[RequestFailureDescription.ConnectionRefused],
    );
  });

  test("every one it writes is covered here", () => {
    const covered: Set<RequestFailureDescription> = new Set(
      FAILED_REQUESTS.map((request: FailedRequest) => {
        return request.description;
      }),
    );
    const uncovered: Array<RequestFailureDescription> = Object.values(
      RequestFailureDescription,
    ).filter((description: RequestFailureDescription): boolean => {
      return (
        !covered.has(description) &&
        !description.startsWith("Port") &&
        !description.startsWith("Ntp")
      );
    });

    // The Port and NTP checks' own are read in the Probe's tests.
    expect(uncovered).toEqual([]);
  });
});

describe("what a German and a Persian reader see as Error Details", () => {
  test.each(["de", "fa"])(
    "in %s: every explanation the check writes reads in the reader's language",
    (language: string) => {
      for (const request of FAILED_REQUESTS) {
        const stored: string = writeRequestFailureDescription(
          request.description,
          request.values,
        );
        const drawn: string = getRequestFailureDescriptionText({
          translator: dashboardTranslator(language),
          description: stored,
          options: { setsValuesApart: true },
        });

        expect({ name: request.name, same: drawn === stored }).toEqual({
          name: request.name,
          same: false,
        });
      }
    },
  );

  test("in English: as the probe stored it", () => {
    for (const request of FAILED_REQUESTS) {
      const stored: string = writeRequestFailureDescription(
        request.description,
        request.values,
      );

      expect(
        getRequestFailureDescriptionText({
          translator: dashboardTranslator("en"),
          description: stored,
          options: { setsValuesApart: true },
        }),
      ).toBe(stored);
    }
  });
});
