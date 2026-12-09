/**
 * A failed order, through GreenlockUtil.orderCert - the path every order
 * takes: Check now, the sweeps, the renewals and CoreSSL - records Let's
 * Encrypt's own reason and its next step (#12969). That record is what a
 * custom domain's Status column, Setup health and Admin Health read, and
 * the error thrown is what Check now and the CoreSSL log line say.
 *
 * Redis is in memory (InMemoryRedis), the CA is acme-client mocked, and the
 * certificate table is spied on.
 */

import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import { CertificateOrderReason } from "../../../../Server/Utils/Greenlock/CertificateOrderBudget";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "../../../../Server/Utils/Greenlock/CertificateOrderFailures";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import OneUptimeDate from "../../../../Types/Date";
import Exception from "../../../../Types/Exception/Exception";
import { CertificateOrderFailureCause } from "../../../../Types/CustomDomain/CertificateOrderFailureCause";
import { useInMemoryRedis } from "./InMemoryRedis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

// What the CA does with the next order.
let mockAuto: () => Promise<string> = async (): Promise<string> => {
  return "-----BEGIN CERTIFICATE-----\nissued\n-----END CERTIFICATE-----";
};

jest.mock("acme-client", () => {
  return {
    __esModule: true,
    default: {
      Client: class {
        public async auto(): Promise<string> {
          return mockAuto();
        }
      },
      axios: {
        interceptors: {
          request: {
            use: (): number => {
              return 0;
            },
          },
        },
      },
      directory: {
        letsencrypt: {
          production: "https://acme.example.com/directory",
        },
      },
      crypto: {
        createCsr: async (): Promise<Array<string>> => {
          return ["-----BEGIN PRIVATE KEY-----", "csr"];
        },
        readCertificateInfo: (): { notBefore: Date; notAfter: Date } => {
          return {
            notBefore: new Date("2026-10-01T00:00:00.000Z"),
            notAfter: new Date("2026-12-30T00:00:00.000Z"),
          };
        },
      },
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: false,
    Host: "oneuptime.acme.com",
    LetsEncryptAccountKey: Buffer.from("account key").toString("base64"),
    LetsEncryptNotificationEmail: "certificates@example.com",
  };
});

const NOW: Date = new Date("2026-12-04T12:07:00.000Z");

const DOMAIN: string = "status.acme.com";

async function orderFailing(
  domain: string,
  detail: string,
): Promise<{ thrown: unknown; recorded: CertificateOrderFailure | undefined }> {
  mockAuto = async (): Promise<string> => {
    // acme-client's message is the detail of Let's Encrypt's problem.
    throw new Error(detail);
  };

  let thrown: unknown = null;

  try {
    await GreenlockUtil.orderCert({
      domain: domain,
      reason: CertificateOrderReason.FirstCertificate,
      validateCname: null,
    });
  } catch (err) {
    thrown = err;
  }

  return {
    thrown: thrown,
    recorded: (await CertificateOrderFailures.get([domain])).get(domain),
  };
}

describe("a failed order records Let's Encrypt's reason and its next step", () => {
  beforeEach(() => {
    useInMemoryRedis();
    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockResolvedValue(null as never);
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    [
      "DNS",
      `DNS problem: NXDOMAIN looking up A for ${DOMAIN} - check that a DNS record exists for this domain`,
      CertificateOrderFailureCause.Dns,
      "its CNAME record must point at OneUptime",
    ],
    [
      "CAA",
      "CAA record for acme.com prevents issuance",
      CertificateOrderFailureCause.Caa,
      "Add letsencrypt.org to that CAA record",
    ],
    [
      "a rate limit",
      "too many certificates (5) already issued for this exact set of identifiers in the last 168h0m0s, retry after 2026-12-05 10:00:00 UTC: see https://letsencrypt.org/docs/rate-limits/",
      CertificateOrderFailureCause.NameRateLimit,
      "Let's Encrypt allows another order after 2026-12-05 10:00 UTC",
    ],
    [
      "a connection that timed out",
      `203.0.113.7: Fetching http://${DOMAIN}/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem)`,
      CertificateOrderFailureCause.Connection,
      "open port 80 of this server to the internet",
    ],
    [
      "an answer that is not the challenge",
      `203.0.113.7: Invalid response from http://${DOMAIN}/.well-known/acme-challenge/abc: 404`,
      CertificateOrderFailureCause.IncorrectResponse,
      "does not pass /.well-known/acme-challenge/ on to OneUptime",
    ],
  ])(
    "%s",
    async (
      _kind: string,
      detail: string,
      cause: CertificateOrderFailureCause,
      nextStep: string,
    ) => {
      const { thrown, recorded } = await orderFailing(DOMAIN, detail);

      // Check now shows the message of the Exception the order throws.
      expect(thrown).toBeInstanceOf(Exception);
      expect((thrown as Exception).message).toContain(detail);
      expect((thrown as Exception).message).toContain(nextStep);

      // The Status column, Setup health and Admin Health read the record.
      expect(recorded).toEqual({
        error: (thrown as Exception).message,
        cause: cause,
        failedAt: NOW,
        firstFailedAt: NOW,
        failures: 1,
      });
      expect(recorded?.error).not.toContain("port 443");
    },
  );

  test("HOST's own order names its records, and a later failure keeps when the failures began", async () => {
    const first: { recorded: CertificateOrderFailure | undefined } =
      await orderFailing(
        "oneuptime.acme.com",
        "DNS problem: NXDOMAIN looking up A for oneuptime.acme.com",
      );

    expect(first.recorded?.error).toContain(
      "Point the A or AAAA record of oneuptime.acme.com at this server.",
    );

    const later: Date = OneUptimeDate.addRemoveHours(NOW, 6);
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(later);

    const second: { recorded: CertificateOrderFailure | undefined } =
      await orderFailing(
        "oneuptime.acme.com",
        "CAA record for acme.com prevents issuance",
      );

    expect(second.recorded).toEqual(
      expect.objectContaining({
        cause: CertificateOrderFailureCause.Caa,
        failedAt: later,
        firstFailedAt: NOW,
        failures: 2,
      }),
    );
  });
});
